//! MIME header/body parsing, HTML letter rendering, and POP3 local read tracking.
use super::*;
use async_imap::imap_proto::AttributeValue;

/// Header words without the marks that turn text around (U+202E and kin): a forged sender
/// uses them to show one address while being another.
pub(super) fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}
pub(super) fn names(address: Option<&Address>) -> Vec<String> {
    address
        .map(|a| {
            a.iter()
                .map(|one| match (one.name(), one.address()) {
                    // Quoted whenever RFC 5322 specials would break parsing or split the list.
                    (Some(name), Some(at))
                        if name.contains([
                            ',', ';', '"', '<', '>', '(', ')', ':', '\\', '.', '@', '[', ']',
                        ]) =>
                    {
                        plain(&format!(
                            "\"{}\" <{at}>",
                            name.replace('\\', "\\\\").replace('"', "\\\"")
                        ))
                    }
                    (Some(name), Some(at)) => plain(&format!("{name} <{at}>")),
                    (name, at) => plain(name.or(at).unwrap_or_default()),
                })
                .collect()
        })
        .unwrap_or_default()
}
/// One line of the list. `seen` is null where the protocol has no such thing.
pub(super) fn summary(
    id: String,
    header: &[u8],
    seen: Option<bool>,
    flagged: Option<bool>,
) -> Value {
    let parsed = MessageParser::default().parse_headers(header);
    summarize(id, parsed.as_ref(), seen, flagged)
}

pub(super) fn summarize(
    id: String,
    parsed: Option<&mail_parser::Message<'_>>,
    seen: Option<bool>,
    flagged: Option<bool>,
) -> Value {
    let get = |f: fn(&mail_parser::Message) -> Value| parsed.map(f).unwrap_or(Value::Null);
    json!({
        "id": id,
        "from": get(|m| json!(names(m.from()).join(", "))),
        "to": get(|m| json!(names(m.to()).join(", "))),
        "subject": get(|m| json!(m.subject().map(plain))),
        "date": get(|m| json!(m.date().map(utc))),
        "seen": seen,
        "flagged": flagged,
    })
}

pub(super) const IMAP_SUMMARY_QUERY: &str =
    "(UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE)])";

