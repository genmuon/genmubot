//! Outbound SMTP transport, attachment access checks, message building, sending, and drafts.
use super::*;

pub(super) fn mailboxes(list: &Value) -> Result<Vec<lettre::message::Mailbox>, String> {
    let text = match list {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(","),
        _ => return Err("收件人要写成文字或列表".into()),
    };
    // Parted at commas and semicolons outside a quoted name.
    let (mut quoted, mut escaped) = (false, false);
    text.split(|c| {
        let part = !quoted && matches!(c, ',' | ';');
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = quoted;
        } else if c == '"' {
            quoted = !quoted;
        }
        part
    })
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(|s| s.parse().map_err(|_| format!("收件人地址不对：{s}")))
    .collect()
}
pub(super) fn smtp(a: &Account) -> Result<AsyncSmtpTransport<Tokio1Executor>, String> {
    let (host, port) = &a.outgoing;
    let builder = if a.allow_loopback_plain && host == "127.0.0.1" {
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
    } else if *port == 465 {
        AsyncSmtpTransport::<Tokio1Executor>::relay(host).map_err(|_| UNREACHABLE)?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host).map_err(|_| UNREACHABLE)?
    };
    let builder = if a.google || a.microsoft {
        builder.authentication(vec![Mechanism::Xoauth2])
    } else {
        builder
    };
    Ok(builder
        .port(*port)
        .credentials(Credentials::new(a.user.clone(), a.password.clone()))
        .timeout(Some(WAIT))
        .build())
}
/// Whether the outgoing server turned the sign-in away. Gmail can answer a refused token with a
/// question (334) before its 535, which the library reports only in its own words.
pub(super) fn sign_in_refused(e: &lettre::transport::smtp::Error) -> bool {
    let said = e.to_string();
    matches!(e.status().map(u16::from), Some(530 | 534 | 535))
        || said.contains("does not expect a challenge")
        || said.contains("No compatible authentication mechanism")
}
/// Why the outgoing server turned the sign-in away.
pub(super) fn outgoing_refused(a: &Account, e: &lettre::transport::smtp::Error) -> String {
    note("the outgoing server refused the sign-in", e);
    if a.google {
        return GOOGLE_REFUSED.into();
    }
    if !a.microsoft {
        return OUTGOING.into();
    }
    let said = e.to_string();
    // Microsoft says when sending over SMTP is switched off, which signing in again cannot fix.
    // Its code, 5.7.139, stands for other refusals too.
    if said.contains("SmtpClientAuthentication is disabled") {
        "这个 Outlook 邮箱没有开放 SMTP 发信。公司或学校的邮箱请找管理员打开。".into()
    } else {
        "Outlook 的发信服务器没有接受这次登录，重新登录后再试".into()
    }
}
const LETTER_REFUSED: &str = "发信服务器没有接受这封信";
pub const MAYBE_SENT: &str = "没收到发信服务器的回应，这封信可能已经发出去了。";
/// Why a letter did not go out. The server's words can quote it, so only their code is logged.
pub(super) fn unsent(a: &Account, e: &lettre::transport::smtp::Error) -> String {
    if sign_in_refused(e) {
        return outgoing_refused(a, e);
    }
    let Some(code) = e.status().map(u16::from) else {
        note("sending failed", e);
        // Known limit: the library tells a connection never made only in its words.
        return if e.is_tls() || e.to_string().starts_with("Connection error") {
            UNREACHABLE
        } else if e.is_client() {
            LETTER_REFUSED
        } else {
            MAYBE_SENT
        }
        .into();
    };
    note("the outgoing server refused a letter", code);
    // 552 also means a blocked attachment or a full mailbox.
    let said = e.to_string().to_ascii_lowercase();
    let too_large = ["5.3.4", "5.2.3", "size", "too large"]
        .iter()
        .any(|words| said.contains(words));
    match code {
        552 if too_large => "附件太大，发信服务器没有接受",
        500.. => LETTER_REFUSED,
        _ => "发送失败，请稍后再试",
    }
    .into()
}
#[derive(Clone, Copy)]
pub(super) enum Caller<'a> {
    Owner(&'a App),
    Bot(&'a App, &'a str),
}

