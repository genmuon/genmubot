//! Browse and publish listings, then report and review them.
use super::*;

// ---- What a Genmubot asks for ----

pub(super) async fn public_key(State(m): State<Market>) -> Json<Value> {
    Json(json!({"key": m.key_text()}))
}
pub(super) const LISTED: &str = "SELECT l.id,l.name,l.summary,a.name,v.manifest,v.id,(SELECT count(*) FROM licenses x WHERE x.listing=l.id AND x.revoked=0),a.id,(SELECT count(*) FROM reviews r WHERE r.listing=l.id AND r.good=1),(SELECT count(*) FROM reviews r WHERE r.listing=l.id AND r.good=0) FROM listings l JOIN accounts a ON a.id=l.seller JOIN versions v ON v.id=l.version";
pub(super) fn listed(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let manifest: String = r.get(4)?;
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "name": r.get::<_, String>(1)?,
        "summary": r.get::<_, String>(2)?,
        "seller": r.get::<_, String>(3)?,
        "manifest": serde_json::from_str::<Value>(&manifest).unwrap_or_default(),
        "version": r.get::<_, String>(5)?,
        "holders": r.get::<_, i64>(6)?,
        "good": r.get::<_, i64>(8)?,
        "bad": r.get::<_, i64>(9)?,
    }))
}
#[derive(Deserialize)]
pub(super) struct Search {
    q: Option<String>,
}
pub(super) async fn listings(State(m): State<Market>, Query(s): Query<Search>) -> Api {
    let c = m.read_db();
    let like = format!("%{}%", s.q.unwrap_or_default().trim().replace('%', ""));
    let mut q = c.prepare(&format!(
        "{LISTED} WHERE l.status='live' AND (l.name LIKE ?1 OR l.summary LIKE ?1) ORDER BY l.rowid DESC LIMIT 100"
    ))?;
    let found = q
        .query_map([like], listed)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"listings":found})))
}
/// Everything a user can inspect before installing a shared Bot.
pub(super) async fn listing(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Api {
    let viewer = device(&m, &headers).ok();
    let c = m.read_db();
    let mut item = on_sale(&c, &id)?;
    let (seller, name, avatar, links): (String, String, String, String) = c.query_row(
        "SELECT a.id,a.name,a.avatar,a.links FROM listings l JOIN accounts a ON a.id=l.seller WHERE l.id=?1",
        [&id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    item["author"] = c.query_row(
        "SELECT (SELECT count(*) FROM listings WHERE seller=?1 AND status='live'),(SELECT count(*) FROM licenses x JOIN listings l ON l.id=x.listing WHERE l.seller=?1 AND x.revoked=0),(SELECT count(*) FROM reviews r JOIN listings l ON l.id=r.listing WHERE l.seller=?1 AND r.good=1),(SELECT count(*) FROM reviews r JOIN listings l ON l.id=r.listing WHERE l.seller=?1 AND r.good=0)",
        [&seller],
        |r| {
            Ok(json!({
                "name": name,
                "avatar": avatar,
                "links": serde_json::from_str::<Value>(&links).unwrap_or_default(),
                "listings": r.get::<_, i64>(0)?,
                "holders": r.get::<_, i64>(1)?,
                "good": r.get::<_, i64>(2)?,
                "bad": r.get::<_, i64>(3)?,
            }))
        },
    )?;
    item["stats"] = c.query_row(
        "SELECT (SELECT count(*) FROM versions WHERE listing=?1 AND status='approved'),(SELECT min(created_at) FROM versions WHERE listing=?1 AND status='approved'),(SELECT max(created_at) FROM versions WHERE listing=?1 AND status='approved')",
        [&id],
        |r| {
            Ok(json!({
                "versions": r.get::<_, i64>(0)?,
                "listed_at": r.get::<_, Option<i64>>(1)?,
                "updated_at": r.get::<_, Option<i64>>(2)?,
            }))
        },
    )?;
    let mut q = c.prepare(
        "SELECT r.good,r.text,r.at,a.name FROM reviews r JOIN accounts a ON a.id=r.account WHERE r.listing=?1 ORDER BY r.at DESC,r.rowid DESC LIMIT 50",
    )?;
    item["reviews"] = q
        .query_map([&id], |r| {
            Ok(json!({
                "good": r.get::<_, bool>(0)?,
                "text": r.get::<_, String>(1)?,
                "at": r.get::<_, i64>(2)?,
                "name": r.get::<_, String>(3)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into();
    if let Some(viewer) = viewer {
        let own = c
            .query_row(
                "SELECT good,text FROM reviews WHERE account=?1 AND listing=?2",
                params![viewer, id],
                |r| Ok(json!({"good":r.get::<_, bool>(0)?,"text":r.get::<_, String>(1)?})),
            )
            .optional()?;
        item["yours"] = json!({"can_review":may_review(&m, &c, &viewer, &id)?,"review":own});
    }
    Ok(Json(item))
}
pub(super) async fn blocked(State(m): State<Market>) -> Api {
    let c = m.read_db();
    let mut q = c.prepare("SELECT id FROM listings WHERE status='blocked'")?;
    let ids = q
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"blocked":ids})))
}
pub(super) fn manifest(package: &Package) -> Value {
    json!({
        "emoji": package.emoji,
        "shape": package.shape,
        "requests": package.requests,
        "files": package.files.keys().collect::<Vec<_>>(),
        "routines": package.routines.iter().map(|r| &r.name).collect::<Vec<_>>(),
        "islands": package.islands.iter().map(|i| &i.name).collect::<Vec<_>>(),
    })
}
#[derive(Deserialize)]
pub(super) struct Publishing {
    source: String,
    package: String,
    summary: String,
    #[serde(default)]
    price_jpy: Option<i64>,
    #[serde(default)]
    plan: Option<String>,
}
pub(super) fn go_live(c: &Connection, version: &str, name: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE versions SET status='approved' WHERE id=?1",
        [version],
    )?;
    c.execute(
        "UPDATE listings SET version=?1,name=?2 WHERE id=(SELECT listing FROM versions WHERE id=?1)",
        params![version, name],
    )?;
    Ok(())
}
pub(super) async fn publish(
    State(m): State<Market>,
    headers: HeaderMap,
    Json(out): Json<Publishing>,
) -> Api {
    let account = device(&m, &headers)?;
    if out.price_jpy.is_some_and(|p| p > 0) || out.plan.as_deref() == Some("monthly") {
        return Err(invalid("助手市场仅支持免费分享，请升级应用后再上架"));
    }
    let summary = out.summary.trim();
    if summary.is_empty() || summary.chars().count() > 200 {
        return Err(invalid("请填写一句话介绍"));
    }
    if out.source.is_empty() || out.source.len() > 100 {
        return Err(invalid("来源无效"));
    }
    let package = package::decode(&out.package).map_err(invalid)?;
    let instructions = sha(&package.files[package::INSTRUCTIONS]);
    let mut c = m.db();
    // Someone else's bot, copied and re-published. Only byte-for-byte: this is a speed bump.
    let copied: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM versions v JOIN listings l ON l.id=v.listing WHERE v.agents_hash=?1 AND l.seller<>?2 AND v.status='approved')",
        params![instructions, account],
        |r| r.get(0),
    )?;
    if copied {
        return Err(refused("别人已经上架了这个 Bot"));
    }
    let tx = c.transaction()?;
    tx.execute(
        "INSERT INTO listings(id,seller,source,name,summary,price_jpy,plan) VALUES(?1,?2,?3,?4,?5,0,'buyout') ON CONFLICT(seller,source) DO UPDATE SET summary=excluded.summary,price_jpy=0,plan='buyout'",
        params![self::id(), account, out.source, package.name, summary],
    )?;
    let listing: String = tx.query_row(
        "SELECT id FROM listings WHERE seller=?1 AND source=?2",
        params![account, out.source],
        |r| r.get(0),
    )?;
    let version = self::id();
    tx.execute(
        "INSERT INTO versions(id,listing,package,manifest,hash,agents_hash,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![version, listing, out.package, manifest(&package).to_string(), package::hash(&out.package), instructions, now()],
    )?;
    // Nobody else uses the built-in market, so there's nobody to review for.
    if m.accounts == Accounts::Owner {
        go_live(&tx, &version, &package.name)?;
    }
    tx.commit()?;
    Ok(Json(json!({"listing":listing})))
}
pub(super) fn owned(c: &Connection, id: &str, account: &str) -> Result<(), Failure> {
    let mine: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM listings WHERE id=?1 AND seller=?2)",
        params![id, account],
        |r| r.get(0),
    )?;
    if mine {
        Ok(())
    } else {
        Err(missing())
    }
}
#[derive(Deserialize)]
pub(super) struct To {
    to: String,
}
pub(super) async fn set_status(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(q): Json<To>,
) -> Api {
    let account = device(&m, &headers)?;
    if !["live", "unlisted"].contains(&q.to.as_str()) {
        return Err(invalid("状态无效"));
    }
    let c = m.db();
    owned(&c, &id, &account)?;
    // A seller can't put back what the market took down.
    c.execute(
        "UPDATE listings SET status=?2 WHERE id=?1 AND status<>'blocked'",
        params![id, q.to],
    )?;
    done()
}
#[derive(Deserialize)]
pub(super) struct Report {
    text: String,
}
pub(super) async fn report(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(listing): Path<String>,
    Json(said): Json<Report>,
) -> Api {
    let account = device(&m, &headers)?;
    let text = said.text.trim();
    if text.is_empty() || text.chars().count() > 2000 {
        return Err(invalid("请写明问题"));
    }
    let c = m.db();
    let known: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM listings WHERE id=?1)",
        [&listing],
        |r| r.get(0),
    )?;
    if !known {
        return Err(missing());
    }
    c.execute(
        "INSERT INTO reports(id,account,listing,text) VALUES(?1,?2,?3,?4)",
        params![id(), account, listing, text],
    )?;
    done()
}
/// Only someone who installed the bot themselves can review it, and not its author.
/// The built-in market's one account is also its only user.
pub(super) fn may_review(
    m: &Market,
    c: &Connection,
    account: &str,
    listing: &str,
) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM orders o JOIN listings l ON l.id=o.listing WHERE o.account=?1 AND o.listing=?2 AND o.status='paid' AND o.installed=1 AND (l.seller<>?1 OR ?3))",
        params![account, listing, m.accounts == Accounts::Owner],
        |r| r.get(0),
    )
}
#[derive(Deserialize)]
pub(super) struct Verdict {
    good: bool,
    #[serde(default)]
    text: String,
}
/// One review per person, which they can change.
pub(super) async fn review_listing(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(listing): Path<String>,
    Json(said): Json<Verdict>,
) -> Api {
    let account = device(&m, &headers)?;
    let text = said.text.trim();
    if text.chars().count() > REVIEW_LIMIT {
        return Err(invalid(format!("评价最多 {REVIEW_LIMIT} 字")));
    }
    let c = m.db();
    if !may_review(&m, &c, &account, &listing)? {
        return Err(refused("安装过的用户才能评价"));
    }
    c.execute(
        "INSERT INTO reviews(account,listing,good,text,at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(account,listing) DO UPDATE SET good=excluded.good,text=excluded.text,at=excluded.at",
        params![account, listing, said.good, text, now()],
    )?;
    done()
}