/// One answer to that query: the letter's UID, its line and its only sender. An answer without a
/// UID is about flags changed elsewhere.
pub(super) fn summarize_fetched(
    fetched: &[AttributeValue<'_>],
) -> Option<(u32, Value, Option<String>)> {
    let mut uid = None;
    let mut header: &[u8] = &[];
    let mut seen = false;
    let mut flagged = false;
    for value in fetched {
        match value {
            AttributeValue::Uid(n) => uid = Some(*n),
            AttributeValue::BodySection {
                data: Some(data), ..
            }
            | AttributeValue::Rfc822Header(Some(data)) => header = data,
            AttributeValue::Flags(flags) => {
                seen |= flags.iter().any(|flag| flag == "\\Seen");
                flagged |= flags.iter().any(|flag| flag == "\\Flagged");
            }
            _ => {}
        }
    }
    let uid = uid?;
    let header = MessageParser::default().parse_headers(header);
    let single_sender = header.as_ref().and_then(|message| {
        let mut addresses = message.from()?.iter();
        let address = addresses.next().and_then(|from| from.address());
        match (address, addresses.next()) {
            (Some(address), None) => Some(plain(address)),
            _ => None,
        }
    });
    let item = summarize(uid.to_string(), header.as_ref(), Some(seen), Some(flagged));
    Some((uid, item, single_sender))
}
/// Only the display fields of a letter exported by the mailbox belong in the timeline.
/// Reading a conversation never opens the mailbox or reads a file from a Bot's workspace.
pub(crate) fn attachment_summary(bytes: &[u8]) -> Option<Value> {
    if !bytes.starts_with(b"X-Genmubot-Mail: 1\r\n") {
        return None;
    }
    let header = summary(
        String::new(),
        &bytes[..bytes.len().min(32 * 1024)],
        None,
        None,
    );
    let field = |name: &str| {
        header[name].as_str().map(|text| {
            text.chars()
                .filter(|ch| !ch.is_control())
                .take(256)
                .collect::<String>()
        })
    };
    let summary =
        json!({"subject": field("subject"), "from": field("from"), "date": field("date")});
    (!crate::chat_secrets::contains(summary.to_string().as_bytes())).then_some(summary)
}

pub(super) fn whole(id: &str, raw: &[u8], seen: Option<bool>) -> Result<Value, String> {
    let m = MessageParser::default()
        .parse(raw)
        .ok_or("这封邮件解析不了")?;
    let cut = |mut text: String| {
        let truncated = text.len() > TEXT_LIMIT;
        if truncated {
            text.truncate(text.floor_char_boundary(TEXT_LIMIT));
        }
        (text, truncated)
    };
    let (text, truncated) = cut(m.body_text(0).map(|t| t.into_owned()).unwrap_or_default());
    // A phone shows text, not the laid-out letter, and a letter's plain part can be anything
    // (spam fills it with junk): the text read off the letter that the computer shows.
    let (html_text, html_truncated) = html(&m)
        .map(|letter| cut(mail_parser::decoders::html::html_to_text(letter)))
        .unzip();
    Ok(json!({
        "id": id,
        "from": names(m.from()).join(", "),
        "reply_to": names(m.reply_to().or(m.from())).join(", "),
        "to": names(m.to()),
        "cc": names(m.cc()),
        "bcc": names(m.bcc()),
        "subject": m.subject().map(plain),
        "date": m.date().map(utc),
        "message_id": m.message_id(),
        "in_reply_to": m.in_reply_to().as_text(),
        "seen": seen,
        "text": text,
        "truncated": truncated,
        "html": html(&m).is_some(),
        "html_text": html_text,
        "html_truncated": html_truncated == Some(true),
        "attachments": m.attachments().map(|p| json!({
            "name": plain(p.attachment_name().unwrap_or("附件")),
            "size": p.contents().len(),
        })).collect::<Vec<_>>(),
    }))
}
pub(super) fn html<'x>(m: &'x mail_parser::Message) -> Option<&'x str> {
    match &m.html_part(0)?.body {
        mail_parser::PartType::Html(html) => Some(html),
        _ => None,
    }
}
/// The letter as its sender laid it out, for the owner's panel: the pictures sent with it put
/// in place, links opening a new tab. Bots read `text` instead.
pub(super) const STYLE: &str = "html{overflow-wrap:anywhere;background:#fff;color:#1f1f24;color-scheme:light}\
body{margin:14px;font:15px/1.6 -apple-system,BlinkMacSystemFont,'Segoe UI','Hiragino Sans','PingFang SC','Microsoft YaHei',sans-serif}\
img{max-width:100%;height:auto}table{max-width:100%}pre{white-space:pre-wrap}\
blockquote{margin:8px 0;padding-left:10px;border-left:3px solid #d4d4dc;color:#5c5c66}";
/// Room for the pictures of a letter that shows some of them more than once.
pub(super) const PICTURES: usize = 32 << 20;
pub(super) fn page(raw: &[u8]) -> Option<String> {
    use base64::Engine;
    let m = MessageParser::default().parse(raw)?;
    let letter = html(&m)?;
    // After the doctype: before it, the page falls back to quirks mode. A long link is free to
    // break, or it widens the letter and everything shrinks to fit the panel. Letters are laid
    // out for white paper, so they get it whatever the app's theme; a bare letter gets a
    // readable face, and pictures and tables narrow to the panel before anything shrinks. The
    // letter's own styles come later and win.
    let trimmed = letter.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let doctype = trimmed
        .get(..9)
        .is_some_and(|start| start.eq_ignore_ascii_case("<!doctype"));
    let at = if doctype {
        let prefix_len = letter.len() - trimmed.len();
        trimmed.find('>').map_or(0, |i| prefix_len + i + 1)
    } else {
        0
    };
    let mut page = format!(
        r#"{}<base target="_blank"><style>{STYLE}</style>{}"#,
        &letter[..at],
        &letter[at..]
    );
    let limit = page.len() + raw.len() * 2 + PICTURES;
    let mut parts: Vec<_> = m.parts.iter().collect();
    // Longest id first: `cid:img1` is also the start of `cid:img10`.
    parts.sort_by_key(|part| std::cmp::Reverse(part.content_id().map_or(0, str::len)));
    for part in parts {
        let (Some(id), Some(kind)) = (part.content_id(), part.content_type()) else {
            continue;
        };
        let reference = format!("cid:{id}");
        let shown = page.matches(&reference).count();
        if shown == 0 {
            continue;
        }
        let data = format!(
            "data:{}/{};base64,{}",
            kind.ctype(),
            kind.subtype().unwrap_or("octet-stream"),
            base64::engine::general_purpose::STANDARD.encode(part.contents())
        );
        // Each mention is a whole copy, so a small letter could ask for gigabytes. Past the
        // limit a picture stays missing; every picture shown once always fits.
        if page.len().saturating_add(shown.saturating_mul(data.len())) <= limit {
            page = page.replace(&reference, &data);
        }
    }
    Some(page)
}
/// In UTC, so the list sorts by plain string order.
pub(super) fn utc(date: &mail_parser::DateTime) -> String {
    mail_parser::DateTime::from_timestamp(date.to_timestamp()).to_rfc3339()
}
pub(super) fn newest(list: &mut [Value]) {
    list.sort_by(|a, b| b["date"].as_str().cmp(&a["date"].as_str()));
}
pub(super) fn matches(item: &Value, q: &str) -> bool {
    ["from", "subject"].iter().any(|k| {
        item[k]
            .as_str()
            .is_some_and(|v| v.to_lowercase().contains(q))
    })
}

// POP3 provides a stable UIDL but no read flag. Store that flag for devices on this workbench.
pub(super) fn pop_reads(
    app: &App,
    account: &Account,
) -> rusqlite::Result<std::collections::HashSet<String>> {
    let c = app.db();
    let mut query = c.prepare_cached("SELECT uid FROM pop_mail_reads WHERE mailbox=?")?;
    let rows = query.query_map([watch_fingerprint(account)], |row| row.get(0))?;
    rows.collect()
}

pub(super) fn mark_pop(
    app: &App,
    account: &Account,
    ids: &[&str],
    seen: bool,
) -> rusqlite::Result<()> {
    let c = app.db();
    let tx = c.unchecked_transaction()?;
    let mailbox = watch_fingerprint(account);
    let sql = if seen {
        "INSERT OR IGNORE INTO pop_mail_reads(mailbox,uid) VALUES(?1,?2)"
    } else {
        "DELETE FROM pop_mail_reads WHERE mailbox=?1 AND uid=?2"
    };
    for id in ids {
        tx.execute(sql, [mailbox.as_str(), *id])?;
    }
    tx.commit()
}
