//! Excel and CSV files edited where they are, like a network drive's office editor
//! (docs/space.md): the cells someone typed are written into the file itself, and
//! everything else in it stays as it was. Earlier versions go on the file's history shelf.
use super::*;
use collab::sheet::Edit;

/// The most cells one save carries: a large paste, not a whole sheet.
pub const EDIT_LIMIT: usize = 20_000;
/// A save's request body.
pub const BODY_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub path: String,
    pub edits: Vec<Edit>,
    /// The name beside this device's edits in the history; the entry fills its own.
    #[serde(default)]
    pub name: String,
}

/// Whether a file is one this module edits.
pub fn is_sheet(file: &FsPath) -> bool {
    collab::sheet::kind_of(&file.file_name().unwrap_or_default().to_string_lossy()).is_some()
}

/// `bytes` in place of `file`, keeping who may read it.
fn replace(file: &FsPath, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut saved = tempfile::NamedTempFile::new_in(file.parent().unwrap_or(FsPath::new(".")))?;
    saved.write_all(bytes)?;
    if let Ok(metadata) = std::fs::symlink_metadata(file) {
        let _ = saved.as_file().set_permissions(metadata.permissions());
    }
    saved.persist(file)?;
    Ok(())
}

fn current(file: &FsPath) -> Result<Vec<u8>, ApiError> {
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    if !metadata.is_file() {
        return Err(not_found());
    }
    if metadata.len() > UPLOAD_LIMIT as u64 {
        return Err(bad("文件最大 25 MB"));
    }
    std::fs::read(file).map_err(|_| not_found())
}

/// `edits` written into `file`, kept under `key` on the history shelf in `keep`. Returns the
/// file's `Item` as it is now.
pub fn save_at(
    keep: &FsPath,
    key: &str,
    file: &FsPath,
    edits: &[Edit],
    who: keep::Author,
) -> Result<Value, ApiError> {
    if edits.is_empty() || edits.len() > EDIT_LIMIT {
        return Err(bad("一次最多改两万格"));
    }
    if edits.iter().any(|e| e.value.len() > 32 * 1024) {
        return Err(bad("一格最多 32 KB"));
    }
    let name = file_name(file);
    if !is_sheet(file) {
        return Err(bad("这份文件不能在这里编辑"));
    }
    let before = current(file)?;
    let after = collab::sheet::write(&name, &before, edits).map_err(bad)?;
    if after.len() > UPLOAD_LIMIT {
        return Err(bad("文件最大 25 MB"));
    }
    replace(file, &after).map_err(|_| bad("没能保存"))?;
    // The file as it was when someone first changed it here, then one version every ten
    // minutes while they keep typing, as pages and tables keep theirs.
    keep::record_bytes(
        keep,
        key,
        Some(&before),
        &after,
        &std::collections::BTreeSet::from([who]),
        false,
    );
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    Ok(item(key, &name, &metadata))
}

/// An earlier version of a spreadsheet file put back in its place.
pub fn restore_at(
    keep: &FsPath,
    key: &str,
    file: &FsPath,
    id: &str,
    who: keep::Author,
) -> ApiResult {
    let earlier = keep::version_bytes(keep, key, id).ok_or_else(not_found)?;
    let before = current(file)?;
    replace(file, &earlier).map_err(|_| bad("没能保存"))?;
    keep::record_bytes(
        keep,
        key,
        Some(&before),
        &earlier,
        &std::collections::BTreeSet::from([who]),
        true,
    );
    Ok(Json(json!({"ok": true})))
}

pub fn writable(a: &crate::App, c: &Connection, path: &str) -> Result<(String, PathBuf), ApiError> {
    let path = parts(path)?.join("/");
    match place(a, c, &path)? {
        Place::Mine(file, depth) if depth > 0 && is_sheet(&file) => Ok((path, file)),
        Place::Files(file, depth) if depth > 0 && is_sheet(&file) => Err(read_only()),
        _ => Err(bad("这份文件不能在这里编辑")),
    }
}

pub async fn save(State(a): State<App>, reader: Reader, Json(save): Json<Save>) -> ApiResult {
    let (_, who) = live::viewer("sheet", &save.name)?;
    let (key, file) = writable(&a, &a.db.lock().unwrap(), &save.path)?;
    let keep = keep_dir(&a.space.live)?.to_owned();
    let saved = on_disk(&a.space.live, move || {
        save_at(
            &keep,
            &key,
            &file,
            &save.edits,
            keep::Author {
                name: who,
                reader: reader.0,
            },
        )
    })
    .await?;
    touched(&a.space, &saved);
    Ok(Json(saved))
}
