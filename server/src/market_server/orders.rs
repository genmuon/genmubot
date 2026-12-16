//! Licenses and package downloads for free shared Bots.
use super::*;

pub(super) async fn download(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Api {
    let account = device(&m, &headers)?;
    let (listing, order, installed, version, text, hash): (
        String,
        String,
        bool,
        String,
        String,
        String,
    ) = {
        let c = m.read_db();
        let (listing, order, installed): (String, String, bool) = c
            .query_row(
                "SELECT x.listing, x.order_id, COALESCE(o.installed, 0)
                 FROM licenses x
                 LEFT JOIN orders o ON o.id = x.order_id
                 WHERE x.id=?1 AND x.account=?2 AND x.revoked=0",
                params![id, account],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(missing)?;
        let (version, text, hash): (String, String, String) = c
            .query_row(
                "SELECT v.id,v.package,v.hash FROM listings l JOIN versions v ON v.id=l.version WHERE l.id=?1 AND l.status<>'blocked'",
                [&listing],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| refused("这个 Bot 已被下架"))?;
        (listing, order, installed, version, text, hash)
    };
    if !installed {
        // Mark installed so only users who actually installed the Bot can review it.
        m.db().execute(
            "UPDATE orders SET installed=1 WHERE id=?1 AND installed=0",
            [&order],
        )?;
    }
    use base64::Engine;
    let signature = m.sign(signed_text(&listing, &version, &hash).as_bytes());
    Ok(Json(json!({
        "license": id,
        "listing": listing,
        "version": version,
        "hash": hash,
        "package": text,
        "signature": base64::engine::general_purpose::STANDARD.encode(signature),
    })))
}
pub fn signed_text(listing: &str, version: &str, hash: &str) -> String {
    format!("{listing}\n{version}\n{hash}")
}
/// Free, idempotent acquisition: holding an active license already changes nothing.
pub(super) fn deliver(c: &Connection, account: &str, listing: &str) -> rusqlite::Result<String> {
    if let Some(license) = c
        .query_row(
            "SELECT id FROM licenses WHERE account=?1 AND listing=?2 AND revoked=0",
            params![account, listing],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(license);
    }
    let order = id();
    c.execute(
        "INSERT INTO orders(id,account,listing,price_jpy,fee_jpy,net_jpy,status,gift,installed,created_at) VALUES(?1,?2,?3,0,0,0,'paid',0,0,?4)",
        params![order, account, listing, now()],
    )?;
    c.execute(
        "INSERT INTO licenses(id,account,listing,order_id,expires_at) VALUES(?1,?2,?3,?4,NULL) ON CONFLICT(account,listing) DO UPDATE SET revoked=0,order_id=excluded.order_id,expires_at=NULL",
        params![id(), account, listing, order],
    )?;
    c.query_row(
        "SELECT id FROM licenses WHERE account=?1 AND listing=?2",
        params![account, listing],
        |r| r.get(0),
    )
}
pub(super) fn on_sale(c: &Connection, id: &str) -> Result<Value, Failure> {
    c.query_row(
        &format!("{LISTED} WHERE l.id=?1 AND l.status='live'"),
        [id],
        listed,
    )
    .optional()?
    .ok_or_else(missing)
}
pub(super) async fn buy(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Api {
    let account = device(&m, &headers)?;
    let c = m.db();
    on_sale(&c, &id)?;
    let tx = c.unchecked_transaction()?;
    let license = deliver(&tx, &account, &id)?;
    tx.commit()?;
    Ok(Json(json!({"license":license})))
}