impl<'a> Caller<'a> {
    pub(super) fn app(self) -> &'a App {
        match self {
            Self::Owner(a) | Self::Bot(a, _) => a,
        }
    }

    pub(super) fn project(self) -> Option<String> {
        let Self::Bot(a, bot) = self else {
            return None;
        };
        let c = a.read_db();
        bot_workbench::live_bot_meta(a, &c, bot)
            .ok()
            .map(|bot| bot.project)
    }

    pub(super) fn workspace(self) -> Option<std::path::PathBuf> {
        crate::attachments::inside(self.app(), &self.project()?, "").ok()
    }

    pub(super) fn readable(self, path: &std::path::Path) -> bool {
        match self {
            Self::Owner(a) => a.hooks.execution().workload_readable(a, path, None),
            Self::Bot(a, _) => self
                .workspace()
                .is_some_and(|root| a.hooks.execution().workload_readable(a, path, Some(root))),
        }
    }

    pub(super) fn open_attachment(self, path: &std::path::Path) -> Option<std::fs::File> {
        if self.app().in_team() {
            // A member's service reads more than its Bots may: only what a run could reach
            // itself, with no link followed on the way.
            let within = self.readable(path).then_some(path);
            #[cfg(unix)]
            return within
                .and_then(|path| crate::attachments::open_bounded_regular_file(path, u64::MAX));
            #[cfg(not(unix))]
            return within.and(None::<std::fs::File>);
        }
        match self {
            Self::Bot(a, bot) => {
                let canonical = std::fs::canonicalize(path).ok()?;
                if !canonical.is_file() {
                    return None;
                }
                let (access, project) = {
                    let c = a.read_db();
                    let (access, _) = bot_config::run_settings(&c, bot).ok()?;
                    let project = bot_workbench::live_bot_meta(a, &c, bot).ok()?.project;
                    (access, project)
                };
                let project_path = std::path::Path::new(&project);
                let data_dir = a.data_dir();
                let protected =
                    crate::runner::protected_paths(&data_dir, &a.workspace_root, project_path)
                        .ok()?;
                if protected.iter().any(|wall| canonical.starts_with(wall)) {
                    return None;
                }
                if access != crate::runner::Access::Full {
                    let root = std::fs::canonicalize(project_path).ok()?;
                    let allowed_in_space = std::fs::canonicalize(a.space.root.join("mine"))
                        .ok()
                        .is_some_and(|mine| canonical.starts_with(&mine));
                    if !canonical.starts_with(&root) && !allowed_in_space {
                        return None;
                    }
                }
                #[cfg(unix)]
                {
                    crate::attachments::open_bounded_regular_file(&canonical, u64::MAX)
                }
                #[cfg(not(unix))]
                {
                    std::fs::OpenOptions::new()
                        .read(true)
                        .open(&canonical)
                        .ok()
                        .filter(|f| f.metadata().is_ok_and(|m| m.is_file()))
                }
            }
            Self::Owner(_) => {
                // Checked again once open, in case it was swapped; a pipe put there meanwhile must
                // not hold the request open waiting for a writer.
                let mut open = std::fs::OpenOptions::new();
                open.read(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
                open.open(path)
                    .ok()
                    .filter(|f| f.metadata().is_ok_and(|m| m.is_file()))
            }
        }
    }
}

