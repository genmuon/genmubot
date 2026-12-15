//! HTML responses and the market operator pages.
use super::*;

pub(super) fn e(text: &str) -> String {
    crate::mail::escape(text)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub(super) const LOOK: &str = "body{margin:0;background:#101218;color:#e8eaf0;font:15px/1.6 system-ui,sans-serif}main{max-width:560px;margin:0 auto;padding:32px 16px}h1{font-size:22px;margin:0 0 16px}h2{font-size:16px;margin:24px 0 8px}p{margin:8px 0}a{color:#a9a4ff}section{border:1px solid #2a2e3a;border-radius:12px;padding:12px 14px;margin:10px 0}.muted{color:#9aa0ae}.error{color:#ff8f8f}button{min-height:36px;padding:0 14px;border:0;border-radius:10px;background:#6a5acd;color:#fff;font:inherit;cursor:pointer}button.plain{background:#2a2e3a}input,textarea{box-sizing:border-box;width:100%;min-height:36px;margin:4px 0 10px;padding:6px 10px;border:1px solid #2a2e3a;border-radius:10px;background:#181b23;color:inherit;font:inherit}pre{overflow:auto;max-height:300px;font-size:12px;white-space:pre-wrap}form{margin:8px 0}form.line{display:inline-block;margin:4px 6px 4px 0}@media(prefers-color-scheme:light){body{background:#f5f6fa;color:#1b1e27}section,input,textarea{border-color:#dcdfe8}input,textarea{background:#fff}.muted{color:#5f6675}button.plain{background:#e4e6ee;color:#1b1e27}a{color:#5546c8}}";
pub(super) fn page(language: &str, title: &str, body: &str) -> Response {
    let market = e(settings::translated(language, "ui", "Genmubot 市场"));
    let title = settings::translated(language, "ui", title);
    let html = format!(
        "<!doctype html><html lang=\"{language}\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"color-scheme\" content=\"light dark\"><title>{} · {market}</title><style>{LOOK}</style><main><h1>{}</h1>{body}</main>",
        e(title),
        e(title),
    );
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
            ),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        html,
    )
        .into_response()
}
pub(super) fn form(action: &str, label: &str, plain: bool) -> String {
    format!(
        "<form class=\"line\" method=\"post\" action=\"{}\"><button{}>{}</button></form>",
        e(action),
        if plain { " class=\"plain\"" } else { "" },
        e(label),
    )
}
pub(super) async fn admin_page(State(m): State<Market>, headers: HeaderMap) -> Page {
    let Some(account) = signed_in(&m, &headers)? else {
        return Ok(to_sign_in(&m, &m.at("/admin")));
    };
    if !m.admin(&account) {
        return Err(refused("只有平台管理员能查看"));
    }
    let language = settings::browser_language(&headers);
    let t = |key| settings::translated(language, "ui", key);
    let c = m.read_db();
    let mut html = format!("<h2>{}</h2>", e(t("待审核")));
    let mut q = c.prepare(
        "SELECT v.id,l.name,a.name,v.package FROM versions v JOIN listings l ON l.id=v.listing JOIN accounts a ON a.id=l.seller WHERE v.status='pending' ORDER BY v.created_at",
    )?;
    let pending = q
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, name, seller, text) in pending {
        let package: Package = serde_json::from_str(&text).map_err(|_| invalid("包已损坏"))?;
        let files: String = package
            .files
            .iter()
            .map(|(path, body)| {
                format!(
                    "<details><summary>{}</summary><pre>{}</pre></details>",
                    e(path),
                    e(body)
                )
            })
            .collect();
        let routines: String = package
            .routines
            .iter()
            .map(|r| {
                format!(
                    "<details><summary>{} {}</summary><pre>{}\n{}</pre></details>",
                    e(t("定时任务")),
                    e(&r.name),
                    e(&r.schedule),
                    e(&r.prompt)
                )
            })
            .collect();
        let islands: String = package
            .islands
            .iter()
            .map(|i| {
                format!(
                    "<details><summary>{} {}</summary><pre>{}</pre></details>",
                    e(t("挂件")),
                    e(&i.name),
                    e(&i.code)
                )
            })
            .collect();
        html.push_str(&format!(
            "<section><b>{}</b> <span class=\"muted\">{}</span>{files}{routines}{islands}{}<form method=\"post\" action=\"{}\"><input name=\"reason\" aria-label=\"{reason}\" placeholder=\"{reason}\" maxlength=\"200\"><button class=\"plain\">{reject}</button></form></section>",
            e(&name),
            e(&seller),
            form(&m.at(&format!("/admin/versions/{id}/approve")), t("通过"), false),
            e(&m.at(&format!("/admin/versions/{id}/reject"))),
            reason = e(t("驳回原因")), reject = e(t("驳回")),
        ));
    }
    html.push_str(&format!("<h2>{}</h2>", e(t("举报列表"))));
    let mut q = c.prepare(
        "SELECT x.id,x.listing,l.name,x.text,l.status FROM reports x JOIN listings l ON l.id=x.listing WHERE x.open=1",
    )?;
    let reports = q
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, listing, name, text, status) in reports {
        let takedown = if status == "blocked" {
            String::new()
        } else {
            form(
                &m.at(&format!("/admin/listings/{listing}/block")),
                t("强制下架"),
                false,
            )
        };
        html.push_str(&format!(
            "<section><b>{}</b><p>{}</p>{takedown}{}</section>",
            e(&name),
            e(&text),
            form(
                &m.at(&format!("/admin/reports/{id}/close")),
                t("关闭举报"),
                true
            ),
        ));
    }
    Ok(page(language, "审核", &html))
}
pub(super) async fn review(
    State(m): State<Market>,
    headers: HeaderMap,
    Path((id, verdict)): Path<(String, String)>,
    Form(f): Form<HashMap<String, String>>,
) -> Page {
    operator(&m, &headers)?;
    let c = m.db();
    match verdict.as_str() {
        "approve" => {
            let text: String = c
                .query_row(
                    "SELECT package FROM versions WHERE id=?1 AND status='pending'",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(missing)?;
            let package: Package = serde_json::from_str(&text).map_err(|_| invalid("包已损坏"))?;
            go_live(&c, &id, &package.name)?;
        }
        "reject" => {
            let reason = f.get("reason").cloned().unwrap_or_default();
            c.execute(
                "UPDATE versions SET status='rejected',reason=?2 WHERE id=?1 AND status='pending'",
                params![id, reason],
            )?;
        }
        _ => return Err(missing()),
    }
    Ok(Redirect::to(&m.at("/admin")).into_response())
}
pub(super) async fn block(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Page {
    operator(&m, &headers)?;
    m.db()
        .execute("UPDATE listings SET status='blocked' WHERE id=?1", [id])?;
    Ok(Redirect::to(&m.at("/admin")).into_response())
}
pub(super) async fn close_report(
    State(m): State<Market>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Page {
    operator(&m, &headers)?;
    m.db()
        .execute("UPDATE reports SET open=0 WHERE id=?1", [id])?;
    Ok(Redirect::to(&m.at("/admin")).into_response())
}
