//! A mailbox drop keeps a UTF-8 mail message with the words shown in the widget.
//! Its files remain ordinary, individually removable chat attachments. The copy
//! has no live mailbox identifier, blind recipients, remote resources or actions.
use super::{Letter, Part};
use mail_parser::{MessageParser, MimeHeaders};

fn field(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn encode(letter: &Letter, files: &[(String, Vec<u8>)], skipped: &[String]) -> Vec<u8> {
    let mut headers = vec![
        "X-Genmubot-Mail: 1".to_owned(),
        format!(
            "Subject: {}",
            field(letter.subject.as_deref().unwrap_or(""))
        ),
        format!("From: {}", field(letter.from.as_deref().unwrap_or(""))),
        format!("To: {}", field(&letter.to.join(", "))),
    ];
    if let Some(date) = letter
        .date
        .as_deref()
        .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok())
    {
        headers.push(format!("Date: {}", date.to_rfc2822()));
    }
    let (text, truncated) = letter.shown_text(true);
    if truncated {
        headers.push("X-Genmubot-Truncated: yes".into());
    }
    for (name, data) in files {
        headers.push(format!("X-Genmubot-File: {} {}", data.len(), field(name)));
    }
    if !skipped.is_empty() {
        headers.push(format!(
            "X-Genmubot-Skipped: 没有带上的附件：{}",
            field(&skipped.join("、"))
        ));
    }
    headers.push("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".into());
    let mut raw = headers.join("\r\n");
    raw.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    raw.into_bytes()
}

pub(crate) fn read(id: String, bytes: &[u8]) -> Option<Letter> {
    // Like the mailbox on a phone, show plain text, including for HTML-only mail.
    let msg = MessageParser::default().parse(bytes)?;
    let clean = |value: &str| {
        field(value).chars().filter(|c| !matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')).collect::<String>()
    };
    let people = |list: Option<&mail_parser::Address>| {
        list.into_iter()
            .flat_map(|a| a.iter())
            .filter_map(|p| match (p.name(), p.address()) {
                (Some(name), Some(address)) => {
                    Some(format!("{} <{}>", clean(name), clean(address)))
                }
                (name, address) => name.or(address).map(clean),
            })
            .collect::<Vec<_>>()
    };
    let mut text = msg.body_text(0).unwrap_or_default().replace("\r\n", "\n");
    let truncated = text.len() > 64 * 1024 || msg.header("X-Genmubot-Truncated").is_some();
    text.truncate(text.floor_char_boundary(64 * 1024));
    let mut attachments = msg
        .attachments()
        .take(100)
        .map(|part| Part {
            name: clean(part.attachment_name().unwrap_or("附件")),
            size: part.contents().len() as u64,
        })
        .collect::<Vec<_>>();
    if bytes.starts_with(b"X-Genmubot-Mail: 1\r\n") {
        attachments.extend(
            msg.header_values("X-Genmubot-File")
                .take(9)
                .filter_map(|value| {
                    let (size, name) = value.as_text()?.split_once(' ')?;
                    Some(Part {
                        name: clean(name),
                        size: size.parse().ok()?,
                    })
                }),
        );
    }
    Some(Letter {
        id,
        from: Some(people(msg.from()).join(", ")),
        to: people(msg.to()),
        cc: people(msg.cc()),
        subject: msg.subject().map(clean),
        date: msg
            .date()
            .map(|d| mail_parser::DateTime::from_timestamp(d.to_timestamp()).to_rfc3339()),
        text,
        truncated,
        attachments,
        ..Letter::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_drop_carries_the_visible_message_without_a_live_mailbox_or_hidden_fields() {
        let item = Letter {
            subject: Some("Re: 企画 / 進捗".into()),
            from: Some("小林 <kei@example.test>".into()),
            date: Some("2026-12-15T01:30:00Z".into()),
            to: vec!["Ada <ada@example.test>".into(), "ben@example.test".into()],
            text: "unused text part".into(),
            identity: Some("secret-source".into()),
            bcc: vec!["hidden@example.test".into()],
            html_text: Some("会議のメモ\n\n> A quoted reply".into()),
            html_truncated: true,
            ..Letter::default()
        };
        let bytes = encode(&item, &[("予定.txt".into(), vec![1, 2])], &[]);
        let raw = std::str::from_utf8(&bytes).unwrap();
        for private in ["secret-source", "hidden@", "unused text part"] {
            assert!(!raw.contains(private));
        }
        let restored = read("copy".into(), &bytes).unwrap();
        assert_eq!(restored.id, "copy");
        assert_eq!(restored.subject, item.subject);
        assert_eq!(restored.from, item.from);
        assert_eq!(restored.to, item.to);
        assert_eq!(restored.date, item.date);
        assert_eq!(restored.text, item.html_text.unwrap());
        assert!(restored.truncated);
        assert_eq!(
            restored.attachments,
            [Part {
                name: "予定.txt".into(),
                size: 2
            }]
        );
    }
    #[test]
    fn folded_fields_cannot_create_extra_headers() {
        let bytes = encode(
            &Letter {
                subject: Some("title\r\nBcc: nobody@example.test\r\n\r\nbody".into()),
                text: "Note".into(),
                ..Letter::default()
            },
            &[],
            &[],
        );
        assert!(!String::from_utf8_lossy(&bytes).contains("\r\nBcc:"));
        assert_eq!(read("copy".into(), &bytes).unwrap().text, "Note");
    }
}