/// The letter as it would leave: a draft is the same without the signature, which sending adds.
pub(super) async fn letter(
    a: &Account,
    folder: &str,
    body: &Value,
    signed: bool,
    caller: Caller<'_>,
) -> Result<lettre::Message, String> {
    // One draft, by its number: a list here would clear Drafts behind an approval to send.
    if !body["draft"].is_null() {
        body["draft"]
            .as_str()
            .and_then(|d| d.parse::<u32>().ok())
            .ok_or("draft 只能是一封草稿的编号")?;
    }
    let forwarded = match body["forward"].as_str() {
        Some(id) => Some(forwarded(a, folder, id).await?),
        None => None,
    };
    let files = files(a, folder, body, caller).await?;
    let to = mailboxes(&body["to"])?;
    if signed && to.is_empty() {
        return Err("至少要有一个收件人".into());
    }
    let from = lettre::message::Mailbox::new(
        (!a.name.is_empty()).then(|| a.name.clone()),
        a.address.parse().map_err(|_| "发件地址不对")?,
    );
    let subject = match (
        body["subject"].as_str().filter(|s| !s.is_empty()),
        forwarded.as_ref().map(|(subject, _)| subject),
    ) {
        (None, Some(original)) => format!("Fwd: {original}"),
        (subject, _) => subject.unwrap_or_default().to_owned(),
    };
    let mut message = lettre::Message::builder()
        .from(from.clone())
        // The copy filed in Sent needs one too: a reply to it threads by it.
        .message_id(Some(format!(
            "<{}@{}>",
            uuid::Uuid::new_v4(),
            from.email.domain()
        )))
        .subject(subject);
    if to.is_empty() {
        // A draft may not know who it is for yet.
        message = message.envelope(
            lettre::address::Envelope::new(Some(from.email.clone()), vec![from.email])
                .map_err(|_| "发件地址不对")?,
        );
    }
    for one in to {
        message = message.to(one);
    }
    for one in mailboxes(&body["cc"])? {
        message = message.cc(one);
    }
    let answers = match body["reply_to"].as_str() {
        // The letter being answered was just read, so this is usually asked of no server.
        Some(original) => MessageParser::default()
            .parse_headers(again(a, folder, original).await?.as_slice())
            .and_then(|m| m.message_id().map(str::to_owned)),
        // A draft carries what it answered in its own header.
        None => body["in_reply_to"].as_str().map(str::to_owned),
    };
    if let Some(id) = answers.filter(|id| !id.is_empty()) {
        let id = id.trim_matches(['<', '>']);
        message = message
            .in_reply_to(format!("<{id}>"))
            .references(format!("<{id}>"));
    }
    let mut text = body["text"].as_str().unwrap_or_default().to_owned();
    // Only an owner can compose rich text. Apply the same rule when replaying a saved request.
    let mut html = match caller {
        Caller::Owner(_) => mail_html(body).and_then(Value::as_str).map(str::to_owned),
        Caller::Bot(..) => None,
    };
    if signed && !a.signature.trim().is_empty() {
        let signature = a.signature.trim();
        text = format!("{}\n\n-- \n{signature}", text.trim_end());
        if let Some(html) = html.as_mut() {
            html.push_str(&format!(
                "<p>-- <br>{}</p>",
                escape(signature).replace('\n', "<br>")
            ));
        }
    }
    // Below the signature, as mail apps put it; its attachments ride along in `files`.
    if let Some((_, block)) = forwarded {
        text.push_str(&block);
        if let Some(html) = html.as_mut() {
            html.push_str(&format!("<pre>{}</pre>", escape(block.trim_start())));
        }
    }
    use lettre::message::{MultiPart, SinglePart};
    // The owner's formatting, with the words alone beside it for readers that show no HTML.
    let words = html.map(|html| MultiPart::alternative_plain_html(text.clone(), html));
    if files.is_empty() {
        return match words {
            Some(words) => message.multipart(words),
            None => message.singlepart(SinglePart::plain(text)),
        }
        .map_err(|_| "邮件内容不完整".into());
    }
    let mixed = match words {
        Some(words) => MultiPart::mixed().multipart(words),
        None => MultiPart::mixed().singlepart(SinglePart::plain(text)),
    };
    message
        .multipart(files.into_iter().fold(mixed, MultiPart::singlepart))
        .map_err(|_| "邮件内容不完整".into())
}
/// What goes with the letter, ten at most and 25 MB together, as most mail servers take:
/// `attachments` the owner picked in the panel, as `{name, data}` with the bytes in base64;
/// `files`, paths on this computer a Bot names; and the attachments of the letter `forward`ed.
pub const FILES_LIMIT: usize = 25 * 1024 * 1024;
pub(super) async fn files(
    a: &Account,
    folder: &str,
    body: &Value,
    caller: Caller<'_>,
) -> Result<Vec<lettre::message::SinglePart>, String> {
    use base64::Engine;
    let listed = |key: &str| body.get(key).filter(|list| !list.is_null());
    let mut all: Vec<(String, Vec<u8>)> = Vec::new();
    for file in
        listed("attachments").map_or(Ok(&Vec::new()), |l| l.as_array().ok_or("附件内容不对"))?
    {
        let name = file["name"].as_str().ok_or("附件名字不对")?;
        let bytes = file["data"]
            .as_str()
            .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            .ok_or("附件内容不对")?;
        all.push((name.to_owned(), bytes));
    }
    for path in listed("files").map_or(Ok(&Vec::new()), |l| {
        l.as_array().ok_or("files 要写文件路径的列表")
    })? {
        use std::io::Read;
        let path = std::path::Path::new(path.as_str().ok_or("files 要写文件路径的列表")?);
        let unreadable = || format!("读不到这个文件：{}", path.display());
        if !path.is_absolute() || !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
            return Err(unreadable());
        }
        let file = caller.open_attachment(path).ok_or_else(unreadable)?;
        // No more than what is left of the limit, and one byte to tell it went over: a disk
        // image named here is refused, not loaded.
        let left = FILES_LIMIT.saturating_sub(all.iter().map(|(_, b)| b.len()).sum());
        let mut bytes = Vec::new();
        file.take(left as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unreadable())?;
        if bytes.len() > left {
            return Err("附件加起来不能超过 25 MB".into());
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        all.push((name.unwrap_or_default(), bytes));
    }
    if let Some(id) = body["forward"].as_str() {
        let raw = again(a, folder, id).await?;
        let m = MessageParser::default()
            .parse(raw.as_slice())
            .ok_or("这封邮件解析不了")?;
        for part in m.attachments() {
            // Nobody here chose this name: one too long to send keeps its end, with the extension.
            let name = plain(part.attachment_name().unwrap_or_default());
            let end = &name[name.ceil_char_boundary(name.len().saturating_sub(255))..];
            let name = if end.trim().is_empty() { "附件" } else { end };
            all.push((name.to_owned(), part.contents().to_vec()));
        }
    }
    if all.len() > 10 {
        return Err("附件最多 10 个".into());
    }
    if all.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() > FILES_LIMIT {
        return Err("附件加起来不能超过 25 MB".into());
    }
    all.into_iter()
        .map(|(name, bytes)| {
            if name.trim().is_empty() || name.len() > 255 {
                return Err("附件名字不对".to_owned());
            }
            Ok(lettre::message::Attachment::new(name).body(
                bytes,
                lettre::message::header::ContentType::parse("application/octet-stream").unwrap(),
            ))
        })
        .collect()
}
/// The forwarded letter's subject, and the block that goes under the new words: its headers
/// and all its words, not the 64 KB the panel shows.
pub(super) async fn forwarded(
    a: &Account,
    folder: &str,
    id: &str,
) -> Result<(String, String), String> {
    let raw = again(a, folder, id).await?;
    let m = MessageParser::default()
        .parse(raw.as_slice())
        .ok_or("这封邮件解析不了")?;
    let words = m
        .body_text(0)
        .filter(|t| !t.trim().is_empty())
        .map(|t| t.into_owned())
        .or_else(|| html(&m).map(mail_parser::decoders::html::html_to_text))
        .unwrap_or_default();
    let subject = m.subject().map(plain).unwrap_or_default();
    let block = format!(
        "\n\n---------- Forwarded message ---------\nFrom: {}\nDate: {}\nSubject: {subject}\nTo: {}\n\n{words}",
        names(m.from()).join(", "),
        m.date().map(utc).unwrap_or_default(),
        names(m.to()).join(", "),
    );
    Ok((subject, block))
}
/// `&`, `<` and `>` as HTML (and Slack) write them.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
pub(super) async fn send(
    a: &Account,
    folder: &str,
    body: &Value,
    caller: Caller<'_>,
) -> Result<Value, String> {
    let message = letter(a, folder, body, true, caller).await?;
    smtp(a)?
        .send(message.clone())
        .await
        .map_err(|e| unsent(a, &e))?;
    // Gmail and Microsoft file what they relay by themselves; the rest only keep what a client
    // puts in Sent.
    let filed = a.pop
        || a.microsoft
        || a.incoming.0.ends_with("gmail.com")
        || file_sent(a, &message).await.is_some();
    // Sent is sent: a draft left behind would only be sent twice.
    let forgotten = match body["draft"].as_str() {
        Some(old) => forget_draft(a, old).await.is_ok(),
        None => true,
    };
    let warning = match (filed, forgotten) {
        (true, true) => return Ok(json!({"sent": true})),
        (false, true) => "已发出，但没能存进「已发送」",
        (true, false) => "已发出，但原来的草稿没能删掉",
        (false, false) => "已发出，但没能存进「已发送」，原来的草稿也没能删掉",
    };
    Ok(json!({"sent": true, "warning": warning}))
}
/// A copy in Sent; `None` where it could not be put there.
pub(super) async fn file_sent(a: &Account, message: &lettre::Message) -> Option<()> {
    let mut s = imap(a).await.ok()?;
    let list = listing(&mut s).await.ok()?;
    let sent = match find(&list, "sent") {
        Some(sent) => Some(sent.to_owned()),
        // A mailbox nobody has sent from by IMAP has none yet: make it, as mail apps do, or
        // what is sent here is kept nowhere.
        None => {
            let name = new_sent(&list);
            if s.create(&name).await.is_ok() {
                let _ = s.subscribe(&name).await;
                Some(name)
            } else {
                // Another send may have created Sent since the first LIST.
                listing(&mut s)
                    .await
                    .ok()
                    .and_then(|list| find(&list, "sent").map(str::to_owned))
            }
        }
    };
    let filed = match sent {
        Some(sent) => s
            .append(&sent, Some("(\\Seen)"), None, message.formatted())
            .await
            .ok(),
        None => None,
    };
    park(a, s, None);
    filed
}
/// Files the letter in Drafts, then drops the draft it replaces.
pub(super) async fn draft(
    a: &Account,
    folder: &str,
    body: &Value,
    caller: Caller<'_>,
) -> Result<Value, String> {
    if a.pop {
        return Err("POP3 邮箱没有草稿箱".into());
    }
    let message = letter(a, folder, body, false, caller).await?;
    let mut s = imap(a).await?;
    let list = listing(&mut s).await?;
    let drafts = find(&list, "drafts")
        .ok_or("这个邮箱没有草稿箱")?
        .to_owned();
    s.append(&drafts, Some("(\\Draft \\Seen)"), None, message.formatted())
        .await
        .map_err(failed)?;
    park(a, s, None);
    // Saved already: a failure here must not read as one, or saving again makes a second copy.
    if let Some(old) = body["draft"].as_str() {
        if forget_draft(a, old).await.is_err() {
            return Ok(
                json!({"saved": true, "folder": drafts, "warning": "新草稿存好了，但原来那份没能删掉"}),
            );
        }
    }
    Ok(json!({"saved": true, "folder": drafts}))
}
/// Moves the draft it replaces to the trash, as any deletion does: what the panel could not
/// carry over, such as attachments or formatting, is still there to get back.
pub(super) async fn forget_draft(a: &Account, id: &str) -> Result<(), String> {
    let id = uid(id)?.to_string();
    let mut s = imap(a).await?;
    let list = listing(&mut s).await?;
    park(a, s, None);
    let drafts = find(&list, "drafts").ok_or("这个邮箱没有草稿箱")?;
    match remove(a, drafts, &id).await {
        // Already deleted elsewhere, which is all that was wanted.
        Err(e) if e == GONE => Ok(()),
        done => done.map(drop),
    }
}
