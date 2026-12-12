//! A picture behind each bot's chat. Kept in the database so it follows the bot's other settings.
use super::*;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};

pub const SIZE_LIMIT: usize = 10 * 1024 * 1024;

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_backgrounds(bot_id TEXT PRIMARY KEY REFERENCES bots(id),version TEXT NOT NULL,kind TEXT NOT NULL,content BLOB NOT NULL);",
    )
}
/// Named in the page's address for it, so a new picture never shows the old one from cache.
pub fn version(c: &Connection, bot: &str) -> rusqlite::Result<Option<String>> {
    c.prepare_cached("SELECT version FROM bot_backgrounds WHERE bot_id=?1")?
        .query_row([bot], |r| r.get(0))
        .optional()
}

pub fn versions_all(c: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    let mut stmt = c.prepare_cached("SELECT bot_id,version FROM bot_backgrounds")?;
    let mut out = HashMap::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        out.insert(r.get::<_, String>(0)?, r.get::<_, String>(1)?);
    }
    Ok(out)
}
// SVG stays out: it can carry scripts.
fn kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}
pub async fn set(
    State(a): State<App>,
    Path(id): Path<String>,
    bytes: axum::body::Bytes,
) -> ApiResult {
    let kind = kind(&bytes).ok_or_else(|| bad("背景图要是 PNG、JPEG、GIF 或 WebP"))?;
    let version = format!("{:x}", Sha256::digest(&bytes));
    let c = a.db.lock().unwrap();
    bot_workbench::bot(&a, &c, &id)?;
    c.execute(
        "INSERT OR REPLACE INTO bot_backgrounds(bot_id,version,kind,content) VALUES(?1,?2,?3,?4)",
        params![id, &version[..16], kind, &bytes[..]],
    )?;
    Ok(Json(bot_workbench::bot(&a, &c, &id)?))
}
pub async fn clear(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    let c = a.db.lock().unwrap();
    bot_workbench::bot(&a, &c, &id)?;
    c.execute("DELETE FROM bot_backgrounds WHERE bot_id=?1", [&id])?;
    Ok(Json(bot_workbench::bot(&a, &c, &id)?))
}
pub async fn get(State(a): State<App>, Path(id): Path<String>) -> Result<Response, ApiError> {
    let (kind, bytes): (String, Vec<u8>) = {
        let c = a.db.lock().unwrap();
        c.query_row(
            "SELECT kind,content FROM bot_backgrounds WHERE bot_id=?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "没有背景图".into()))?
    };
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert("content-type", kind.parse().unwrap());
    headers.insert(
        "cache-control",
        "private, max-age=31536000, immutable".parse().unwrap(),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake";

    #[tokio::test]
    async fn a_bot_keeps_one_picture_until_it_is_removed() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
            [],
        )
        .unwrap();
        let a = app(c);
        let id = || Path("b".to_owned());
        let bytes = axum::body::Bytes::from_static;
        for refused in [&b"<svg onload=alert(1)>"[..], b"", b"RIFF"] {
            let (status, _) = (set(State(a.clone()), id(), bytes(refused)).await)
                .map(|_| ())
                .map_err(|e| (e.0, e.1))
                .unwrap_err();
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        assert_eq!(
            get(State(a.clone()), id()).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );

        let first = set(State(a.clone()), id(), bytes(PNG)).await.unwrap();
        let second = set(State(a.clone()), id(), bytes(b"\xff\xd8\xffjpeg"))
            .await
            .unwrap();
        assert!(first["background"].is_string());
        assert_ne!(first["background"], second["background"]);
        let response = get(State(a.clone()), id()).await.unwrap();
        assert_eq!(response.headers()["content-type"], "image/jpeg");

        let cleared = clear(State(a.clone()), id()).await.unwrap();
        assert!(cleared["background"].is_null());
        assert_eq!(
            get(State(a.clone()), id()).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
    }
}
