//! Mailboxes the owner signs into on a mail island. The owner's panel and the bots' `mail`
//! connector both come through `request`, so a bot can do nothing here the panel can't.
use super::*;
use crate::connectors::{Hub, Request};
use crate::credentials::Store;
use futures_util::TryStreamExt;
use lettre::{
    transport::smtp::authentication::{Credentials, Mechanism},
    AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
};
use mail_parser::{Address, MessageParser, MimeHeaders};
use rusqlite::OptionalExtension;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio_rustls::{rustls, TlsConnector};

pub mod microsoft;

pub const CONNECTOR: &str = "mail";
pub const HINT: &str = "邮箱挂件里登录的邮箱。GET /accounts 列出邮箱；GET /{account}/folders 列出文件夹，role 是 inbox、sent、junk、archive、trash、drafts；GET /{account}/messages（query: folder 默认 INBOX，q 按发件人和主题筛最近 200 封，unseen=1 只要未读，seen=1 只要已读；每次 50 封，more 为 true 时用 skip=已拿到的封数 取更早的）；GET /{account}/messages/{id}?folder= 读全文，Bot 读取保留未读状态；POST /{account}/messages/{id}/attachments/{n}/save?folder= 把第 n 个附件（从 0 数）存进你的工作目录，返回 path，可以直接读，也可以放进 files 发出去；POST /{account}/send（body: to, cc, subject, text, reply_to 是要回复的邮件 id，forward 是要转发的邮件 id（原信和它的附件附在后面，subject 不写就是 Fwd: 原主题），这两封不在 INBOX 时 query 加 folder；files 是要附上的文件在这台电脑上的完整路径列表，加上转发的附件最多 10 个、共 25 MB；签名自动加在末尾；draft 是草稿箱里那一封草稿的 id，发出后移到垃圾箱）；POST /{account}/drafts 存到草稿箱，body 同 send，不用主人批准；draft 是要替换的那一封旧草稿 id，旧的移到垃圾箱（替换要主人批准）；PATCH /{account}/messages/{id}?folder=（body: seen, flagged, move_to 是文件夹 name；id 可以用逗号连多封）；DELETE /{account}/messages/{id}?folder= 移到垃圾箱，已在垃圾箱里就彻底删除；id 也可以用逗号连多封。POP3 邮箱只有 INBOX；Genmubot 会同步已读状态，不能加星或移动。";
const WAIT: Duration = Duration::from_secs(30);
const PAGE: usize = 50;
/// How far back `q` looks. Known limit: filtered here, not by the server's SEARCH, which wants
/// literals for anything but ASCII; a server-side search when 200 is not enough.
const RECENT: usize = 200;
const TEXT_LIMIT: usize = 64 * 1024;
const UNREACHABLE: &str = "连不上邮件服务器，检查服务器地址和端口";
const REFUSED: &str = "邮箱拒绝了这个账号或密码";
const OUTGOING: &str = "发信服务器拒绝了这个账号或密码";
const GOOGLE_REFUSED: &str = "Gmail 拒绝了这次谷歌登录，到设置的连接器里重新连接 Gmail";
const MICROSOFT_REFUSED: &str = "Outlook 拒绝了这次登录，确认在 Microsoft 页面登录的就是这个邮箱";
/// What the owner set in Settings, kept beside the login and kept through a new one.
const SETTINGS: [&str; 7] = [
    "name",
    "signature",
    "folders",
    "pins",
    "unread_only",
    "bot",
    "bots",
];

pub fn key(island: &str) -> String {
    format!("mail:{island}")
}

struct Account {
    pop: bool,
    /// Signed in through the Gmail connector: `password` is then a Google access token.
    google: bool,
    /// Signed in on Microsoft's page: `password` is then this mailbox's own access token.
    microsoft: bool,
    address: String,
    name: String,
    signature: String,
    user: String,
    password: String,
    incoming: (String, u16),
    outgoing: (String, u16),
    allow_loopback_plain: bool,
}
fn from_fields(fields: &BTreeMap<String, String>) -> Result<Account, String> {
    let text = |key: &str| {
        fields
            .get(key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty() && v.len() <= 320)
            .ok_or_else(|| format!("缺少 {key}"))
    };
    let port = |key: &str| {
        text(key)?
            .parse::<u16>()
            .map_err(|_| format!("{key} 不是端口"))
    };
    let address = text("address")?;
    if !address.contains('@') {
        return Err("邮箱地址不对".into());
    }
    Ok(Account {
        pop: fields.get("protocol").is_some_and(|p| p == "pop"),
        google: fields.get("google").is_some_and(|g| g == "1"),
        microsoft: fields.get("microsoft").is_some_and(|m| m == "1"),
        user: text("user").unwrap_or_else(|_| address.clone()),
        password: fields.get("password").cloned().unwrap_or_default(),
        incoming: (text("in_host")?, port("in_port")?),
        outgoing: (text("out_host")?, port("out_port")?),
        name: text("name").unwrap_or_default(),
        signature: fields.get("signature").cloned().unwrap_or_default(),
        address,
        allow_loopback_plain: cfg!(test),
    })
}
fn saved(store: &Store, id: &str) -> Result<Account, String> {
    store.with_entry(&key(id), |entry| {
        let saved = entry
            .filter(|e| e.fields.contains_key("password"))
            .ok_or("这个邮箱还没有登录")?;
        from_fields(&saved.fields)
    })
}
/// Ready to talk to its servers: a Google or Microsoft sign-in fetches a live token each time.
async fn account(a: &crate::App, hub: &Hub, id: &str) -> Result<Account, String> {
    authenticate(a, hub, id, saved(&hub.store, id)?).await
}
fn allow_loopback_plain(a: &App) -> bool {
    cfg!(test) || a.hooks.test().is_some_and(|t| t.allow_loopback_http())
}
async fn authenticate(a: &App, hub: &Hub, id: &str, mut acct: Account) -> Result<Account, String> {
    acct.allow_loopback_plain = allow_loopback_plain(a);
    if acct.google {
        acct.password = hub.google_mail(a).await?;
    } else if acct.microsoft {
        acct.password = hub.microsoft_mail(&key(id)).await?;
    }
    Ok(acct)
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug> Io for T {}
type Stream = Box<dyn Io>;

/// A server that goes quiet mid-answer fails the command after `limit` instead of holding it,
/// and with it every widget's schedule, forever. The clock starts when an answer is awaited and
/// restarts with each byte, so a long letter coming slowly still comes.
#[derive(Debug)]
struct Quiet<S> {
    inner: S,
    limit: Duration,
    deadline: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}
impl<S: AsyncRead + Unpin> AsyncRead for Quiet<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use std::future::Future;
        use std::task::Poll;
        if let Poll::Ready(read) = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf) {
            self.deadline = None;
            return Poll::Ready(read);
        }
        let limit = self.limit;
        let deadline = self
            .deadline
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        match deadline.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(std::io::ErrorKind::TimedOut.into())),
            Poll::Pending => Poll::Pending,
        }
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for Quiet<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        // A new command: a wait given up on before (a parked session) is not counted against it.
        self.deadline = None;
        std::pin::Pin::new(&mut self.inner).poll_write(cx, data)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
fn bounded<S: Io + 'static>(inner: S) -> Stream {
    Box::new(Quiet {
        inner,
        limit: WAIT,
        deadline: None,
    })
}

/// Always TLS from the first byte: 993 and 995. Tests talk plain to a server on this machine.
async fn connect(
    (host, port): &(String, u16),
    allow_loopback_plain: bool,
) -> Result<Stream, String> {
    let tcp = tokio::time::timeout(WAIT, tokio::net::TcpStream::connect((host.as_str(), *port)))
        .await
        .map_err(|_| UNREACHABLE)?
        .map_err(|_| UNREACHABLE)?;
    if allow_loopback_plain && host == "127.0.0.1" {
        return Ok(bounded(tcp));
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| UNREACHABLE)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| UNREACHABLE)?;
    let tls = tokio::time::timeout(
        WAIT,
        TlsConnector::from(Arc::new(config)).connect(name, tcp),
    )
    .await
    .map_err(|_| UNREACHABLE)?
    .map_err(|_| UNREACHABLE)?;
    Ok(bounded(tls))
}

/// SASL XOAUTH2, as Google and Microsoft both take it: the token once, then nothing for the
/// error the server may send back.
struct Xoauth2(Option<String>);
impl async_imap::Authenticator for Xoauth2 {
    type Response = String;
    fn process(&mut self, _: &[u8]) -> String {
        self.0.take().unwrap_or_default()
    }
}
type Imap = async_imap::Session<Stream>;
/// Signing in is most of the wait (Gmail takes seconds), so a mailbox's sessions are kept between
/// requests. Several each: the panel asks for its folders and its list at the same time. Each
/// with when it was parked and the folder it was left in, where that is known.
type Kept = Vec<(Imap, std::time::SystemTime, Option<String>)>;
static IDLE: std::sync::LazyLock<std::sync::Mutex<HashMap<String, Kept>>> =
    std::sync::LazyLock::new(Default::default);
/// Under the 30 minutes an IMAP server may keep a quiet session.
const KEEP: Duration = Duration::from_secs(25 * 60);
/// How long since, by the wall clock: a computer asleep in between has lost the session.
fn quiet(at: std::time::SystemTime) -> Duration {
    at.elapsed().unwrap_or(Duration::MAX)
}
fn idle_key(a: &Account) -> String {
    let secret = Sha256::digest(a.password.as_bytes());
    format!("{}:{}:{}:{secret:x}", a.incoming.0, a.incoming.1, a.user)
}
async fn imap(a: &Account) -> Result<Imap, String> {
    let key = idle_key(a);
    loop {
        let kept = IDLE.lock().unwrap().get_mut(&key).and_then(Vec::pop);
        let Some((mut s, at, _)) = kept else { break };
        if quiet(at) < KEEP && alive(&mut s).await {
            return Ok(s);
        }
    }
    login(a).await
}
/// A server that dropped it quietly may not answer at all, and one that hung up says nothing
/// more: `noop()` takes that silence for its answer, so the answer itself is waited for.
async fn alive(s: &mut Imap) -> bool {
    let answer = s.run_command_and_check_ok("NOOP");
    matches!(
        tokio::time::timeout(Duration::from_secs(5), answer).await,
        Ok(Ok(()))
    )
}
/// One left in `folder` that still answers: it has nothing to select. Gmail takes a seventh of a
/// second over any command, and a letter is opened right after the list or the letter before it.
async fn left_in(a: &Account, folder: &str) -> Option<Imap> {
    let mut s = {
        let mut idle = IDLE.lock().unwrap();
        let kept = idle.get_mut(&idle_key(a))?;
        let at = kept
            .iter()
            .position(|(_, at, left)| left.as_deref() == Some(folder) && quiet(*at) < KEEP)?;
        kept.swap_remove(at).0
    };
    alive(&mut s).await.then_some(s)
}
/// Done with it: back to wait for the next request instead of logging out. `folder` is the one
/// it has selected, when the caller knows.
fn park(a: &Account, s: Imap, folder: Option<&str>) {
    prune_idle();
    let mut idle = IDLE.lock().unwrap();
    let kept = idle.entry(idle_key(a)).or_default();
    // Known limit: four a mailbox is more than the panel ever asks for at once.
    if kept.len() < 4 {
        kept.push((s, std::time::SystemTime::now(), folder.map(str::to_owned)));
    }
}
/// Sweep expired cached raw MIME bodies and expired idle IMAP sessions.
pub fn prune_idle() {
    let expired_imap: Vec<Imap> = {
        let mut idle = IDLE.lock().unwrap();
        let mut dropped = Vec::new();
        // A renewed token is a new key: nothing asks again for what waits under the old one.
        idle.retain(|_, kept| {
            let mut i = 0;
            while i < kept.len() {
                if quiet(kept[i].1) >= KEEP {
                    dropped.push(kept.swap_remove(i).0);
                } else {
                    i += 1;
                }
            }
            !kept.is_empty()
        });
        dropped
    };
    drop(expired_imap);
    prune_read(&mut READ.lock().unwrap(), Instant::now());
}
async fn login(a: &Account) -> Result<Imap, String> {
    let mut client = async_imap::Client::new(connect(&a.incoming, a.allow_loopback_plain).await?);
    client.read_response().await.map_err(|_| UNREACHABLE)?;
    let session = if a.google || a.microsoft {
        let line = format!("user={}\x01auth=Bearer {}\x01\x01", a.user, a.password);
        let refused = if a.google {
            GOOGLE_REFUSED
        } else {
            MICROSOFT_REFUSED
        };
        tokio::time::timeout(WAIT, client.authenticate("XOAUTH2", Xoauth2(Some(line))))
            .await
            .map_err(|_| UNREACHABLE)?
            .map_err(|_| refused.to_owned())?
    } else {
        tokio::time::timeout(WAIT, client.login(&a.user, &a.password))
            .await
            .map_err(|_| UNREACHABLE)?
            .map_err(|_| REFUSED.to_owned())?
    };
    let mut session = session;
    // NetEase refuses SELECT ("Unsafe Login") from a client that never said who it is.
    let _ = session
        .id([("name", Some("genmubot")), ("version", Some("1"))])
        .await;
    Ok(session)
}
fn failed(e: async_imap::error::Error) -> String {
    format!("邮件服务器出错：{e}")
}

/// POP3 is a dozen lines of text, so it is spoken here rather than pulled in.
struct Pop(BufReader<Stream>);
impl Pop {
    async fn open(a: &Account) -> Result<Self, String> {
        let mut pop = Self(BufReader::new(
            connect(&a.incoming, a.allow_loopback_plain).await?,
        ));
        pop.line().await?;
        pop.say(&format!("USER {}", a.user)).await?;
        pop.say(&format!("PASS {}", a.password))
            .await
            .map_err(|_| REFUSED.to_owned())?;
        Ok(pop)
    }
    async fn line(&mut self) -> Result<String, String> {
        let mut line = String::new();
        tokio::time::timeout(WAIT, self.0.read_line(&mut line))
            .await
            .map_err(|_| UNREACHABLE)?
            .map_err(|_| UNREACHABLE)?;
        line.starts_with("+OK")
            .then_some(line)
            .ok_or_else(|| "邮件服务器拒绝了这个操作".to_owned())
    }
    async fn say(&mut self, command: &str) -> Result<String, String> {
        if command.contains(['\r', '\n']) {
            return Err("命令里不能有换行".into());
        }
        self.0
            .get_mut()
            .write_all(format!("{command}\r\n").as_bytes())
            .await
            .map_err(|_| UNREACHABLE)?;
        self.line().await
    }
    /// A multi-line answer, dot-stuffing undone.
    async fn many(&mut self, command: &str) -> Result<Vec<u8>, String> {
        self.say(command).await?;
        let mut all = Vec::new();
        loop {
            let mut line = Vec::new();
            let read = tokio::time::timeout(WAIT, self.0.read_until(b'\n', &mut line))
                .await
                .map_err(|_| UNREACHABLE)?
                .map_err(|_| UNREACHABLE)?;
            if read == 0 || line == b".\r\n" || line == b".\n" {
                return Ok(all);
            }
            all.extend_from_slice(line.strip_prefix(b".").unwrap_or(&line));
        }
    }
    /// Message numbers by their lasting ids, oldest first.
    async fn ids(&mut self) -> Result<Vec<(String, String)>, String> {
        let list = self.many("UIDL").await?;
        Ok(String::from_utf8_lossy(&list)
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(n, id)| (n.to_owned(), id.trim().to_owned()))
            .collect())
    }
    async fn number(&mut self, id: &str) -> Result<String, String> {
        self.ids()
            .await?
            .into_iter()
            .find(|(_, uid)| uid == id)
            .map(|(n, _)| n)
            .ok_or_else(|| "没有这封邮件".to_owned())
    }
    async fn quit(mut self) -> Result<(), String> {
        self.say("QUIT").await.map(|_| ())
    }
}

/// Header words without the marks that turn text around (U+202E and kin): a forged sender
/// uses them to show one address while being another.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}
fn names(address: Option<&Address>) -> Vec<String> {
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
fn summary(id: String, header: &[u8], seen: Option<bool>, flagged: Option<bool>) -> Value {
    let parsed = MessageParser::default().parse_headers(header);
    summarize(id, parsed.as_ref(), seen, flagged)
}

fn summarize(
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
/// Only the display fields of a letter exported by the mailbox belong in the timeline.
/// Reading a conversation never opens the mailbox or reads a file from a Bot's workspace.
pub(super) fn attachment_summary(bytes: &[u8]) -> Option<Value> {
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

fn whole(id: &str, raw: &[u8], seen: Option<bool>) -> Result<Value, String> {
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
fn html<'x>(m: &'x mail_parser::Message) -> Option<&'x str> {
    match &m.html_part(0)?.body {
        mail_parser::PartType::Html(html) => Some(html),
        _ => None,
    }
}
/// The letter as its sender laid it out, for the owner's panel: the pictures sent with it put
/// in place, links opening a new tab. Bots read `text` instead.
const STYLE: &str = "html{overflow-wrap:anywhere;background:#fff;color:#1f1f24;color-scheme:light}\
body{margin:14px;font:15px/1.6 -apple-system,BlinkMacSystemFont,'Segoe UI','Hiragino Sans','PingFang SC','Microsoft YaHei',sans-serif}\
img{max-width:100%;height:auto}table{max-width:100%}pre{white-space:pre-wrap}\
blockquote{margin:8px 0;padding-left:10px;border-left:3px solid #d4d4dc;color:#5c5c66}";
fn page(raw: &[u8]) -> Option<String> {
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
    for part in &m.parts {
        let (Some(id), Some(kind)) = (part.content_id(), part.content_type()) else {
            continue;
        };
        let data = format!(
            "data:{}/{};base64,{}",
            kind.ctype(),
            kind.subtype().unwrap_or("octet-stream"),
            base64::engine::general_purpose::STANDARD.encode(part.contents())
        );
        page = page.replace(&format!("cid:{id}"), &data);
    }
    Some(page)
}
/// In UTC, so the list sorts by plain string order.
fn utc(date: &mail_parser::DateTime) -> String {
    mail_parser::DateTime::from_timestamp(date.to_timestamp()).to_rfc3339()
}
fn newest(list: &mut [Value]) {
    list.sort_by(|a, b| b["date"].as_str().cmp(&a["date"].as_str()));
}
fn matches(item: &Value, q: &str) -> bool {
    ["from", "subject"].iter().any(|k| {
        item[k]
            .as_str()
            .is_some_and(|v| v.to_lowercase().contains(q))
    })
}

// POP3 provides a stable UIDL but no read flag. Store that flag for devices on this workbench.
fn pop_reads(app: &App, account: &Account) -> rusqlite::Result<std::collections::HashSet<String>> {
    let c = app.db();
    let mut query = c.prepare_cached("SELECT uid FROM pop_mail_reads WHERE mailbox=?")?;
    let rows = query.query_map([watch_fingerprint(account)], |row| row.get(0))?;
    rows.collect()
}

fn mark_pop(app: &App, account: &Account, ids: &[&str], seen: bool) -> rusqlite::Result<()> {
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

/// Newest first, a page at a time from `skip`. `seen` keeps only read (true) or unread (false).
/// Known limit: paged by position, so mail arriving between pages can come twice (the panel drops
/// ids it has); a UID cursor if that shows.
async fn list(
    app: &App,
    a: &Account,
    folder: &str,
    q: Option<&str>,
    seen: Option<bool>,
    skip: usize,
) -> Result<Value, String> {
    // A search filters the recent window here, so it pages after filtering.
    let (from, take) = if q.is_some() {
        (0, RECENT)
    } else {
        (skip, PAGE)
    };
    let (mut items, older) = if a.pop {
        let mut pop = Pop::open(a).await?;
        let mut ids = pop.ids().await?;
        let reads = pop_reads(app, a).map_err(|e| e.to_string())?;
        if let Some(filter) = seen {
            ids.retain(|(_, uid)| reads.contains(uid) == filter);
        }
        let (range, older) = window(ids.len(), from, take);
        let mut items = Vec::new();
        for (n, id) in ids[range].iter().rev() {
            let header = pop.many(&format!("TOP {n} 0")).await?;
            items.push(summary(id.clone(), &header, Some(reads.contains(id)), None));
        }
        pop.quit().await?;
        (items, older)
    } else {
        let mut s = imap(a).await?;
        let exists = s.select(folder).await.map_err(failed)?.exists as usize;
        let mut items = Vec::new();
        let (range, older) = if let Some(seen) = seen {
            let mut uids: Vec<u32> = s
                .uid_search(if seen { "SEEN" } else { "UNSEEN" })
                .await
                .map_err(failed)?
                .into_iter()
                .collect();
            uids.sort_unstable();
            let (range, older) = window(uids.len(), from, take);
            let picked = uids[range].iter().map(u32::to_string).collect::<Vec<_>>();
            (picked.join(","), older)
        } else {
            let (range, older) = window(exists, from, take);
            let seq = if range.is_empty() {
                String::new()
            } else {
                format!("{}:{}", range.start + 1, range.end)
            };
            (seq, older)
        };
        if !range.is_empty() {
            // Only what a line shows: Gmail's full headers are many times the size.
            let query = "(UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE)])";
            let fetched: Vec<async_imap::types::Fetch> = if seen.is_some() {
                s.uid_fetch(range, query)
                    .await
                    .map_err(failed)?
                    .try_collect()
                    .await
            } else {
                s.fetch(range, query)
                    .await
                    .map_err(failed)?
                    .try_collect()
                    .await
            }
            .map_err(failed)?;
            for f in &fetched {
                let flags: Vec<_> = f.flags().collect();
                items.push(summary(
                    f.uid.unwrap_or_default().to_string(),
                    f.header().unwrap_or_default(),
                    Some(flags.contains(&async_imap::types::Flag::Seen)),
                    Some(flags.contains(&async_imap::types::Flag::Flagged)),
                ));
            }
        }
        park(a, s, Some(folder));
        (items, older)
    };
    newest(&mut items);
    let more = match q {
        Some(q) => {
            let q = q.to_lowercase();
            items.retain(|item| matches(item, &q));
            items.drain(..skip.min(items.len()));
            items.len() > PAGE
        }
        None => older,
    };
    items.truncate(PAGE);
    Ok(json!({"address": a.address, "folder": folder, "messages": items, "more": more}))
}
/// Which of `len` letters, oldest first, make the page `from` back from the newest, and whether
/// older ones are left. Cut by position, never by date, so the next page starts where it ends.
fn window(len: usize, from: usize, take: usize) -> (std::ops::Range<usize>, bool) {
    let end = len.saturating_sub(from);
    let start = end.saturating_sub(take);
    (start..end, start > 0)
}
/// Just these letters, by id: an approval card names what it will change before it is decided.
async fn picked(a: &Account, folder: &str, ids: &str) -> Result<Value, String> {
    let mut items = Vec::new();
    if !a.pop {
        let mut s = imap(a).await?;
        s.select(folder).await.map_err(failed)?;
        items = picked_in(&mut s, ids).await?.0;
        park(a, s, Some(folder));
    }
    Ok(json!({"address": a.address, "folder": folder, "messages": items, "more": false}))
}
async fn picked_in(s: &mut Imap, ids: &str) -> Result<(Vec<Value>, HashMap<u32, String>), String> {
    let fetched: Vec<async_imap::types::Fetch> = s
        .uid_fetch(
            uids(ids)?,
            "(UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE)])",
        )
        .await
        .map_err(failed)?
        .try_collect()
        .await
        .map_err(failed)?;
    let mut items = Vec::new();
    let mut senders = HashMap::new();
    for f in &fetched {
        let Some(uid) = f.uid else { continue };
        let flags: Vec<_> = f.flags().collect();
        let header = MessageParser::default().parse_headers(f.header().unwrap_or_default());
        if let Some(from) = header.as_ref().and_then(|message| message.from()) {
            let mut addresses = from.iter();
            let address = addresses.next().and_then(|from| from.address());
            if let (Some(address), None) = (address, addresses.next()) {
                senders.insert(uid, plain(address));
            }
        }
        items.push(summarize(
            uid.to_string(),
            header.as_ref(),
            Some(flags.contains(&async_imap::types::Flag::Seen)),
            Some(flags.contains(&async_imap::types::Flag::Flagged)),
        ));
    }
    newest(&mut items);
    Ok((items, senders))
}
fn uid(id: &str) -> Result<u32, String> {
    id.parse().map_err(|_| "没有这封邮件".to_owned())
}
/// Several at once as "1,2,3": what is done to a pick of letters is one command.
fn uids(id: &str) -> Result<String, String> {
    Ok(id
        .split(',')
        .map(|one| uid(one).map(|n| n.to_string()))
        .collect::<Result<Vec<_>, _>>()?
        .join(","))
}
struct RawLetter {
    bytes: Vec<u8>,
    seen: Option<bool>,
    uid_validity: Option<u32>,
}

/// Only opening the message in the owner's mailbox consumes IMAP's unread flag.
async fn raw(
    a: &Account,
    folder: &str,
    id: &str,
    identify: bool,
    mark_read: bool,
) -> Result<RawLetter, String> {
    if a.pop {
        let mut pop = Pop::open(a).await?;
        let n = pop.number(id).await?;
        let raw = pop.many(&format!("RETR {n}")).await?;
        pop.quit().await?;
        return Ok(RawLetter {
            bytes: raw,
            seen: None,
            uid_validity: None,
        });
    }
    let id = uid(id)?.to_string();
    // The association needs UIDVALIDITY from the same selection as the fetched body.
    let cached = if identify {
        None
    } else {
        left_in(a, folder).await
    };
    if let Some(mut s) = cached {
        match body(&mut s, &id, mark_read).await {
            Ok(Some(raw)) => {
                park(a, s, Some(folder));
                return Ok(raw);
            }
            // No letter: a refusal and a server that hung up read the same. Back it goes, to be
            // asked whether it lives, and the letter is asked for the way it always was.
            Ok(None) => park(a, s, None),
            Err(_) => {}
        }
    }
    let mut s = imap(a).await?;
    let selected = s.select(folder).await.map_err(failed)?;
    let raw = body(&mut s, &id, mark_read).await.map_err(failed)?;
    park(a, s, Some(folder));
    let mut raw = raw.ok_or("没有这封邮件")?;
    raw.uid_validity = selected
        .uid_validity
        .filter(|validity| identify && *validity != 0);
    Ok(raw)
}
/// One letter of the selected folder, whole. A session left selected is also told of flags
/// changed elsewhere in the same answer; only the letter itself comes with a body.
async fn body(
    s: &mut Imap,
    id: &str,
    mark_read: bool,
) -> Result<Option<RawLetter>, async_imap::error::Error> {
    let fetched: Vec<_> = s
        .uid_fetch(
            id,
            if mark_read {
                "(UID BODY[] FLAGS)"
            } else {
                "(UID FLAGS BODY.PEEK[])"
            },
        )
        .await?
        .try_collect()
        .await?;
    let Some(primary) = fetched.iter().find(|f| f.body().is_some()) else {
        return Ok(None);
    };
    let bytes = primary.body().unwrap().to_vec();
    let uid = primary.uid.or_else(|| id.parse::<u32>().ok());
    let seq = primary.message;
    let seen = fetched.iter().any(|f| {
        let same = match (uid, f.uid) {
            (Some(a), Some(b)) => a == b,
            _ => f.message == seq,
        };
        same && f.flags().any(|flag| flag == async_imap::types::Flag::Seen)
    });
    // RFC 3501 §6.4.5: FETCH BODY[] on a read-write SELECT implicitly sets \Seen,
    // even when a server evaluates FLAGS before BODY[] or emits the flag in a sibling FETCH.
    Ok(Some(RawLetter {
        bytes,
        seen: Some(seen || mark_read),
        uid_validity: None,
    }))
}
/// The letters just read, whole. The page, the pictures and the attachments of one are asked for
/// right after it, and a message under one UID never changes.
type Read = std::collections::VecDeque<(String, Arc<Vec<u8>>, Instant)>;
static READ: std::sync::LazyLock<std::sync::Mutex<Read>> =
    std::sync::LazyLock::new(Default::default);
/// With the secret's hash, like `idle_key`: one shared backend serves many people, and a letter
/// kept here goes only to whoever could sign in and fetch it anyway.
fn read_key(a: &Account, folder: &str, id: &str) -> String {
    format!("{}\n{folder}\n{id}", idle_key(a))
}
/// Known limit: the last eight, 8 MB between them, kept for 5 minutes. A letter bigger than that
/// alone is not kept, and its page and attachments fetch it again as they always did.
const READ_BYTES: usize = 8 << 20;
const READ_TTL: Duration = Duration::from_secs(5 * 60);
fn prune_read(read: &mut Read, now: Instant) {
    read.retain(|(_, _, at)| now.saturating_duration_since(*at) < READ_TTL);
}
fn remember(read: &mut Read, key: String, raw: Arc<Vec<u8>>) {
    remember_at(read, key, raw, Instant::now());
}
fn remember_at(read: &mut Read, key: String, raw: Arc<Vec<u8>>, now: Instant) {
    prune_read(read, now);
    read.retain(|(kept, _, _)| *kept != key);
    if raw.len() > READ_BYTES {
        return;
    }
    read.push_back((key, raw, now));
    while read.len() > 8 || read.iter().map(|(_, raw, _)| raw.len()).sum::<usize>() > READ_BYTES {
        read.pop_front();
    }
}
async fn read(
    app: &App,
    a: &Account,
    folder: &str,
    id: &str,
    identify: bool,
    mark_read: bool,
) -> Result<(Value, Option<u32>), String> {
    let raw = raw(a, folder, id, identify, mark_read).await?;
    let seen = if a.pop {
        Some(mark_read || pop_reads(app, a).map_err(|e| e.to_string())?.contains(id))
    } else {
        raw.seen
    };
    let letter = whole(id, &raw.bytes, seen)?;
    if a.pop && mark_read {
        mark_pop(app, a, &[id], true).map_err(|e| e.to_string())?;
    }
    remember(
        &mut READ.lock().unwrap(),
        read_key(a, folder, id),
        Arc::new(raw.bytes),
    );
    Ok((letter, raw.uid_validity))
}
async fn draft_html(a: &Account, folder: &str, id: &str) -> Result<Value, String> {
    let raw = again(a, folder, id).await?;
    let m = MessageParser::default()
        .parse(raw.as_slice())
        .ok_or("这封邮件解析不了")?;
    Ok(json!(html(&m).filter(|html| html.len() <= 4 * 1024 * 1024)))
}
/// The whole letter for what is shown beside it. The one just read is still here, so this asks
/// the mail server nothing.
async fn again(a: &Account, folder: &str, id: &str) -> Result<Arc<Vec<u8>>, String> {
    let key = read_key(a, folder, id);
    let kept = {
        let mut read = READ.lock().unwrap();
        prune_read(&mut read, Instant::now());
        read.iter()
            .find(|(k, _, _)| *k == key)
            .map(|(_, raw, _)| raw.clone())
    };
    if let Some(raw) = kept {
        return Ok(raw);
    }
    let raw = Arc::new(raw(a, folder, id, false, false).await?.bytes);
    remember(&mut READ.lock().unwrap(), key, raw.clone());
    Ok(raw)
}
/// The n-th attachment, from 0: its name and bytes.
async fn attachment(
    a: &Account,
    folder: &str,
    id: &str,
    n: &str,
) -> Result<(String, Vec<u8>), String> {
    let raw = again(a, folder, id).await?;
    let m = MessageParser::default()
        .parse(raw.as_slice())
        .ok_or("这封邮件解析不了")?;
    let part = n
        .parse::<usize>()
        .ok()
        .and_then(|n| m.attachments().nth(n))
        .ok_or("没有这个附件")?;
    Ok((
        part.attachment_name().unwrap_or("附件").to_owned(),
        part.contents().to_vec(),
    ))
}
/// A Bot gets the file in its own folder, where its engine can open it and `files` can send it
/// on; the owner gets it in Downloads, under a name nothing there has yet.
async fn save(
    app: &App,
    caller: Caller<'_>,
    a: &Account,
    folder: &str,
    id: &str,
    n: &str,
) -> Result<Value, String> {
    let (name, bytes) = attachment(a, folder, id, n).await?;
    keep_attachment(app, caller, &name, &bytes)
}

fn keep_attachment(
    app: &App,
    caller: Caller<'_>,
    name: &str,
    bytes: &[u8],
) -> Result<Value, String> {
    let Some((project, root)) = caller.project().zip(caller.workspace()) else {
        return save_download(app, name, bytes);
    };
    let name = std::path::Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.') && crate::attachments::validate_name(n).is_ok())
        .unwrap_or_else(|| "附件".into());
    let kept = crate::attachments::store(
        app,
        &project,
        "",
        &uuid::Uuid::new_v4().to_string(),
        &name,
        bytes,
    )
    .map_err(|error| error.1)?;
    Ok(json!({"path": root.join(kept)}))
}

fn download_dir(a: &App) -> std::path::PathBuf {
    if a.hooks.policy().in_team(a) {
        return a.data_dir().join("downloads");
    }
    std::env::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Downloads")
}

fn save_download(a: &App, name: &str, bytes: &[u8]) -> Result<Value, String> {
    use std::io::{ErrorKind, Write};
    let dir = download_dir(a);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = std::path::Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .unwrap_or_else(|| "附件".into());
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_owned(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    for i in 0.. {
        let path = if i == 0 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem} ({i}){ext}"))
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes) {
                    let _ = std::fs::remove_file(&path);
                    return Err(error.to_string());
                }
                return Ok(json!({"path": path}));
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    unreachable!()
}
fn folder_label(raw: &str) -> String {
    use base64::Engine;
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let end = rest.find('-').unwrap_or(rest.len());
        let chunk = rest[..end].replace(',', "/");
        rest = rest.get(end + 1..).unwrap_or("");
        if chunk.is_empty() {
            out.push('&');
            continue;
        }
        let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(chunk)
            .unwrap_or_default();
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_be_bytes(*b))
            .collect();
        out.push_str(&String::from_utf16_lossy(&units));
    }
    out + rest
}
/// The server's own special-use mark first, then the names the big providers give them.
fn role(name: &async_imap::types::Name, label: &str) -> Option<&'static str> {
    use async_imap::types::NameAttribute as At;
    if name.name().eq_ignore_ascii_case("INBOX") {
        return Some("inbox");
    }
    for at in name.attributes() {
        match at {
            At::Sent => return Some("sent"),
            At::Junk => return Some("junk"),
            At::Trash => return Some("trash"),
            At::Archive => return Some("archive"),
            At::Drafts => return Some("drafts"),
            At::All => return Some("all"),
            _ => {}
        }
    }
    named_role(label)
}
/// A role from the folder's own name, for servers that don't mark them.
fn named_role(label: &str) -> Option<&'static str> {
    let last = label.to_lowercase();
    let last = last
        .rsplit(['/', '.'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    // Hosts without special-use marks name them in the owner's language (Japanese hosting:
    // the Japanese words for Sent and Trash), so the common names in each are matched.
    Some(match last.as_str() {
        "sent"
        | "sent messages"
        | "sent mail"
        | "sent items"
        | "sent-mail"
        | "已发送"
        | "已发送邮件"
        | "发件箱"
        | "寄件備份"
        | "已傳送"
        | "送信済み"
        | "送信済みアイテム"
        | "送信済みメール"
        | "送信箱" => "sent",
        "junk" | "spam" | "junk e-mail" | "junk email" | "bulk mail" | "垃圾邮件" | "垃圾郵件"
        | "迷惑メール" | "スパム" => "junk",
        "trash"
        | "deleted"
        | "deleted messages"
        | "deleted items"
        | "bin"
        | "已删除"
        | "已删除邮件"
        | "垃圾箱"
        | "已刪除"
        | "ゴミ箱"
        | "ごみ箱"
        | "削除済み"
        | "削除済みアイテム"
        | "削除済みメール" => "trash",
        "archive" | "archives" | "归档" | "存档" | "封存" | "アーカイブ" => "archive",
        "drafts" | "draft" | "草稿" | "草稿箱" | "草稿匣" | "下書き" => "drafts",
        _ => return None,
    })
}
async fn listing(s: &mut Imap) -> Result<Vec<Value>, String> {
    use async_imap::types::NameAttribute as At;
    let names: Vec<_> = s
        .list(None, Some("*"))
        .await
        .map_err(failed)?
        .try_collect()
        .await
        .map_err(failed)?;
    let mut taken = Vec::new();
    let mut out: Vec<Value> = names
        .iter()
        .filter(|n| !n.attributes().contains(&At::NoSelect))
        .map(|n| {
            let label = folder_label(n.name());
            // One folder per role; a second "Sent" is just a folder.
            let role = role(n, &label).filter(|r| !taken.contains(r));
            taken.extend(role);
            json!({"name": n.name(), "label": label, "role": role})
        })
        .collect();
    // Gmail archives by taking a message out of the inbox, into All Mail.
    if !taken.contains(&"archive") {
        if let Some(all) = out.iter_mut().find(|f| f["role"] == "all") {
            all["role"] = json!("archive");
        }
    }
    Ok(out)
}
/// Where a mailbox without a Sent folder starts one: beside its other folders, under the same
/// parent (Dovecot hosts such as Xserver keep them all under "INBOX.").
fn new_sent(list: &[Value]) -> String {
    list.iter()
        .filter(|f| {
            matches!(
                f["role"].as_str(),
                Some("drafts" | "trash" | "junk" | "archive")
            )
        })
        .filter_map(|f| f["name"].as_str())
        .find_map(|name| {
            name.rfind(['.', '/'])
                .map(|at| format!("{}Sent", &name[..=at]))
        })
        .unwrap_or_else(|| "Sent".into())
}
fn find<'a>(list: &'a [Value], role: &str) -> Option<&'a str> {
    list.iter()
        .find(|f| f["role"] == role)
        .and_then(|f| f["name"].as_str())
}
async fn folders(a: &Account) -> Result<Value, String> {
    if a.pop {
        return Ok(json!([{"name": "INBOX", "label": "INBOX", "role": "inbox"}]));
    }
    let mut s = imap(a).await?;
    let list = listing(&mut s).await?;
    park(a, s, None);
    Ok(json!(list))
}
fn mailboxes(list: &Value) -> Result<Vec<lettre::message::Mailbox>, String> {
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
fn smtp(a: &Account) -> Result<AsyncSmtpTransport<Tokio1Executor>, String> {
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
#[derive(Clone, Copy)]
enum Caller<'a> {
    Owner(&'a App),
    Bot(&'a App, &'a str),
}

impl<'a> Caller<'a> {
    fn app(self) -> &'a App {
        match self {
            Self::Owner(a) | Self::Bot(a, _) => a,
        }
    }

    fn project(self) -> Option<String> {
        let Self::Bot(a, bot) = self else {
            return None;
        };
        let c = a.db.lock().unwrap();
        bot_workbench::bot(a, &c, bot)
            .ok()
            .and_then(|bot| bot["project"].as_str().map(str::to_owned))
    }

    fn workspace(self) -> Option<std::path::PathBuf> {
        crate::attachments::inside(self.app(), &self.project()?, "").ok()
    }

    fn readable(self, path: &std::path::Path) -> bool {
        match self {
            Self::Owner(a) => a.hooks.execution().workload_readable(a, path),
            Self::Bot(a, _) => self
                .workspace()
                .is_some_and(|root| a.hooks.execution().workload_readable_for_bot(a, path, root)),
        }
    }

    fn open_attachment(self, path: &std::path::Path) -> Option<std::fs::File> {
        if self.app().hooks.policy().member(self.app()).is_some() {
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
                let (access, project, traded) = {
                    let c = a.db.lock().unwrap();
                    let (access, _) = bot_config::run_settings(&c, bot).ok()?;
                    let project = bot_workbench::bot(a, &c, bot)
                        .ok()?
                        .get("project")?
                        .as_str()?
                        .to_owned();
                    let traded = market::traded(&c, bot).is_some();
                    (access, project, traded)
                };
                let project_path = std::path::Path::new(&project);
                let data_dir = a.data_dir();
                let protected =
                    crate::runner::protected_paths(&data_dir, &a.workspace_root, project_path)
                        .ok()?;
                if protected.iter().any(|wall| canonical.starts_with(wall)) {
                    return None;
                }
                if traded || access != crate::runner::Access::Full {
                    let root = std::fs::canonicalize(project_path).ok()?;
                    let allowed_in_space = !traded
                        && std::fs::canonicalize(a.space.root.join("mine"))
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
async fn letter(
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
            None => message.body(text),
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
async fn files(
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
            all.push((
                plain(part.attachment_name().unwrap_or("附件")),
                part.contents().to_vec(),
            ));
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
async fn forwarded(a: &Account, folder: &str, id: &str) -> Result<(String, String), String> {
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
async fn send(
    a: &Account,
    folder: &str,
    body: &Value,
    caller: Caller<'_>,
) -> Result<Value, String> {
    let message = letter(a, folder, body, true, caller).await?;
    smtp(a)?
        .send(message.clone())
        .await
        .map_err(|e| format!("发送失败：{e}"))?;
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
async fn file_sent(a: &Account, message: &lettre::Message) -> Option<()> {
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
async fn draft(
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
async fn forget_draft(a: &Account, id: &str) -> Result<(), String> {
    let id = uid(id)?.to_string();
    let mut s = imap(a).await?;
    let list = listing(&mut s).await?;
    park(a, s, None);
    let drafts = find(&list, "drafts").ok_or("这个邮箱没有草稿箱")?;
    remove(a, drafts, &id).await.map(drop)
}
async fn change(
    app: &App,
    a: &Account,
    folder: &str,
    id: &str,
    body: &Value,
) -> Result<Value, String> {
    if a.pop {
        let seen = body["seen"]
            .as_bool()
            .filter(|_| body.as_object().is_some_and(|fields| fields.len() == 1));
        let Some(seen) = seen else {
            return Err("POP3 邮箱不能标记或移动邮件".into());
        };
        let ids: Vec<_> = id.split(',').collect();
        let mut pop = Pop::open(a).await?;
        let available = pop.ids().await?;
        pop.quit().await?;
        if !ids
            .iter()
            .all(|id| available.iter().any(|(_, uid)| uid == id))
        {
            return Err("没有这封邮件".into());
        }
        mark_pop(app, a, &ids, seen).map_err(|e| e.to_string())?;
        return Ok(json!({"changed": true}));
    }
    let mut s = imap(a).await?;
    s.select(folder).await.map_err(failed)?;
    let id = uids(id)?;
    for (key, flag) in [("seen", "\\Seen"), ("flagged", "\\Flagged")] {
        if let Some(on) = body[key].as_bool() {
            let sign = if on { '+' } else { '-' };
            let _: Vec<_> = s
                .uid_store(&id, format!("{sign}FLAGS ({flag})"))
                .await
                .map_err(failed)?
                .try_collect()
                .await
                .map_err(failed)?;
        }
    }
    if let Some(to) = body["move_to"].as_str() {
        mv(&mut s, &id, to).await?;
    }
    park(a, s, Some(folder));
    Ok(json!({"changed": true}))
}
/// Marks (`+`) or unmarks (`-`) these letters \Deleted; none is nothing to do.
async fn deleted(s: &mut Imap, which: &str, sign: &str) -> Result<(), String> {
    if which.is_empty() {
        return Ok(());
    }
    let _: Vec<_> = s
        .uid_store(which, format!("{sign}FLAGS (\\Deleted)"))
        .await
        .map_err(failed)?
        .try_collect()
        .await
        .map_err(failed)?;
    Ok(())
}
async fn remove(a: &Account, folder: &str, id: &str) -> Result<Value, String> {
    if a.pop {
        let mut pop = Pop::open(a).await?;
        let numbers = pop.ids().await?;
        for one in id.split(',') {
            let n = numbers
                .iter()
                .find(|(_, uid)| uid == one)
                .map(|(n, _)| n)
                .ok_or("没有这封邮件")?;
            pop.say(&format!("DELE {n}")).await?;
        }
        // POP deletes only on a clean QUIT.
        pop.quit().await?;
        return Ok(json!({"deleted": true}));
    }
    let mut s = imap(a).await?;
    let list = listing(&mut s).await?;
    s.select(folder).await.map_err(failed)?;
    let id = uids(id)?;
    if let Some(trash) = find(&list, "trash").filter(|t| *t != folder) {
        mv(&mut s, &id, trash).await?;
        park(a, s, Some(folder));
        return Ok(json!({"deleted": true, "to": trash}));
    }
    expunge(&mut s, &id).await?;
    park(a, s, Some(folder));
    Ok(json!({"deleted": true}))
}
/// Moves the validated UID set from the selected folder.
async fn mv(s: &mut Imap, id: &str, to: &str) -> Result<(), String> {
    use async_imap::types::Capability;

    let caps = s.capabilities().await.map_err(failed)?;
    let has_extension = |extension: &str| {
        caps.iter().any(
            |cap| matches!(cap, Capability::Atom(name) if name.eq_ignore_ascii_case(extension)),
        )
    };
    if has_extension("MOVE") || has_extension("IMAP4rev2") {
        // A failed MOVE may have already moved some of the UIDs.
        return s.uid_mv(id, to).await.map_err(failed);
    }
    if !caps.has(&Capability::Imap4rev1) || !has_extension("UIDPLUS") {
        return Err("邮件服务器不支持安全移动邮件".into());
    }
    s.uid_copy(id, to).await.map_err(failed)?;
    // async-imap's STORE and EXPUNGE streams omit the tagged completion status.
    s.run_command_and_check_ok(format!("UID STORE {id} +FLAGS.SILENT (\\Deleted)"))
        .await
        .map_err(failed)?;
    s.run_command_and_check_ok(format!("UID EXPUNGE {id}"))
        .await
        .map_err(failed)
}
/// Deletes these letters of the selected folder for good.
async fn expunge(s: &mut Imap, id: &str) -> Result<(), String> {
    // EXPUNGE takes every letter in the folder marked \Deleted, not only these: whatever else
    // was marked is unmarked for it and marked again after.
    // Known limit: UID EXPUNGE (UIDPLUS) would skip the dance where the server has it.
    let ours: Vec<&str> = id.split(',').collect();
    let others = s
        .uid_search("DELETED")
        .await
        .map_err(failed)?
        .into_iter()
        .map(|n| n.to_string())
        .filter(|n| !ours.contains(&n.as_str()))
        .collect::<Vec<_>>()
        .join(",");
    deleted(s, &others, "-").await?;
    deleted(s, id, "+").await?;
    let _: Vec<_> = s
        .expunge()
        .await
        .map_err(failed)?
        .try_collect()
        .await
        .map_err(failed)?;
    deleted(s, &others, "+").await
}

/// Signed-in mailboxes, by the island that holds each.
pub fn accounts(store: &Store) -> Vec<Value> {
    store
        .ids("mail:")
        .into_iter()
        .filter_map(|k| {
            let id = k.strip_prefix("mail:")?;
            let a = saved(store, id).ok()?;
            Some(
                json!({"id": id, "address": a.address, "protocol": if a.pop {"pop"} else {"imap"}}),
            )
        })
        .collect()
}
/// Who is signed in on an island and how its owner set it up. Null address: nobody yet.
fn status(store: &Store, island: &str) -> Value {
    let Some(e) = store
        .get(&key(island))
        .filter(|e| e.fields.contains_key("password"))
    else {
        return json!({"address": null, "google": google_connected(store), "rich_text": true, "attachments": true});
    };
    let get = |k: &str| e.fields.get(k).cloned().unwrap_or_default();
    json!({
        "address": get("address"),
        "protocol": if get("protocol") == "pop" { "pop" } else { "imap" },
        "name": get("name"),
        "signature": get("signature"),
        "rich_text": true,
        // Takes `attachments` on send and drafts; an older server would drop them unsaid.
        "attachments": true,
        "folders": e.fields.get("folders").map(|f| f.split(',').filter(|r| !r.is_empty()).collect::<Vec<_>>()),
        // Folders the owner keeps as tabs of their own, by the server's name for each.
        "pins": serde_json::from_str::<Vec<String>>(&get("pins")).unwrap_or_default(),
        "unread_only": get("unread_only") == "1",
        "bot": e.fields.get("bot"),
        "google": google_connected(store),
        "microsoft": get("microsoft") == "1",
    })
}
/// Gmail has been connected in Settings, so a mail island can sign in with it instead of a password.
fn google_connected(store: &Store) -> bool {
    store.with_entry("google", |e| {
        e.is_some_and(|e| e.fields.contains_key("refresh_token"))
    })
}
/// Which bots may use this mailbox. Until the owner says, the Main Bot and the mailbox's own
/// mail assistant: a bot made for something else has no business in the owner's mail.
fn grantees(c: &Connection, store: &Store, island: &str) -> Vec<String> {
    let Some(fields) = store.get(&key(island)).map(|e| e.fields) else {
        return Vec::new();
    };
    if let Some(bots) = explicit_grantees(&fields) {
        return bots.map(str::to_owned).collect();
    }
    bot_config::main_bot(c)
        .ok()
        .flatten()
        .into_iter()
        .chain(fields.get("bot").cloned())
        .collect()
}
fn explicit_grantees(fields: &BTreeMap<String, String>) -> Option<impl Iterator<Item = &str>> {
    fields
        .get("bots")
        .map(|list| list.split(',').filter(|bot| !bot.is_empty()))
}
/// Read, unread, starred or not: tidying the owner does all day, so it needs no approval.
/// Nor does a new draft, which goes nowhere. Moving, deleting, replacing a draft and sending
/// still wait for it.
pub fn marks_only(r: &Request) -> bool {
    let body = r.body.as_ref().and_then(Value::as_object);
    r.connector == CONNECTOR
        && match r.method.as_str() {
            "PATCH" => body
                .is_some_and(|b| !b.is_empty() && b.keys().all(|k| k == "seen" || k == "flagged")),
            "POST" => {
                r.path.trim_matches('/').split('/').nth(1) == Some("drafts")
                    && body.is_none_or(|b| {
                        ["draft", "files"]
                            .iter()
                            .all(|k| b.get(*k).is_none_or(Value::is_null))
                    })
            }
            _ => false,
        }
}
fn mail_html(body: &Value) -> Option<&Value> {
    body.get("html").filter(|html| !html.is_null())
}
/// The mailbox list and withheld count shared by discovery and the accounts route.
pub fn accounts_for_bot(
    _a: &crate::App,
    c: &Connection,
    store: &Store,
    bot: &str,
) -> (Vec<Value>, usize) {
    let mut visible = accounts(store);
    let total = visible.len();
    visible.retain(|mailbox| {
        mailbox["id"]
            .as_str()
            .is_some_and(|id| grantees(c, store, id).iter().any(|grantee| grantee == bot))
    });
    let withheld = total - visible.len();
    (visible, withheld)
}

/// What a bot gets before its request reaches a mailbox: its own list of mailboxes, or a no.
pub fn mailbox_permitted(
    _a: &crate::App,
    c: &Connection,
    store: &Store,
    bot: &str,
    path: &str,
) -> Result<(), String> {
    let island = path.trim_matches('/').split('/').next().unwrap_or_default();
    if island == "accounts" || grantees(c, store, island).iter().any(|b| b == bot) {
        Ok(())
    } else {
        Err(
            "主人没让这个 Bot 用这个邮箱。要用的话，请主人到这个 Bot 的设置、权限和连接里打开"
                .into(),
        )
    }
}

pub fn gate(
    a: &crate::App,
    c: &Connection,
    store: &Store,
    bot: &str,
    r: &Request,
) -> Result<Option<Value>, String> {
    // The approval card shows the words; a page the owner never saw must not ride along.
    if r.body.as_ref().and_then(mail_html).is_some() {
        return Err("Bot 写的邮件只能是纯文本，不能带 html".into());
    }
    // Files by their path, which the approval card shows; not bytes the owner cannot see.
    if r.body
        .as_ref()
        .and_then(|body| body.get("attachments"))
        .is_some_and(|files| !files.is_null())
    {
        return Err("Bot 要带附件，在 files 里写文件在这台电脑上的完整路径".into());
    }
    if r.path
        .trim_matches('/')
        .split('/')
        .next()
        .unwrap_or_default()
        == "accounts"
    {
        let (mine, kept) = accounts_for_bot(a, c, store, bot);
        let mut reply = json!({"status": 200, "data": mine, "truncated": false});
        // A list with the owner's mailboxes left out reads as nobody being signed in: say
        // that they are there, not whose they are.
        if kept > 0 {
            reply["note"] = format!(
                "主人还登录着 {kept} 个邮箱，但没让这个 Bot 用，所以不在这份名单里。要用的话，请主人到这个 Bot 的设置、权限和连接里打开"
            )
            .into();
        }
        return Ok(Some(reply));
    }
    mailbox_permitted(a, c, store, bot, &r.path).map(|()| None)
}
#[derive(Deserialize)]
pub struct Grant {
    on: bool,
}
/// Every signed-in mailbox and whether this bot may use it.
async fn grants_route(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    let c = a.db.lock().unwrap();
    let store = &a.connectors.store;
    Ok(Json(json!(accounts(store)
        .into_iter()
        .map(|m| {
            let island = m["id"].as_str().unwrap_or_default();
            json!({"island": island, "address": m["address"], "on": grantees(&c, store, island).contains(&bot)})
        })
        .collect::<Vec<_>>())))
}
async fn grant_route(
    State(a): State<App>,
    Path((bot, island)): Path<(String, String)>,
    headers: HeaderMap,
    Json(g): Json<Grant>,
) -> ApiResult {
    if a.hooks.policy().shared(&a) && !a.hooks.policy().central_bot_allowed(&headers, &bot) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    {
        let c = a.db.lock().unwrap();
        mail_exists(&c, &island)?;
        bot_workbench::bot(&a, &c, &bot)?;
        let store = &a.connectors.store;
        saved(store, &island).map_err(bad)?;
        let mut list = grantees(&c, store, &island);
        list.retain(|b| b != &bot);
        if g.on {
            list.push(bot.clone());
        }
        store
            .update(&key(&island), |e| {
                e.fields.insert("bots".into(), list.join(","));
            })
            .map_err(bad)?;
        if !g.on {
            approvals::revoke_connector_writes(&a, &c)?;
        }
    }
    if !g.on {
        a.sync.bump_chat(&bot);
    }
    grants_route(State(a), Path(bot), headers).await
}
/// Tests ask as the owner; every request in the product names its Bot ([`request_for_bot`]).
#[cfg(test)]
pub async fn request(a: &crate::App, hub: &Hub, r: &Request) -> Result<Value, String> {
    dispatch(a, hub, r, Caller::Owner(a)).await
}
pub async fn request_for_bot(a: &App, bot: &str, r: &Request) -> Result<Value, String> {
    dispatch(a, &a.connectors, r, Caller::Bot(a, bot)).await
}
async fn dispatch(
    a: &crate::App,
    hub: &Hub,
    r: &Request,
    caller: Caller<'_>,
) -> Result<Value, String> {
    let store = &hub.store;
    let parts: Vec<&str> = r.path.trim_matches('/').split('/').collect();
    let folder = r
        .query
        .get("folder")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty())
        .unwrap_or("INBOX");
    let body = r.body.as_ref().unwrap_or(&Value::Null);
    let data = match (r.method.as_str(), parts.as_slice()) {
        ("GET", ["accounts"]) => json!(accounts(store)),
        ("GET", [id, "status"]) => status(store, id),
        ("GET", [id, "folders"]) => folders(&account(a, hub, id).await?).await?,
        ("GET", [id, "messages"]) if r.query.get("ids").is_some_and(|v| v.is_string()) => {
            let ids = r.query["ids"].as_str().unwrap_or_default();
            picked(&account(a, hub, id).await?, folder, ids).await?
        }
        ("GET", [id, "messages"]) => {
            let q = r
                .query
                .get("q")
                .and_then(Value::as_str)
                .filter(|q| !q.trim().is_empty());
            let on = |key: &str| {
                r.query
                    .get(key)
                    .is_some_and(|v| v == "1" || v == 1 || v == true)
            };
            let seen = if on("unseen") {
                Some(false)
            } else {
                on("seen").then_some(true)
            };
            let skip = r
                .query
                .get("skip")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                .unwrap_or(0) as usize;
            list(a, &account(a, hub, id).await?, folder, q, seen, skip).await?
        }
        ("GET", [id, "messages", m]) => {
            let account = account(a, hub, id).await?;
            let owner_opens = matches!(caller, Caller::Owner(_));
            let identify = folder == "INBOX"
                && !account.pop
                && owner_opens
                && a.hooks.policy().member(a).is_some()
                && !a.hooks.policy().shared(a);
            let (mut letter, validity) =
                read(a, &account, folder, m, identify, owner_opens).await?;
            if owner_opens {
                changed(&account);
            }
            if let Some(validity) = validity {
                let fingerprint = watch_fingerprint(&account);
                if current_inbox_account(a, id, &fingerprint).is_some() {
                    letter["identity"] = json!(format!("{validity}.{fingerprint}"));
                }
            }
            // A draft read to be written on brings its own formatting along.
            if r.query.get("draft").and_then(Value::as_str) == Some("1") {
                letter["draft_html"] = draft_html(&account, folder, m).await?;
            }
            letter
        }
        ("POST", [id, "messages", m, "attachments", n, "save"]) => {
            save(a, caller, &account(a, hub, id).await?, folder, m, n).await?
        }
        ("POST", [id, action @ ("send" | "drafts")]) => {
            let acct = account(a, hub, id).await?;
            let result = if *action == "send" {
                send(&acct, folder, body, caller).await?
            } else {
                draft(&acct, folder, body, caller).await?
            };
            changed(&acct);
            result
        }
        ("PATCH", [id, "messages", m]) => {
            let acct = account(a, hub, id).await?;
            let result = change(a, &acct, folder, m, body).await?;
            changed(&acct);
            result
        }
        ("DELETE", [id, "messages", m]) => {
            let acct = account(a, hub, id).await?;
            let result = remove(&acct, folder, m).await?;
            if acct.pop {
                // The upstream deletion already succeeded, so a local cleanup failure must not invite a repeat.
                let _ = mark_pop(a, &acct, &m.split(',').collect::<Vec<_>>(), false);
            }
            changed(&acct);
            result
        }
        _ => return Err(format!("邮箱不支持这个请求。{HINT}")),
    };
    let mut response = json!({"status": 200, "truncated": false});
    response["data"] = data;
    Ok(response)
}

/// How often each mailbox has been changed through this backend, by the owner on any device
/// or by a Bot. The widget list carries it, so a mailbox open on another device reads its list
/// again when the number moves. It starts at the clock, so a restart reads as a change too.
static CHANGES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, u64>>> =
    std::sync::LazyLock::new(Default::default);

fn changed(account: &Account) {
    *CHANGES
        .lock()
        .unwrap()
        .entry(watch_fingerprint(account))
        .or_insert_with(crate::connectors::now) += 1;
}

pub fn changes(store: &Store, island: &str) -> u64 {
    let Ok(account) = saved(store, island) else {
        return 0;
    };
    CHANGES
        .lock()
        .unwrap()
        .get(&watch_fingerprint(&account))
        .copied()
        .unwrap_or(0)
}

/// Signs in only after both servers have taken the password.
async fn sign_in(
    a: &crate::App,
    hub: &Hub,
    island: &str,
    fields: BTreeMap<String, String>,
) -> Result<String, String> {
    let address = check(a, hub, &fields).await?;
    keep(&hub.store, island, fields, &address)?;
    Ok(address)
}
/// Asks both servers whether they take this sign-in. Nothing is kept yet.
async fn check(a: &App, hub: &Hub, fields: &BTreeMap<String, String>) -> Result<String, String> {
    let mut acct = from_fields(fields)?;
    acct.allow_loopback_plain = allow_loopback_plain(a);
    if acct.google {
        acct.password = hub.google_mail(a).await?;
    } else if acct.microsoft {
        // Minutes old, straight from Microsoft: nothing is kept yet to refresh it from.
        acct.password = fields.get("access_token").cloned().unwrap_or_default();
    } else if acct.password.is_empty() {
        return Err("缺少 password".into());
    }
    // Both servers at once; what the incoming one said is told first.
    let incoming = async {
        if acct.pop {
            Pop::open(&acct).await?.quit().await
        } else {
            let _ = login(&acct).await?.logout().await;
            Ok(())
        }
    };
    let outgoing = smtp(&acct)?;
    let (incoming, outgoing) = tokio::join!(incoming, outgoing.test_connection());
    incoming?;
    match outgoing {
        Ok(true) => {}
        Ok(false) => return Err(UNREACHABLE.into()),
        Err(e) if e.to_string().contains("authentication") || e.is_permanent() => {
            // Microsoft says which switch is off (sending over SMTP often is), so its words go on.
            return Err(if acct.microsoft {
                format!("Outlook 的发信服务器拒绝了这次登录：{e}")
            } else {
                OUTGOING.into()
            });
        }
        Err(_) => return Err(UNREACHABLE.into()),
    }
    Ok(acct.address)
}
/// The sign-in replaces the last one; what the owner set in Settings stays.
fn keep(
    store: &Store,
    island: &str,
    fields: BTreeMap<String, String>,
    address: &str,
) -> Result<(), String> {
    store.update(&key(island), |e| {
        let kept: Vec<_> = std::mem::take(&mut e.fields)
            .into_iter()
            .filter(|(k, _)| SETTINGS.contains(&k.as_str()))
            .collect();
        e.fields = fields;
        e.fields.extend(kept);
        e.account = Some(address.to_owned());
    })
}

fn mail_exists(c: &Connection, island: &str) -> Result<(), ApiError> {
    let kind: Option<String> = c
        .query_row("SELECT kind FROM islands WHERE id=?1", [island], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    (kind.as_deref() == Some("mail"))
        .then_some(())
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这个邮箱挂件".into()))
}
async fn connect_mailbox(a: &App, island: &str, fields: BTreeMap<String, String>) -> ApiResult {
    let address = sign_in(a, &a.connectors, island, fields)
        .await
        .map_err(bad)?;
    let c = a.db.lock().unwrap();
    c.execute(
        "UPDATE islands SET name=?2 WHERE id=?1",
        params![island, address.chars().take(24).collect::<String>()],
    )?;
    Ok(Json(islands::list(a, &c, None)?))
}
pub async fn login_route(
    State(a): State<App>,
    Path(island): Path<String>,
    Json(fields): Json<BTreeMap<String, String>>,
) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let keys = [
        "protocol", "address", "user", "password", "in_host", "in_port", "out_host", "out_port",
    ];
    if fields.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(bad("未知的字段"));
    }
    connect_mailbox(&a, &island, fields).await
}
/// The owner's own hand on the mailbox: same requests as a bot's, without waiting for approval.
pub async fn owner_route(
    State(a): State<App>,
    method: axum::http::Method,
    Path((island, rest)): Path<(String, String)>,
    Query(query): Query<BTreeMap<String, Value>>,
    body: Option<Json<Value>>,
) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let r = Request {
        connector: CONNECTOR.into(),
        method: method.to_string(),
        path: format!("/{island}/{rest}"),
        query,
        body: body.map(|Json(b)| b),
    };
    let mut reply = dispatch(&a, &a.connectors, &r, Caller::Owner(&a))
        .await
        .map_err(bad)?;
    let data = reply["data"].take();
    Ok(Json(if rest == "status" {
        living(
            &a,
            &a.db.lock().unwrap(),
            &a.connectors.store,
            &island,
            data,
        )
    } else {
        data
    }))
}
/// The owner deleted the mail assistant: the mailbox has none, so its icon offers a new one.
fn living(a: &crate::App, c: &Connection, store: &Store, island: &str, mut status: Value) -> Value {
    if status["bot"]
        .as_str()
        .is_some_and(|b| bot_workbench::bot(a, c, b).is_err())
    {
        status["bot"] = Value::Null;
    }
    // Who may use it, for the owner's row of switches.
    if status["address"].is_string() {
        status["bots"] = json!(grantees(c, store, island));
    }
    status
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/mail/{island}/google", post(google_route))
        .route("/api/mail/{island}/microsoft", post(microsoft::start_route))
        .route(
            "/api/mail/{island}/microsoft/wait/{state}",
            post(microsoft::wait_route),
        )
        .route("/api/mail/{island}/page/{id}", get(page_route))
        .route("/api/bots/{bot}/mailboxes", get(grants_route))
        .route("/api/bots/{bot}/mailboxes/{island}", post(grant_route))
}
/// Its own header sandboxes it too, so nothing in a letter runs even when opened by itself.
async fn page_route(
    State(a): State<App>,
    Path((island, id)): Path<(String, String)>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, ApiError> {
    use axum::http::header;
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let folder = query.get("folder").map_or("INBOX", String::as_str);
    let account = account(&a, &a.connectors, &island).await.map_err(bad)?;
    let page = page(&again(&account, folder, &id).await.map_err(bad)?)
        .ok_or_else(|| bad("这封邮件只有文字"))?;
    // Pictures from the letter or over HTTPS, nothing else. The apps check script-src,
    // object-src and frame-src by name, so those stay spelled out.
    let policy = "sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox; default-src 'none'; img-src https: data:; style-src 'unsafe-inline'; font-src data:; script-src 'none'; object-src 'none'; frame-src 'none'";
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, policy),
            // Said here, not left to a router: the page also leaves through the primary's
            // tunnel, and another desktop takes only HTML that says both.
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        page,
    )
        .into_response())
}
/// Signs in with the Gmail account connected in Settings: no app password.
async fn google_route(State(a): State<App>, Path(island): Path<String>) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let profile = a
        .connectors
        .request(
            &a,
            &Request {
                connector: "gmail".into(),
                method: "GET".into(),
                path: "/users/me/profile".into(),
                query: BTreeMap::new(),
                body: None,
            },
        )
        .await
        .map_err(bad)?;
    let address = profile["data"]["emailAddress"]
        .as_str()
        .ok_or_else(|| bad("Gmail 没有给出邮箱地址，到设置的连接器里重新连接 Gmail"))?;
    let fields = [
        ("protocol", "imap"),
        ("address", address),
        ("google", "1"),
        ("password", ""),
        ("in_host", "imap.gmail.com"),
        ("in_port", "993"),
        ("out_host", "smtp.gmail.com"),
        ("out_port", "465"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .into();
    connect_mailbox(&a, &island, fields).await
}
pub async fn logout_route(State(a): State<App>, Path(island): Path<String>) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    a.connectors.store.remove(&[&key(&island)]).map_err(bad)?;
    READ.lock().unwrap().clear();
    IDLE.lock().unwrap().clear();
    let c = a.db.lock().unwrap();
    c.execute("UPDATE islands SET name='邮箱' WHERE id=?1", [&island])?;
    Ok(Json(islands::list(&a, &c, None)?))
}
#[derive(Deserialize)]
pub struct Setup {
    name: Option<String>,
    signature: Option<String>,
    folders: Option<Vec<String>>,
    pins: Option<Vec<String>>,
    unread_only: Option<bool>,
}
pub async fn settings_route(
    State(a): State<App>,
    Path(island): Path<String>,
    Json(s): Json<Setup>,
) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let store = &a.connectors.store;
    saved(store, &island).map_err(bad)?;
    let roles = ["inbox", "sent", "drafts", "junk", "archive", "trash"];
    if s.name.as_ref().is_some_and(|n| n.len() > 100)
        || s.signature.as_ref().is_some_and(|n| n.len() > 4000)
        || s.folders
            .as_ref()
            .is_some_and(|f| f.iter().any(|r| !roles.contains(&r.as_str())))
        || s.pins
            .as_ref()
            .is_some_and(|p| p.len() > 20 || p.iter().any(|n| n.is_empty() || n.len() > 255))
    {
        return Err(bad("邮箱设置无效"));
    }
    store
        .update(&key(&island), |e| {
            let mut put = |k: &str, v: Option<String>| {
                if let Some(v) = v {
                    e.fields.insert(k.into(), v);
                }
            };
            put("name", s.name.map(|n| n.trim().to_owned()));
            put("signature", s.signature);
            put("folders", s.folders.map(|f| f.join(",")));
            put("pins", s.pins.map(|p| json!(p).to_string()));
            put(
                "unread_only",
                s.unread_only.map(|u| if u { "1" } else { "" }.into()),
            );
        })
        .map_err(bad)?;
    Ok(Json(living(
        &a,
        &a.db.lock().unwrap(),
        store,
        &island,
        status(store, &island),
    )))
}
/// Raw bytes for the owner's client: to save, or to hand to a chat.
pub async fn attachment_route(
    State(a): State<App>,
    Path((island, id, n)): Path<(String, String, String)>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Response, ApiError> {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let folder = query.get("folder").map_or("INBOX", String::as_str);
    let account = account(&a, &a.connectors, &island).await.map_err(bad)?;
    let (_, bytes) = attachment(&account, folder, &id, &n).await.map_err(bad)?;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
        bytes,
    )
        .into_response())
}
/// New letters in an inbox go to that mailbox's own assistant, a few at a time: it says what is
/// worth saying, or nothing. Revoking its mailbox, or deleting it, stops this.
/// Known limit: polled every two minutes; IMAP IDLE if that turns out too slow.
pub fn spawn_watch(a: App) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(120)).await;
            if a.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            prune_idle();
            if !a.hooks.policy().accepting_work(&a)
                || !a.hooks.policy().connector_allowed(&a, CONNECTOR)
            {
                continue;
            }
            for m in accounts(&a.connectors.store) {
                if let Some(island) = m["id"].as_str() {
                    // A mailbox that cannot be reached now, or stops answering, is asked again
                    // next time; it holds up none of the others.
                    let _ = tokio::time::timeout(2 * WAIT, watch(&a, island)).await;
                }
            }
        }
    });
}
const WATCH_SIGN_IN: [&str; 8] = [
    "address",
    "user",
    "password",
    "protocol",
    "in_host",
    "in_port",
    "google",
    "microsoft",
];

struct WatchBinding {
    sign_in: BTreeMap<String, String>,
    bot: String,
    watched: Option<String>,
}
impl WatchBinding {
    fn from_fields(fields: &BTreeMap<String, String>) -> Option<Self> {
        fields.get("password")?;
        Some(Self {
            sign_in: WATCH_SIGN_IN
                .into_iter()
                .filter_map(|key| Some((key.to_owned(), fields.get(key)?.clone())))
                .collect(),
            bot: fields.get("bot")?.clone(),
            watched: fields.get("watched").cloned(),
        })
    }

    fn is_current(
        &self,
        a: &crate::App,
        c: &Connection,
        island: &str,
        fields: &BTreeMap<String, String>,
    ) -> bool {
        fields.get("bot") == Some(&self.bot)
            && fields.get("watched") == self.watched.as_ref()
            && WATCH_SIGN_IN
                .iter()
                .all(|key| fields.get(*key) == self.sign_in.get(*key))
            && explicit_grantees(fields)
                .is_none_or(|mut bots| bots.any(|bot| bot == self.bot.as_str()))
            && mail_exists(c, island).is_ok()
            && bot_workbench::bot(a, c, &self.bot).is_ok()
    }
}

#[derive(Serialize, Deserialize)]
struct ClientMailBatch {
    mailbox: String,
    fingerprint: String,
    validity: u32,
    letters: Vec<ClientMail>,
}

#[derive(Serialize, Deserialize)]
struct ClientMail {
    id: String,
    subject: String,
    sender: String,
    email: String,
}

pub struct ClientMailSource {
    pub mailbox: String,
    pub fingerprint: String,
    pub validity: u32,
    pub id: String,
    pub subject: String,
    pub sender: String,
    pub email: String,
}

/// Only the task queued for this inbox batch may act on one of its fetched messages.
pub fn client_mail(a: &App, bot: &str, task: &str, id: &str) -> Result<ClientMailSource, String> {
    let denied = || "只能用当前收件任务获准处理的新邮件维护客户".to_owned();
    if !a.hooks.policy().accepting_work(a) || !a.hooks.policy().connector_allowed(a, CONNECTOR) {
        return Err(denied());
    }
    let c = a.db();
    let payload: Option<String> = c
        .query_row(
            "SELECT json_extract(m.payload,'$.client_mail') FROM bot_messages m
             JOIN tasks t ON t.id=m.task_id
             WHERE m.task_id=?1 AND m.bot_id=?2 AND m.origin='quiet' AND t.status='running'",
            params![task, bot],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| denied())?
        .flatten();
    let batch: ClientMailBatch =
        serde_json::from_str(&payload.ok_or_else(denied)?).map_err(|_| denied())?;
    let current = a
        .connectors
        .store
        .with_entry(&key(&batch.mailbox), |entry| {
            let Some(fields) = entry.map(|entry| &entry.fields) else {
                return false;
            };
            fields.get("bot").is_some_and(|current| current == bot)
                && fields.contains_key("password")
                && explicit_grantees(fields)
                    .is_none_or(|mut bots| bots.any(|granted| granted == bot))
                && fields
                    .get("watched")
                    .and_then(|cursor| cursor.split_once(':'))
                    .and_then(|(validity, _)| validity.parse().ok())
                    == Some(batch.validity)
                && from_fields(fields).is_ok_and(|account| {
                    !account.pop && watch_fingerprint(&account) == batch.fingerprint
                })
        });
    if !current || mail_exists(&c, &batch.mailbox).is_err() {
        return Err(denied());
    }
    let letter = batch
        .letters
        .into_iter()
        .find(|letter| letter.id == id)
        .ok_or_else(denied)?;
    Ok(ClientMailSource {
        mailbox: batch.mailbox,
        fingerprint: batch.fingerprint,
        validity: batch.validity,
        id: letter.id,
        subject: letter.subject,
        sender: letter.sender,
        email: letter.email,
    })
}

fn current_inbox_account(a: &App, island: &str, fingerprint: &str) -> Option<Account> {
    let mut account = saved(&a.connectors.store, island).ok()?;
    account.allow_loopback_plain = allow_loopback_plain(a);
    (!account.pop
        && watch_fingerprint(&account) == fingerprint
        && a.hooks.policy().accepting_work(a)
        && mail_exists(&a.db(), island).is_ok())
    .then_some(account)
}

/// Verify the identity carried by a previously opened message before reading company records.
pub async fn current_inbox(a: &App, island: &str, validity: u32, fingerprint: &str) -> bool {
    let Some(account) = current_inbox_account(a, island, fingerprint) else {
        return false;
    };
    let Ok(account) = authenticate(a, &a.connectors, island, account).await else {
        return false;
    };
    let Ok(mut session) = imap(&account).await else {
        return false;
    };
    let Ok(inbox) = session.select("INBOX").await else {
        return false;
    };
    park(&account, session, Some("INBOX"));
    inbox.uid_validity == Some(validity) && current_inbox_account(a, island, fingerprint).is_some()
}

fn watch_fingerprint(account: &Account) -> String {
    let mailbox = json!([
        account.address,
        account.user,
        account.incoming,
        account.google,
        account.microsoft
    ]);
    format!("{:x}", Sha256::digest(mailbox.to_string()))
}

fn watch_is_current(a: &App, island: &str, binding: &WatchBinding) -> bool {
    let c = a.db();
    a.hooks.policy().accepting_work(a)
        && a.hooks.policy().connector_allowed(a, CONNECTOR)
        && a.connectors.store.with_entry(&key(island), |entry| {
            entry.is_some_and(|entry| binding.is_current(a, &c, island, &entry.fields))
        })
}

fn last_reminded_uid(
    c: &Connection,
    bot: &str,
    request_prefix: &str,
    saved: u32,
) -> rusqlite::Result<u32> {
    // Fixed-width UIDs sort numerically in the existing (bot_id, request_id) index.
    let request: Option<String> = c
        .query_row(
            "SELECT request_id FROM bot_messages
             WHERE bot_id=?1 AND request_id>?2 AND request_id<?3 AND origin='quiet'
             ORDER BY request_id DESC LIMIT 1",
            params![
                bot,
                format!("{request_prefix}:{saved:010}"),
                format!("{request_prefix};")
            ],
            |row| row.get(0),
        )
        .optional()?;
    Ok(request
        .and_then(|id| id.rsplit_once(':')?.1.parse::<u32>().ok())
        .unwrap_or(saved))
}

fn save_watch(
    a: &App,
    island: &str,
    binding: &WatchBinding,
    validity: u32,
    top: u32,
    notification: Option<(&str, &str, &str)>,
) -> Result<(), String> {
    let mut enqueued = false;
    let saved = {
        let mut c = a.db.lock().unwrap();
        a.connectors.store.update_existing(&key(island), |entry| {
            if !a.hooks.policy().accepting_work(a)
                || !a.hooks.policy().connector_allowed(a, CONNECTOR)
                || !binding.is_current(a, &c, island, &entry.fields)
            {
                return Ok(false);
            }
            if let Some((request_id, content, payload)) = notification {
                bot_workbench::enqueue_mail_watch(
                    a,
                    &mut c,
                    &binding.bot,
                    request_id,
                    content,
                    payload,
                )
                .map_err(|e| e.1)?;
                enqueued = true;
            }
            entry
                .fields
                .insert("watched".into(), format!("{validity}:{top}"));
            Ok(true)
        })
    };
    if enqueued {
        // A committed task needs draining even when saving the cursor fails.
        bot_workbench::drain(a, &binding.bot);
    }
    saved.map(|_| ())
}

async fn watch(a: &App, island: &str) -> Result<(), String> {
    let store = &a.connectors.store;
    let Some(fields) = store.get(&key(island)).map(|e| e.fields) else {
        return Ok(());
    };
    let Some(binding) = WatchBinding::from_fields(&fields) else {
        return Ok(());
    };
    let account = from_fields(&fields)?;
    if account.pop || !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    {
        let c = a.db.lock().unwrap();
        let busy: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id LIKE ?2 AND t.status IN ('queued','running'))",
                rusqlite::params![binding.bot, format!("mail:{island}:%")],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        // Still on the last ones: what came since waits for the next look, all together.
        if busy {
            return Ok(());
        }
    }
    let account = authenticate(a, &a.connectors, island, account).await?;
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let mut s = imap(&account).await?;
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let inbox = s.select("INBOX").await.map_err(failed)?;
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let validity = inbox.uid_validity.unwrap_or(0);
    let saved = binding
        .watched
        .as_deref()
        .and_then(|w| w.split_once(':'))
        .filter(|(v, _)| v.parse() == Ok(validity))
        .and_then(|(_, uid)| uid.parse::<u32>().ok());
    // UIDVALIDITY belongs to one mailbox, and OAuth refreshes do not change its identity.
    let fingerprint = watch_fingerprint(&account);
    let request_prefix = format!("mail:{island}:{validity}:{fingerprint}");
    let last = saved
        .map(|uid| last_reminded_uid(&a.db.lock().unwrap(), &binding.bot, &request_prefix, uid))
        .transpose()
        .map_err(|e| e.to_string())?;
    let found = match last {
        Some(last) => {
            s.uid_search(format!("UID {}:* UNSEEN", last.saturating_add(1)))
                .await
        }
        // The first look only marks where the inbox stands: what was there is not news.
        None => match inbox.uid_next {
            Some(next) => Ok([next.saturating_sub(1)].into()),
            None => s.uid_search("ALL").await,
        },
    }
    .map_err(failed)?;
    let fresh: Vec<u32> = found
        .into_iter()
        .filter(|uid| last.is_none_or(|last| *uid > last))
        .collect();
    let Some(top) = fresh.iter().max().copied() else {
        park(&account, s, Some("INBOX"));
        return match last {
            Some(last) if Some(last) != saved => {
                save_watch(a, island, &binding, validity, last, None)
            }
            _ => Ok(()),
        };
    };
    if last.is_none() {
        park(&account, s, Some("INBOX"));
        return save_watch(a, island, &binding, validity, top, None);
    }
    if !watch_is_current(a, island, &binding) {
        return Ok(());
    }
    let ids = fresh
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let (listed, mut senders) = picked_in(&mut s, &ids).await?;
    park(&account, s, Some("INBOX"));
    let fresh: std::collections::HashSet<_> = fresh.into_iter().collect();
    let letters: Vec<ClientMail> = listed
        .into_iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            let uid = id.parse().ok()?;
            (uid > 0 && fresh.contains(&uid)).then(|| ClientMail {
                id: id.to_owned(),
                subject: m["subject"].as_str().unwrap_or_default().to_owned(),
                sender: m["from"].as_str().unwrap_or_default().to_owned(),
                email: senders.remove(&uid).unwrap_or_default(),
            })
        })
        .collect();
    let lines: Vec<String> = letters
        .iter()
        .map(|letter| {
            format!(
                "- {}：{}（id {}）",
                letter.sender,
                if letter.subject.is_empty() {
                    "（无主题）"
                } else {
                    &letter.subject
                },
                letter.id
            )
        })
        .collect();
    if lines.is_empty() {
        return save_watch(a, island, &binding, validity, top, None);
    }
    let mut content = format!(
        "{} 的收件箱来了 {} 封新邮件：\n{}\n\n主人交代过怎么处理就照做，没交代就别动这些邮件。有值得告诉主人的就直接说；没有的话只回复 {}，别的什么也不写。",
        account.address,
        lines.len(),
        lines.join("\n"),
        crate::routines::SILENT
    );
    let payload = if keeps_clients(a).await {
        content.push_str(&format!(
            "\n\n公司打开了「Bot 读信时维护客户」，这些信在邮箱 {island}。请在这个邮箱的收件箱里读信。用 company_client 看发件人是不是客户：是的话用上面列出的邮件 id 把信记进往来，信里客户资料变了就提建议；像新客户在问合作或报价也提建议。这件事不用告诉主人。"
        ));
        json!({"client_mail": ClientMailBatch {
            mailbox: island.to_owned(), fingerprint, validity, letters,
        }})
        .to_string()
    } else {
        "{}".to_owned()
    };
    let request_id = format!("{request_prefix}:{top:010}");
    save_watch(
        a,
        island,
        &binding,
        validity,
        top,
        Some((&request_id, &content, &payload)),
    )
}
/// Whether this workbench's company has its members' mail Bots keep the clients, and they may.
async fn keeps_clients(a: &App) -> bool {
    match a.space_ext.available_socket(a).await {
        Some(socket) => a
            .space_ext
            .ask_at(&socket, "GET", "/company/clients", None)
            .await
            .is_ok(),
        None => false,
    }
}
/// A bot that looks after this one mailbox. Made once; asked again, it is the same bot.
/// Once the owner deletes it, the next one starts fresh: new id, new workspace, no memory of it.
pub async fn bot_route(State(a): State<App>, Path(island): Path<String>) -> ApiResult {
    mail_exists(&a.db.lock().unwrap(), &island)?;
    let store = &a.connectors.store;
    let address = saved(store, &island).map_err(bad)?.address;
    let known = store
        .get(&key(&island))
        .and_then(|e| e.fields.get("bot").cloned());
    if let Some(id) = known {
        if let Ok(bot) = bot_workbench::bot(&a, &a.db.lock().unwrap(), &id) {
            return Ok(Json(bot));
        }
    }
    let local = address.split('@').next().unwrap_or_default();
    let Json(bot) = bot_config::create(
        a.clone(),
        NewBot {
            purpose: String::new(),
            idempotency_key: None,
            name: format!("邮件助手 · {local}").chars().take(40).collect(),
            provider: None,
            vendor: None,
            project: None,
            avatar_shape: "shape_11".into(),
            avatar_emoji: bot_config::emoji(),
            avatar_angle: bot_config::angle(),
            avatar_body: String::new(),
            avatar_face: String::new(),
            avatar_material: String::new(),
        },
    )
    .await?;
    let id = bot["id"].as_str().unwrap_or_default().to_owned();
    let soul = memory::file(&a.db.lock().unwrap(), &id, "AGENTS.md")?;
    let _ = std::fs::write(
        soul,
        format!("你是 {address} 的邮件助手。\n\n- 这个邮箱走连接器 mail，account 是 {island}，路径都以 /{island}/ 开头。\n- 主人让你查邮件、整理、回信时直接去做；发信、移动、删除会等主人点批准。\n- 回话简短，先说结论；提到邮件时写发件人和主题。\n"),
    );
    store
        .update(&key(&island), |e| {
            e.fields.insert("bot".into(), id.clone());
            // Made for this mailbox, so it may use it whatever the owner picked before.
            if let Some(list) = e.fields.get_mut("bots") {
                list.push_str(&format!(",{id}"));
            }
        })
        .map_err(bad)?;
    Ok(Json(bot))
}
const MAX_MAIL_ISLANDS: i64 = 8;

pub async fn create_route(State(a): State<App>) -> ApiResult {
    let c = a.db.lock().unwrap();
    let existing: i64 = c.query_row(
        "SELECT count(*) FROM islands WHERE kind='mail'",
        [],
        |row| row.get(0),
    )?;
    if existing >= MAX_MAIL_ISLANDS {
        return Err(bad("最多创建 8 个邮箱挂件"));
    }
    let bot = bot_config::main_bot(&c)?.ok_or_else(|| bad("没有主 Bot"))?;
    islands::add(&a, &c, &bot, "邮箱", Some("mail"))?;
    Ok(Json(islands::list(&a, &c, None)?))
}

#[doc(hidden)]
pub mod test_servers;
#[cfg(not(test))]
#[doc(hidden)]
pub use test_servers as tests;

#[cfg(test)]
pub mod tests {
    pub use super::test_servers::*;
    use super::*;

    #[test]
    fn a_bot_keeps_a_mail_attachment_in_its_own_folder_and_the_owner_in_downloads() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory
            .path()
            .canonicalize()
            .unwrap()
            .join("bot-workspaces");
        let project = root.join("a");
        std::fs::create_dir_all(&project).unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('a','a','claude',?1)",
            params![project.to_str().unwrap()],
        )
        .unwrap();
        let mut app = app(c);
        app.workspace_root = Arc::new(root);
        for name in ["請求書.pdf", "../../escape.pdf", ".hidden"] {
            let kept = keep_attachment(&app, Caller::Bot(&app, "a"), name, b"letter").unwrap();
            let path = std::path::PathBuf::from(kept["path"].as_str().unwrap());
            // Inside its folder, where its engine runs and `files` may send it from.
            assert!(
                path.starts_with(project.join(".genmubot/attachments")),
                "{path:?}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"letter");
        }
        // On a team, where `files` sends only what the Bot itself can read.
    }

    #[test]
    fn a_kept_letter_goes_only_to_whoever_holds_the_same_secret() {
        let account = |password: &str| Account {
            pop: false,
            google: false,
            microsoft: false,
            address: "a@shop.test".into(),
            name: String::new(),
            signature: String::new(),
            user: "a@shop.test".into(),
            password: password.into(),
            incoming: ("imap.shop.test".into(), 993),
            outgoing: ("smtp.shop.test".into(), 465),
            allow_loopback_plain: true,
        };
        let mut read = Read::new();
        remember(
            &mut read,
            read_key(&account("right"), "INBOX", "7"),
            Arc::new(b"x".to_vec()),
        );
        assert!(read
            .iter()
            .any(|(k, _, _)| *k == read_key(&account("right"), "INBOX", "7")));
        assert!(!read
            .iter()
            .any(|(k, _, _)| *k == read_key(&account("wrong"), "INBOX", "7")));
    }

    #[test]
    fn folder_names_in_japanese_and_chinese_get_their_roles() {
        for (label, role) in [
            ("INBOX.Sent", Some("sent")),
            ("INBOX.送信済み", Some("sent")),
            ("送信済みアイテム", Some("sent")),
            ("INBOX/ゴミ箱", Some("trash")),
            ("迷惑メール", Some("junk")),
            ("アーカイブ", Some("archive")),
            ("下書き", Some("drafts")),
            ("发件箱", Some("sent")),
            ("INBOX.Notes", None),
        ] {
            assert_eq!(named_role(label), role, "{label}");
        }
    }
    use tokio::io::AsyncReadExt;
    use tower::ServiceExt;

    #[test]
    fn only_marking_read_or_starred_goes_without_approval() {
        let r = |method: &str, body: Value| Request {
            connector: CONNECTOR.into(),
            method: method.into(),
            path: "/i/messages/7,8".into(),
            query: BTreeMap::new(),
            body: Some(body),
        };
        assert!(marks_only(&r("PATCH", json!({"seen": false}))));
        assert!(marks_only(&r(
            "PATCH",
            json!({"seen": true, "flagged": true})
        )));
        assert!(!marks_only(&r(
            "PATCH",
            json!({"seen": true, "move_to": "Archive"})
        )));
        assert!(!marks_only(&r("PATCH", json!({}))));
        assert!(!marks_only(&r("DELETE", json!({"seen": true}))));
        let at = |path: &str, body: Value| Request {
            path: path.into(),
            ..r("POST", body)
        };
        assert!(marks_only(&at("/i/drafts", json!({"text": "x"}))));
        // Replacing one deletes the old draft, and sending sends.
        assert!(!marks_only(&at("/i/drafts", json!({"draft": "9"}))));
        // No draft to replace is a new one.
        assert!(marks_only(&at(
            "/i/drafts",
            json!({"text": "x", "draft": null})
        )));
        assert!(!marks_only(&at("/i/send", json!({"text": "x"}))));
    }
    #[test]
    fn japanese_letters_and_their_pictures_come_through() {
        use base64::Engine;
        let page_of = |raw: &str| page(raw.as_bytes()).unwrap();
        let jis = b"\x1b$B%O%m!<!&%o!<%k%I\x1b(B";
        let subject = base64::engine::general_purpose::STANDARD.encode(jis);
        let mut raw = format!(
            "Subject: =?ISO-2022-JP?B?{subject}?=\r\nContent-Type: text/plain; charset=ISO-2022-JP\r\n\r\n"
        )
        .into_bytes();
        raw.extend_from_slice(jis);
        let read = whole("1", &raw, None).unwrap();
        assert_eq!(read["subject"], "ハロー・ワールド");
        assert_eq!(read["text"], "ハロー・ワールド");
        assert_eq!((read["html"].clone(), page(&raw)), (json!(false), None));

        let raw = "Content-Type: multipart/related; boundary=b\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>hi <img src=\"cid:logo@x\"></p>\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\naGk=\r\n--b--\r\n";
        assert_eq!(whole("2", raw.as_bytes(), None).unwrap()["html"], true);
        assert_eq!(
            whole("2", raw.as_bytes(), None).unwrap()["html_text"]
                .as_str()
                .map(str::trim),
            Some("hi")
        );

        // Spam pads its plain part with junk; the phone reads the letter's own words instead.
        let spam = "Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n092054R29u2804405F\r\n--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><head><style>p{}</style></head><body><p>\u{30c9}\u{30e1}\u{30a4}\u{30f3}</p></body></html>\r\n--b--\r\n";
        let read = whole("3", spam.as_bytes(), None).unwrap();
        assert_eq!(
            read["text"].as_str().map(str::trim),
            Some("092054R29u2804405F")
        );
        assert_eq!(
            read["html_text"].as_str().map(str::trim),
            Some("\u{30c9}\u{30e1}\u{30a4}\u{30f3}")
        );
        assert_eq!(read["html_truncated"], false);
        // A short plain part beside a long letter: the shortened letter says so.
        let long = format!(
            "Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>{}</p>\r\n--b--\r\n",
            "a".repeat(TEXT_LIMIT + 10)
        );
        let read = whole("4", long.as_bytes(), None).unwrap();
        assert_eq!(
            (read["truncated"].clone(), read["html_truncated"].clone()),
            (json!(false), json!(true))
        );
        // Bcc comes through, so a draft with one is not resumed and sent without it.
        let drafted = "From: me@example.test\r\nTo: a@example.test\r\nBcc: Boss <boss@example.test>\r\nSubject: x\r\n\r\nhi\r\n";
        let read = whole("3", drafted.as_bytes(), None).unwrap();
        assert_eq!(read["bcc"].as_array().map(Vec::len), Some(1), "{read}");
        let page = page(raw.as_bytes()).unwrap();
        assert!(page.starts_with(r#"<base target="_blank">"#), "{page}");
        let raw = "Content-Type: text/html\r\n\r\n<!DOCTYPE html><p>hi</p>";
        assert!(
            page_of(raw).starts_with(r#"<!DOCTYPE html><base target="_blank"><style>"#),
            "{}",
            page_of(raw)
        );
        assert!(
            page.contains(r#"src="data:image/png;base64,aGk=""#),
            "{page}"
        );
    }

    #[tokio::test]
    async fn a_deleted_mail_assistant_is_replaced_by_a_fresh_one() {
        let a = crate::solo_app();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
        let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut a = app(c);
        a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
        a.connectors
            .store
            .update(&key(&i), |e| e.fields = fields("imap", 1, 1))
            .unwrap();
        let make = || async {
            bot_route(State(a.clone()), Path(i.clone()))
                .await
                .unwrap()
                .0["id"]
                .clone()
        };
        let status = || async {
            owner_route(
                State(a.clone()),
                axum::http::Method::GET,
                Path((i.clone(), "status".into())),
                Query(BTreeMap::new()),
                None,
            )
            .await
            .unwrap()
            .0["bot"]
                .clone()
        };
        let first = make().await;
        assert_eq!(status().await, first);
        assert_eq!(make().await, first);
        let Json(gone) = bot_config::delete(State(a.clone()), Path(first.as_str().unwrap().into()))
            .await
            .unwrap();
        assert_eq!(gone["deleted"], true);
        // Deleted: the icon offers a new one, and the new one starts with nothing of the old.
        assert!(status().await.is_null());
        let second = make().await;
        assert_ne!(second, first);
        assert_eq!(status().await, second);
        let soul = |id: &Value| {
            std::fs::read_to_string(
                memory::file(&a.db.lock().unwrap(), id.as_str().unwrap(), "AGENTS.md").unwrap(),
            )
            .unwrap()
        };
        assert!(soul(&second).contains("me@example.test"));
        let old =
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
                    [first.as_str().unwrap()],
                    |r| r.get::<_, String>(0),
                )
                .unwrap();
        let new =
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
                    [second.as_str().unwrap()],
                    |r| r.get::<_, String>(0),
                )
                .unwrap();
        assert_ne!(old, new);
    }
    #[tokio::test]
    async fn only_the_bots_let_in_reach_a_mailbox() {
        let a = crate::solo_app();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'),('x','x','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1),('w',0),('x',0);").unwrap();
        let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
        let a = app(c);
        let store = &a.connectors.store;
        store
            .update(&key(&i), |e| {
                e.fields = fields("imap", 1, 1);
                e.fields.insert("bot".into(), "w".into());
            })
            .unwrap();
        let gate = |bot: &str, path: &str| {
            let r = Request {
                connector: CONNECTOR.into(),
                method: "GET".into(),
                path: path.replace("{i}", &i),
                query: BTreeMap::new(),
                body: None,
            };
            gate(&a, &a.db.lock().unwrap(), store, bot, &r)
        };
        // The Main Bot and the mailbox's own assistant at first; nobody else.
        assert_eq!(gate("m", "/accounts").unwrap().unwrap()["data"][0]["id"], i);
        assert!(gate("w", "/{i}/messages").unwrap().is_none());
        assert!(gate("m", "/accounts").unwrap().unwrap()["note"].is_null());
        // A bot left out is told a mailbox is there, and nothing about whose.
        let left_out = gate("x", "/accounts").unwrap().unwrap();
        assert_eq!(left_out["data"], json!([]));
        let note = left_out["note"].as_str().unwrap();
        assert!(note.contains("1 个邮箱") && !left_out.to_string().contains('@'));
        assert!(gate("x", "/{i}/messages").is_err());
        assert!(gate("m", "/other/messages").is_err());
        // A Bot's letter is the words its approval card shows, never a page beside them.
        let formatted = Request {
            connector: CONNECTOR.into(),
            method: "POST".into(),
            path: format!("/{i}/drafts"),
            query: BTreeMap::new(),
            body: Some(json!({"text": "hi", "html": "<p>hi</p>"})),
        };
        assert!(super::gate(&a, &a.db.lock().unwrap(), store, "m", &formatted).is_err());
        // Nor files the owner never picked.
        let attached = Request {
            body: Some(json!({"text": "hi", "attachments": [{"name": "a.txt", "data": "aGk="}]})),
            ..formatted
        };
        assert!(super::gate(&a, &a.db.lock().unwrap(), store, "m", &attached).is_err());

        let set = |bot: &str, on: bool| {
            grant_route(
                State(a.clone()),
                Path((bot.into(), i.clone())),
                HeaderMap::new(),
                Json(Grant { on }),
            )
        };
        let Json(list) = set("x", true).await.unwrap();
        assert_eq!(
            list,
            json!([{"island": i, "address": "me@example.test", "on": true}])
        );
        let _ = set("m", false).await.unwrap();
        assert!(gate("x", "/{i}/messages").unwrap().is_none());
        assert!(gate("m", "/{i}/messages").is_err());
        assert!(gate("w", "/{i}/messages").unwrap().is_none());
    }
    #[tokio::test]
    async fn a_widget_reads_mail_only_as_its_bot_may() {
        let a = crate::solo_app();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'),('x','x','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1),('w',0),('x',0);").unwrap();
        let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
        let code = format!("widget({{sources: {{boxes: {{connector: 'mail', get: '/accounts'}}, inbox: {{connector: 'mail', get: '/{i}/messages'}}}}, view: ({{data}}) => text(data.boxes?.length ?? 0)}})");
        let widget = |bot: &str| islands::save(&a, &c, bot, None, "信", &code).unwrap();
        let (outsider, main) = (widget("x"), widget("m"));
        let a = app(c);
        a.connectors
            .store
            .update(&key(&i), |e| {
                e.fields = fields("imap", 1, 1);
                e.fields.insert("bot".into(), "w".into());
            })
            .unwrap();
        let source = |made: &Value, name: &str| {
            islands::source(
                State(a.clone()),
                Path((made["id"].as_str().unwrap().into(), name.into())),
                Json(serde_json::from_value(json!({"version": made["version"]})).unwrap()),
            )
        };
        // A Bot the owner left out: no list of mailboxes, no letters, no sending.
        let Json(boxes) = source(&outsider, "boxes").await.unwrap();
        assert_eq!(boxes, json!({"data": []}));
        let send = islands::request(
            State(a.clone()),
            Path(outsider["id"].as_str().unwrap().into()),
            HeaderMap::new(),
            Json(Request {
                connector: CONNECTOR.into(),
                method: "POST".into(),
                path: format!("/{i}/send"),
                query: BTreeMap::new(),
                body: Some(json!({})),
            }),
        );
        for refused in [
            source(&outsider, "inbox").await.unwrap_err(),
            send.await.unwrap_err(),
        ] {
            assert_eq!(refused.0, StatusCode::FORBIDDEN);
            assert!(refused.1.contains("没让这个 Bot 用这个邮箱"));
        }
        // The Main Bot's widget still sees the mailbox.
        let Json(boxes) = source(&main, "boxes").await.unwrap();
        assert_eq!(boxes["data"][0]["id"], i);
    }

    #[tokio::test]
    async fn desktop_mail_page_keeps_scripts_blocked_and_matches_the_native_contract() {
        let a = crate::solo_app();
        const HTML_MAIL: &str = concat!(
            "From: sender@example.test\r\nTo: me@example.test\r\n",
            "Subject: Native page\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
            "<!doctype html><p>NATIVE_MAIL_DOCUMENT</p>",
            "<script>window.postMessage({keep:'forged'});window.ipc.postMessage('forged')</script>",
            "<a href='https://example.test/letter'>报告</a>\r\n",
        );
        let pop = pop_server(Arc::new(Mutex::new(Vec::new())), HTML_MAIL).await;
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('m','mail','codex','/tmp')",
            [],
        )
        .unwrap();
        let island = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
        let a = app(c);
        a.connectors
            .store
            .update(&key(&island), |entry| entry.fields = fields("pop", pop, 1))
            .unwrap();
        let read = |uri: &str| {
            axum::http::Request::builder()
                .uri(uri)
                .header("host", format!("localhost:{}", port()))
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let route = format!("/api/mail/{island}/page/a1?folder=INBOX&desktop=1");
        let desktop = router(a.clone()).oneshot(read(&route)).await.unwrap();
        assert_eq!(desktop.status(), StatusCode::OK);
        let policy = desktop.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(policy.contains("default-src 'none'") && policy.contains("img-src https: data:"));
        assert!(policy.contains("script-src 'none'") && policy.contains("object-src 'none'"));
        assert!(policy.contains("frame-src 'none'") && !policy.contains("allow-scripts"));
        assert_eq!(desktop.headers()["referrer-policy"], "no-referrer");
        assert_eq!(desktop.headers()["cache-control"], "no-store");
        // The primary's tunnel hands the same page to other desktops and to phones, and no
        // router of theirs adds what the page has to say for itself.
        let tunnelled = a
            .hooks
            .lifecycle()
            .host_router(a.clone())
            .oneshot(read(&route))
            .await
            .unwrap();
        assert_eq!(tunnelled.status(), StatusCode::OK);
        assert_eq!(tunnelled.headers()["content-security-policy"], policy);
        assert_eq!(tunnelled.headers()["referrer-policy"], "no-referrer");
        // Asking without the desktop mark gets the same strict page.
        let other = router(a)
            .oneshot(read(&format!("/api/mail/{island}/page/a1?desktop=0")))
            .await
            .unwrap();
        assert_eq!(other.headers()["content-security-policy"], policy);
        let fixture =
            islands::document_fixture("backend-mail-document.json", desktop, &route).await;
        assert!(fixture["desktop"]["body"]
            .as_str()
            .unwrap()
            .contains("NATIVE_MAIL_DOCUMENT"));
    }

    #[tokio::test]
    async fn a_pop_mailbox_signs_in_lists_reads_replies_and_deletes() {
        let a = crate::solo_app();
        islands::init(&a.db()).unwrap();
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let (pop, out) = (
            pop_server(deleted.clone(), MAIL).await,
            smtp_server(sent.clone()).await,
        );
        let hub = Hub::new(Store::memory());
        let store = &hub.store;
        let mut wrong = fields("pop", pop, out);
        wrong.insert("password".into(), "wrong".into());
        assert_eq!(sign_in(&a, &hub, "i", wrong).await.unwrap_err(), REFUSED);
        assert!(accounts(store).is_empty());
        sign_in(&a, &hub, "i", fields("pop", pop, out))
            .await
            .unwrap();
        store
            .update(&key("i"), |e| {
                e.fields.insert("name".into(), "Ann Lee".into());
                e.fields.insert("signature".into(), "Ann, QA".into());
                e.fields
                    .insert("pins".into(), json!(["INBOX.Notes"]).to_string());
            })
            .unwrap();
        sign_in(&a, &hub, "i", fields("pop", pop, out))
            .await
            .unwrap();
        assert_eq!(accounts(store)[0]["address"], "me@example.test");
        assert_eq!(status(store, "i")["signature"], "Ann, QA");
        assert_eq!(status(store, "i")["rich_text"], true);
        assert_eq!(status(store, "i")["attachments"], true);
        // The folders pinned as tabs are the owner's too, and outlive a new sign-in.
        assert_eq!(status(store, "i")["pins"], json!(["INBOX.Notes"]));
        let call = |method: &str, path: &str, body: Option<Value>| Request {
            connector: CONNECTOR.into(),
            method: method.into(),
            path: path.into(),
            query: BTreeMap::new(),
            body,
        };
        let listed = request(&a, &hub, &call("GET", "/i/messages", None))
            .await
            .unwrap();
        let first = &listed["data"]["messages"][0];
        assert_eq!(
            (first["id"].as_str(), first["subject"].as_str()),
            (Some("a1"), Some("周报"))
        );
        assert_eq!(first["from"], "张三 <zhang@example.test>");
        let read = request(&a, &hub, &call("GET", "/i/messages/a1", None))
            .await
            .unwrap();
        assert_eq!(read["data"]["text"].as_str().unwrap().trim(), "Hello there");
        assert_eq!(first["seen"], false);
        assert_eq!(read["data"]["seen"], true);
        let second = request(&a, &hub, &call("GET", "/i/messages", None))
            .await
            .unwrap();
        assert_eq!(second["data"]["messages"][0]["seen"], true);
        let unread = Request {
            query: [("unseen".to_owned(), json!("1"))].into_iter().collect(),
            ..call("GET", "/i/messages", None)
        };
        assert_eq!(
            request(&a, &hub, &unread).await.unwrap()["data"]["messages"],
            json!([])
        );
        // A second client of the same workbench sees the owner's mark, even through a second widget.
        sign_in(&a, &hub, "other-widget", fields("pop", pop, out))
            .await
            .unwrap();
        assert_eq!(
            request(&a, &hub, &call("GET", "/other-widget/messages", None))
                .await
                .unwrap()["data"]["messages"][0]["seen"],
            true
        );
        request(
            &a,
            &hub,
            &call(
                "PATCH",
                "/other-widget/messages/a1",
                Some(json!({"seen":false})),
            ),
        )
        .await
        .unwrap();
        assert_eq!(
            request(&a, &hub, &unread).await.unwrap()["data"]["messages"][0]["seen"],
            false
        );
        let mut different = fields("pop", pop, out);
        different.insert("address".into(), "different@example.test".into());
        sign_in(&a, &hub, "other-widget", different).await.unwrap();
        request(&a, &hub, &call("GET", "/other-widget/messages/a1", None))
            .await
            .unwrap();
        assert_eq!(
            request(&a, &hub, &unread).await.unwrap()["data"]["messages"][0]["seen"],
            false
        );
        let body =
            json!({"to":"zhang@example.test","subject":"Re: 周报","text":"收到","reply_to":"a1"});
        request(&a, &hub, &call("POST", "/i/send", Some(body)))
            .await
            .unwrap();
        let mail = sent.lock().unwrap().clone();
        assert!(mail.contains("In-Reply-To: <one@example.test>"), "{mail}");
        let body = MessageParser::default()
            .parse(mail.trim_end_matches(".\r\n").as_bytes())
            .unwrap();
        let text = body.body_text(0).unwrap().replace("\r\n", "\n");
        assert!(mail.contains("\"Ann Lee\" <me@example.test>"), "{mail}");
        assert!(text.ends_with("收到\n\n-- \nAnn, QA"), "{text}");
        assert!(request(
            &a,
            &hub,
            &call("PATCH", "/i/messages/a1", Some(json!({"flagged":true})))
        )
        .await
        .is_err());
        request(&a, &hub, &call("DELETE", "/i/messages/a1", None))
            .await
            .unwrap();
        assert_eq!(*deleted.lock().unwrap(), vec!["a1".to_string()]);
        assert!(request(&a, &hub, &call("GET", "/nobody/messages", None))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn desktop_and_remote_mailboxes_share_read_flags_after_reconnecting() {
        async fn get(endpoint: axum::Router, path: &str) -> Value {
            let request = axum::http::Request::builder()
                .uri(path)
                .header("host", format!("localhost:{}", port()))
                .body(axum::body::Body::empty())
                .unwrap();
            let response = endpoint.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        }
        let scratch = tempfile::tempdir().unwrap();
        for (protocol, uid, port) in [
            ("pop", "a1", pop_server(Arc::default(), MAIL).await),
            ("imap", "7", imap_server(Arc::default()).await),
        ] {
            let path = scratch.path().join(protocol);
            let open = || {
                let db = Connection::open(&path).unwrap();
                init_db(&db).unwrap();
                app(db)
            };
            let server = open();
            let island = {
                let c = server.db();
                c.execute(
                    "INSERT INTO bots(id,name,provider,project) VALUES('mail','Mail','codex','.')",
                    [],
                )
                .unwrap();
                islands::add(&server, &c, "mail", "邮箱", Some("mail")).unwrap()
            };
            let bind_account = |app: &App| {
                app.connectors
                    .store
                    .update(&key(&island), |e| e.fields = fields(protocol, port, 1))
                    .unwrap();
            };
            bind_account(&server);
            let list = format!("/api/mail/{island}/messages");
            // The assistant can read the body without acknowledging it for the user.
            let preview = Request {
                connector: CONNECTOR.into(),
                method: "GET".into(),
                path: format!("/{island}/messages/{uid}"),
                query: BTreeMap::new(),
                body: None,
            };
            assert_eq!(
                request_for_bot(&server, "mail", &preview).await.unwrap()["data"]["seen"],
                false
            );
            assert_eq!(changes(&server.connectors.store, &island), 0);
            let desktop = router(server.clone());
            let remote = server.hooks.lifecycle().host_router(server.clone());
            assert_eq!(
                get(remote.clone(), &list).await["messages"][0]["seen"],
                false
            );
            assert_eq!(get(desktop, &format!("{list}/{uid}")).await["seen"], true);
            assert_eq!(
                get(remote.clone(), &list).await["messages"][0]["seen"],
                true
            );
            assert_eq!(
                get(remote, &format!("{list}?unseen=1")).await["messages"],
                json!([])
            );
            let reconnect = open();
            bind_account(&reconnect);
            assert_eq!(
                get(router(reconnect), &list).await["messages"][0]["seen"],
                true
            );
        }
    }

    #[tokio::test]
    async fn reading_or_marking_a_letter_counts_as_a_change_and_listing_does_not() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let (port, out) = (imap_server(heard).await, smtp_server(sent).await);
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "counted", fields("imap", port, out))
            .await
            .unwrap();
        let call = |method: &str, path: &str, body: Option<Value>| Request {
            connector: CONNECTOR.into(),
            method: method.into(),
            path: path.into(),
            query: BTreeMap::new(),
            body,
        };
        assert_eq!(changes(&hub.store, "counted"), 0);
        for path in ["/counted/messages", "/counted/folders", "/counted/status"] {
            request(&a, &hub, &call("GET", path, None)).await.unwrap();
        }
        assert_eq!(changes(&hub.store, "counted"), 0, "looking changes nothing");
        // The letter is read, which marks it so.
        request(&a, &hub, &call("GET", "/counted/messages/7", None))
            .await
            .unwrap();
        let read = changes(&hub.store, "counted");
        assert!(read > 0);
        let mark = call("PATCH", "/counted/messages/7", Some(json!({"seen": false})));
        request(&a, &hub, &mark).await.unwrap();
        assert_eq!(changes(&hub.store, "counted"), read + 1);
        // What failed changed nothing.
        assert!(request(&a, &hub, &call("PATCH", "/counted/nothing", None))
            .await
            .is_err());
        assert_eq!(changes(&hub.store, "counted"), read + 1);
    }
    #[tokio::test]
    async fn an_imap_mailbox_lists_reads_marks_moves_and_deletes() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let (port, out) = (imap_server(heard.clone()).await, smtp_server(sent).await);
        let hub = Hub::new(Store::memory());
        let mut wrong = fields("imap", port, out);
        wrong.insert("password".into(), "wrong".into());
        assert_eq!(sign_in(&a, &hub, "i", wrong).await.unwrap_err(), REFUSED);
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let call = |method: &str, path: &str, body: Option<Value>| Request {
            connector: CONNECTOR.into(),
            method: method.into(),
            path: path.into(),
            query: BTreeMap::new(),
            body,
        };
        let listed = request(&a, &hub, &call("GET", "/i/messages", None))
            .await
            .unwrap();
        let first = &listed["data"]["messages"][0];
        assert_eq!(
            (first["id"].as_str(), first["seen"].as_bool()),
            (Some("7"), Some(false))
        );
        assert_eq!(first["subject"], "周报");
        let read = request(&a, &hub, &call("GET", "/i/messages/7", None))
            .await
            .unwrap();
        assert_eq!(read["data"]["message_id"], "one@example.test");
        let folders = request(&a, &hub, &call("GET", "/i/folders", None))
            .await
            .unwrap();
        let roles: Vec<_> = folders["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["label"].as_str().unwrap(), f["role"].as_str()))
            .collect();
        assert_eq!(
            roles,
            [
                ("INBOX", Some("inbox")),
                ("Archive", Some("archive")),
                ("已删除", Some("trash")),
                ("Sent Messages", Some("sent")),
                ("Drafts", Some("drafts")),
            ]
        );
        let unread = Request {
            query: [("unseen".to_owned(), json!("1"))].into_iter().collect(),
            ..call("GET", "/i/messages", None)
        };
        let unread = request(&a, &hub, &unread).await.unwrap();
        assert_eq!(unread["data"]["messages"], json!([]));
        let read_only = Request {
            query: [("seen".to_owned(), json!("1"))].into_iter().collect(),
            ..call("GET", "/i/messages", None)
        };
        request(&a, &hub, &read_only).await.unwrap();
        // One letter in the box: nothing older past it.
        assert_eq!(listed["data"]["more"], false);
        let older = Request {
            query: [("skip".to_owned(), json!("1"))].into_iter().collect(),
            ..call("GET", "/i/messages", None)
        };
        let older = request(&a, &hub, &older).await.unwrap();
        assert_eq!(older["data"]["messages"], json!([]));
        // What an approval card names: just the letters it is about.
        let named = Request {
            query: [("ids".to_owned(), json!("7"))].into_iter().collect(),
            ..call("GET", "/i/messages", None)
        };
        let named = request(&a, &hub, &named).await.unwrap();
        assert_eq!(named["data"]["messages"][0]["id"], "7");
        request(
            &a,
            &hub,
            &call("PATCH", "/i/messages/7,8", Some(json!({"seen": true}))),
        )
        .await
        .unwrap();
        let body = json!({"seen": false, "move_to": "Archive"});
        request(&a, &hub, &call("PATCH", "/i/messages/7", Some(body)))
            .await
            .unwrap();
        // Out of the inbox it goes to the trash; in the trash it goes for good.
        request(&a, &hub, &call("DELETE", "/i/messages/7", None))
            .await
            .unwrap();
        let in_trash = Request {
            query: [("folder".to_owned(), json!("&XfJSIJZk-"))]
                .into_iter()
                .collect(),
            ..call("DELETE", "/i/messages/7", None)
        };
        request(&a, &hub, &in_trash).await.unwrap();
        request(
            &a,
            &hub,
            &call(
                "POST",
                "/i/send",
                Some(json!({"to": "zhang@example.test", "text": "hi"})),
            ),
        )
        .await
        .unwrap();
        // A draft needs no recipient yet, keeps what it answers, and goes to the trash once it is
        // sent or replaced. Only one draft at a time: a list is refused before anything happens.
        for path in ["/i/send", "/i/drafts"] {
            let e = request(
                &a,
                &hub,
                &call(
                    "POST",
                    path,
                    Some(json!({"to": "zhang@example.test", "text": "x", "draft": "1,2"})),
                ),
            )
            .await
            .unwrap_err();
            assert!(e.contains("一封草稿"), "{e}");
        }
        request(&a,
            &hub,
            &call(
                "POST",
                "/i/drafts",
                Some(json!({"subject": "未完", "text": "写到一半", "in_reply_to": "<one@example.test>"})),
            ),
        )
        .await
        .unwrap();
        let replaced = request(
            &a,
            &hub,
            &call(
                "POST",
                "/i/drafts",
                Some(json!({"subject": "未完", "text": "再写一点", "draft": "4"})),
            ),
        )
        .await
        .unwrap();
        assert_eq!(replaced["data"]["saved"], true);
        assert!(replaced["data"]["warning"].is_null(), "{replaced}");
        request(
            &a,
            &hub,
            &call(
                "POST",
                "/i/send",
                Some(json!({"to": "zhang@example.test", "text": "写完了", "draft": "9"})),
            ),
        )
        .await
        .unwrap();
        let heard = heard.lock().unwrap().join("\n");
        let filed = heard
            .split("APPEND \"Drafts\" (\\Draft \\Seen)")
            .nth(1)
            .unwrap();
        assert!(filed.contains("In-Reply-To: <one@example.test>"), "{filed}");
        assert!(
            !filed.lines().take(12).any(|l| l.starts_with("To:")),
            "{filed}"
        );
        assert!(!heard.contains("1,2"), "{heard}");
        // Replaced, then sent: each old draft is moved to the trash, never expunged.
        for id in [4, 9] {
            let moved = format!("SELECT \"Drafts\"\nCAPABILITY\nUID MOVE {id} \"&XfJSIJZk-\"");
            assert!(heard.contains(&moved), "{moved} in {heard}");
        }
        for said in [
            "UID SEARCH UNSEEN",
            "UID SEARCH SEEN",
            "UID FETCH 7 (UID FLAGS BODY.PEEK[HEADER.FIELDS",
            "UID STORE 7,8 +FLAGS (\\Seen)",
            "UID STORE 7 -FLAGS (\\Seen)",
            "UID MOVE 7 \"Archive\"",
            "UID MOVE 7 \"&XfJSIJZk-\"",
            "UID STORE 5 -FLAGS (\\Deleted)\nUID STORE 7 +FLAGS (\\Deleted)\nEXPUNGE\nUID STORE 5 +FLAGS (\\Deleted)",
            "APPEND \"Sent Messages\" (\\Seen)",
        ] {
            assert!(heard.contains(said), "{said} in {heard}");
        }
    }
    #[test]
    fn a_missing_sent_folder_starts_beside_the_others() {
        let folder = |name: &str, role: Option<&str>| json!({"name": name, "role": role});
        let dovecot = [
            folder("INBOX", Some("inbox")),
            folder("INBOX.Projects/2026", None),
            folder("INBOX.Trash", Some("trash")),
        ];
        assert_eq!(new_sent(&dovecot), "INBOX.Sent");
        let flat = [
            folder("INBOX", Some("inbox")),
            folder("Drafts", Some("drafts")),
        ];
        assert_eq!(new_sent(&flat), "Sent");
        assert_eq!(new_sent(&[folder("INBOX", Some("inbox"))]), "Sent");
    }
    #[tokio::test]
    async fn a_send_is_filed_when_another_send_creates_sent_first() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let port = imap_server_with(heard.clone(), "IMAP4rev1", Some("CREATE "), None, None).await;
        let out = smtp_server(sent.clone()).await;
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let result = request(
            &a,
            &hub,
            &Request {
                connector: CONNECTOR.into(),
                method: "POST".into(),
                path: "/i/send".into(),
                query: BTreeMap::new(),
                body: Some(json!({"to":"recipient@example.test", "text":"Sent race test"})),
            },
        )
        .await
        .unwrap();
        assert_eq!(result["data"], json!({"sent":true}));
        assert!(sent.lock().unwrap().contains("Sent race test"));
        let heard = heard.lock().unwrap().join("\n");
        assert!(
            heard.contains("LIST \"\" *\nCREATE \"Sent\"\nLIST \"\" *\nAPPEND \"Sent\" (\\Seen)"),
            "{heard}"
        );
        assert!(heard.contains("Sent race test"), "{heard}");
    }
    #[tokio::test]
    async fn a_send_that_cannot_be_filed_in_sent_says_so() {
        let a = crate::solo_app();
        let port = imap_server_with(
            Arc::new(Mutex::new(Vec::new())),
            "IMAP4rev1",
            Some("APPEND "),
            None,
            None,
        )
        .await;
        let sent = Arc::new(Mutex::new(String::new()));
        let out = smtp_server(sent.clone()).await;
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let result = request(
            &a,
            &hub,
            &Request {
                connector: CONNECTOR.into(),
                method: "POST".into(),
                path: "/i/send".into(),
                query: BTreeMap::new(),
                body: Some(json!({"to":"recipient@example.test", "text":"unfiled"})),
            },
        )
        .await
        .unwrap();
        assert!(sent.lock().unwrap().contains("unfiled"));
        assert_eq!(
            result["data"],
            json!({"sent": true, "warning": "已发出，但没能存进「已发送」"})
        );
    }
    #[tokio::test]
    async fn a_server_gone_quiet_fails_the_command_instead_of_holding_it() {
        let (mine, mut theirs) = tokio::io::duplex(64);
        let mut s = Quiet {
            inner: mine,
            limit: Duration::from_millis(200),
            deadline: None,
        };
        // Bytes that keep coming, however slowly, are waited for.
        let slow = tokio::spawn(async move {
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_millis(120)).await;
                theirs.write_all(b"x").await.unwrap();
            }
            theirs
        });
        let mut got = [0; 3];
        s.read_exact(&mut got).await.unwrap();
        let _theirs = slow.await.unwrap();
        // Then nothing more: the read gives up rather than waiting on.
        s.write_all(b"a NOOP\r\n").await.unwrap();
        let error = s.read(&mut [0; 1]).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }
    #[tokio::test]
    async fn paging_through_a_folder_misses_no_letter() {
        let a = crate::solo_app();
        // Every letter alike in date: a page cut by date would drop the newest for good.
        let inbox = Arc::new(Mutex::new(ImapInbox {
            validity: 1,
            uids: (1..=60).collect(),
        }));
        let port = imap_server_with(
            Arc::new(Mutex::new(Vec::new())),
            "IMAP4rev1",
            None,
            None,
            Some(inbox),
        )
        .await;
        let out = smtp_server(Arc::new(Mutex::new(String::new()))).await;
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "paged", fields("imap", port, out))
            .await
            .unwrap();
        let mut got = Vec::new();
        loop {
            let page = request(
                &a,
                &hub,
                &Request {
                    connector: CONNECTOR.into(),
                    method: "GET".into(),
                    path: "/paged/messages".into(),
                    query: [
                        ("seen".to_owned(), json!("1")),
                        ("skip".to_owned(), json!(got.len())),
                    ]
                    .into_iter()
                    .collect(),
                    body: None,
                },
            )
            .await
            .unwrap();
            for m in page["data"]["messages"].as_array().unwrap() {
                got.push(m["id"].as_str().unwrap().parse::<u32>().unwrap());
            }
            if page["data"]["more"] != true {
                break;
            }
        }
        got.sort_unstable();
        assert_eq!(got, (1..=60).collect::<Vec<_>>());
    }
    #[test]
    fn a_sender_with_a_comma_in_the_name_can_be_answered() {
        let raw = "From: \"Lee, Ann\" <ann@example.test>\r\nTo: a@example.test, \"B; C \\\"D\\\"\" <b@example.test>\r\n\r\nhi\r\n";
        let letter = whole("1", raw.as_bytes(), None).unwrap();
        let back = mailboxes(&letter["reply_to"]).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].email.to_string(), "ann@example.test");
        assert_eq!(back[0].name.as_deref(), Some("Lee, Ann"));
        let all = mailboxes(&letter["to"]).unwrap();
        assert_eq!(all[1].name.as_deref(), Some("B; C \"D\""));
        // Typed by hand, either mark still parts two people.
        assert_eq!(
            mailboxes(&json!("a@example.test; b@example.test,c@example.test"))
                .unwrap()
                .len(),
            3
        );
    }
    #[test]
    fn a_sender_cannot_turn_its_address_around() {
        let raw = "From: \"Xserver \u{202E}moc.revresx\u{202C}\" <info@phish.test>\r\nTo: a@example.test\r\nSubject: \u{202E}tnegru\r\n\r\nhi\r\n";
        let letter = whole("1", raw.as_bytes(), None).unwrap();
        assert_eq!(letter["from"], "\"Xserver moc.revresx\" <info@phish.test>");
        assert_eq!(letter["subject"], "tnegru");
        let line = summary("1".into(), raw.as_bytes(), None, None);
        assert_eq!(line["from"], letter["from"]);
        assert_eq!(line["subject"], "tnegru");
    }
    #[tokio::test]
    async fn a_server_without_move_still_deletes_and_moves() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let port = imap_server_with(heard.clone(), "IMAP4rev1 uidplus", None, None, None).await;
        let out = smtp_server(sent).await;
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let call = |method: &str, path: &str, body: Option<Value>| Request {
            connector: CONNECTOR.into(),
            method: method.into(),
            path: path.into(),
            query: [("folder".to_owned(), json!("INBOX"))]
                .into_iter()
                .collect(),
            body,
        };
        let deleted = request(&a, &hub, &call("DELETE", "/i/messages/7", None))
            .await
            .unwrap();
        assert_eq!(deleted["data"]["deleted"], true, "{deleted}");
        let moved = request(
            &a,
            &hub,
            &call(
                "PATCH",
                "/i/messages/13,17",
                Some(json!({"move_to": "Archive"})),
            ),
        )
        .await
        .unwrap();
        assert_eq!(moved["data"]["changed"], true, "{moved}");
        assert_eq!(
            move_commands(&heard),
            [
                "UID COPY 7 \"&XfJSIJZk-\"",
                "UID STORE 7 +FLAGS.SILENT (\\Deleted)",
                "UID EXPUNGE 7",
                "UID COPY 13,17 \"Archive\"",
                "UID STORE 13,17 +FLAGS.SILENT (\\Deleted)",
                "UID EXPUNGE 13,17",
            ],
        );
    }

    fn move_commands(heard: &Mutex<Vec<String>>) -> Vec<String> {
        heard
            .lock()
            .unwrap()
            .iter()
            .filter(|command| command.starts_with("UID ") || *command == "EXPUNGE")
            .cloned()
            .collect()
    }

    #[tokio::test]
    async fn a_move_stops_if_unsupported_or_a_command_fails() {
        let a = crate::solo_app();
        let copy = "UID COPY 7 \"Archive\"";
        let store = "UID STORE 7 +FLAGS.SILENT (\\Deleted)";
        let expunge = "UID EXPUNGE 7";
        let legacy = "IMAP4rev1 UIDPLUS";
        let denied = "Operation denied";
        let cases: [(_, _, &[_], _); 6] = [
            ("IMAP4rev1", None, &[], "不支持安全移动"),
            (legacy, Some("CAPABILITY"), &[], "不支持安全移动"),
            (
                "IMAP4rev1 IMAP4rev2 UIDPLUS",
                Some("UID MOVE "),
                &["UID MOVE 7 \"Archive\""],
                denied,
            ),
            (legacy, Some("UID COPY "), &[copy], denied),
            (legacy, Some("UID STORE "), &[copy, store], denied),
            (
                legacy,
                Some("UID EXPUNGE "),
                &[copy, store, expunge],
                denied,
            ),
        ];
        for (capabilities, refuse, expected, reason) in cases {
            let heard = Arc::new(Mutex::new(Vec::new()));
            let port = imap_server_with(heard.clone(), capabilities, refuse, None, None).await;
            let out = smtp_server(Arc::new(Mutex::new(String::new()))).await;
            let hub = Hub::new(Store::memory());
            sign_in(&a, &hub, "i", fields("imap", port, out))
                .await
                .unwrap();
            let call = Request {
                connector: CONNECTOR.into(),
                method: "PATCH".into(),
                path: "/i/messages/7".into(),
                query: BTreeMap::new(),
                body: Some(json!({"move_to":"Archive"})),
            };
            let error = request(&a, &hub, &call).await.unwrap_err();
            assert!(error.contains(reason), "{error}");
            assert_eq!(move_commands(&heard), expected, "{capabilities} {refuse:?}");
        }
    }
    #[tokio::test]
    async fn a_bot_forwards_a_letter_and_attaches_a_file_by_its_path() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let (port, out) = (imap_server(heard).await, smtp_server(sent.clone()).await);
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex','/');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','send mail','running','k');
             INSERT INTO task_access(task_id,access,connectors,computer_use) VALUES('t','workspace',NULL,0);",
        )
        .unwrap();
        let island = islands::add(&a, &c, "b", "邮箱", Some("mail")).unwrap();
        let a = app(c);
        let hub = &a.connectors;
        sign_in(&a, hub, &island, fields("imap", port, out))
            .await
            .unwrap();
        hub.store
            .update(&key(&island), |e| {
                e.fields.insert("bots".into(), "b".into());
            })
            .unwrap();
        let run = crate::bot_tools::executor(
            a.clone(),
            "b".into(),
            "t".into(),
            crate::runner::Access::Workspace,
            None,
            true,
            None,
        );
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("notes.bin");
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        // Sparse: refused by its length, never read in whole.
        let big = d.path().join("disk.img");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(64 * FILES_LIMIT as u64)
            .unwrap();
        let send = |body: Value| Request {
            connector: CONNECTOR.into(),
            method: "POST".into(),
            path: format!("/{island}/send"),
            query: BTreeMap::new(),
            body: Some(body),
        };
        let letter =
            json!({"to": "boss@example.test", "text": "FYI", "forward": "7", "files": [file]});
        let pending = run(
            "connector_request".into(),
            serde_json::to_value(send(letter.clone())).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(pending["status"], "pending_approval");
        assert!(sent.lock().unwrap().is_empty());
        let actions = approvals::waiting_actions(&a, &a.db.lock().unwrap()).unwrap();
        let [action] = actions.as_slice() else {
            panic!("expected one approval");
        };
        assert_eq!(action["id"], pending["action_id"]);
        assert_eq!(action["request"]["body"], letter);
        let decision =
            serde_json::from_value(json!({"payload_hash": action["payload_hash"]})).unwrap();
        a.shutting_down.store(true, Ordering::SeqCst);
        let Json(done) = approvals::approve(
            State(a.clone()),
            Path(action["id"].as_str().unwrap().into()),
            Json(decision),
        )
        .await
        .unwrap();
        assert_eq!(done["status"], "executed", "{done}");
        assert_eq!(done["result"]["data"]["sent"], true, "{done}");
        let sent = sent.lock().unwrap().clone();
        for said in [
            "Forwarded message",
            "From: =E5=BC=A0=E4=B8=89 <zhang@example.test>",
            "Hello there",
            "filename=\"notes.bin\"",
            "//4A",
        ] {
            assert!(sent.contains(said), "{said} in {sent}");
        }
        assert!(
            sent.contains("Subject: Fwd: =?utf-8?b?5ZGo5oql?="),
            "{sent}"
        );
        for (body, error) in [
            (
                json!({"to": "b@example.test", "files": ["notes.bin"]}),
                "读不到这个文件",
            ),
            (
                json!({"to": "b@example.test", "files": [d.path()]}),
                "读不到这个文件",
            ),
            (json!({"to": "b@example.test", "files": [&big]}), "25 MB"),
        ] {
            let refused = request(&a, hub, &send(body)).await.unwrap_err();
            assert!(refused.contains(error), "{refused}");
        }
        #[cfg(unix)]
        {
            let pipe = d.path().join("pipe");
            assert!(std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success());
            let refused = request(
                &a,
                hub,
                &send(json!({"to": "b@example.test", "files": [&pipe]})),
            )
            .await
            .unwrap_err();
            assert!(refused.contains("读不到这个文件"), "{refused}");
        }
        // A draft with files from this computer waits for the owner, as sending does.
        let mut draft = send(json!({"files": [file]}));
        draft.path = format!("/{island}/drafts");
        assert!(!marks_only(&draft));
        draft.body = Some(json!({"text": "hi"}));
        assert!(marks_only(&draft));
        // The company has mail asked about every time: a new draft waits for the owner too.
    }
    #[tokio::test]
    async fn new_letters_wake_the_mailboxs_assistant_once() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let (port, out) = (imap_server(heard.clone()).await, smtp_server(sent).await);
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/');INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
        let i = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
        let a = app(c);
        let mut box_fields = fields("imap", port, out);
        box_fields.insert("bot".into(), "w".into());
        a.connectors
            .store
            .update(&key(&i), |e| e.fields = box_fields)
            .unwrap();
        let woken = || {
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*),COALESCE(MAX(p.prompt),'') FROM bot_messages m JOIN task_execution_prompts p ON p.task_id=m.task_id WHERE m.bot_id='w' AND m.origin='quiet'",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                )
                .unwrap()
        };
        let watched = || {
            a.connectors
                .store
                .get(&key(&i))
                .unwrap()
                .fields
                .get("watched")
                .cloned()
        };
        let grant = |on| {
            grant_route(
                State(a.clone()),
                Path(("w".into(), i.clone())),
                HeaderMap::new(),
                Json(Grant { on }),
            )
        };
        let _ = grant(false).await.unwrap();
        watch(&a, &i).await.unwrap();
        assert!(heard.lock().unwrap().is_empty());
        assert_eq!(watched(), None);
        assert_eq!(woken().0, 0);
        let _ = grant(true).await.unwrap();
        // The first look marks where the inbox stands; what was there is not news.
        watch(&a, &i).await.unwrap();
        assert_eq!(woken().0, 0);
        assert_eq!(watched().as_deref(), Some("0:7"));
        a.connectors
            .store
            .update(&key(&i), |e| {
                e.fields.insert("watched".into(), "0:3".into());
            })
            .unwrap();
        watch(&a, &i).await.unwrap();
        let (count, content) = woken();
        assert_eq!(count, 1);
        assert!(
            content.contains("张三") && content.contains("id 7"),
            "{content}"
        );
        assert_eq!(watched().as_deref(), Some("0:7"));
        // Letter 7 again is not new; the server answers `8:*` with the last one there is.
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='completed'", [])
            .unwrap();
        watch(&a, &i).await.unwrap();
        assert_eq!(woken().0, 1);
    }
    #[tokio::test]
    async fn new_letters_discard_observations_after_mailbox_changes() {
        let a = crate::solo_app();
        #[derive(Clone, Copy, Debug)]
        enum Change {
            Revoke,
            SwitchAccount,
            ReplaceAssistant,
            AdvanceCursor,
            SignOut,
        }
        for (change, command, expected) in [
            (Change::Revoke, "SELECT", Some("0:3")),
            (Change::Revoke, "UID FETCH", Some("0:3")),
            (Change::SwitchAccount, "UID FETCH", Some("0:3")),
            (Change::ReplaceAssistant, "UID FETCH", Some("0:3")),
            (Change::AdvanceCursor, "UID FETCH", Some("0:11")),
            (Change::SignOut, "UID SEARCH", None),
        ] {
            let pause = Arc::new(ImapPause {
                command,
                reached: Default::default(),
                resume: Default::default(),
            });
            let heard = Arc::new(Mutex::new(Vec::new()));
            let port = imap_server_with(
                heard.clone(),
                "IMAP4rev1 mOvE UIDPLUS",
                None,
                Some(pause.clone()),
                None,
            )
            .await;
            let c = Connection::open_in_memory().unwrap();
            init_db(&c).unwrap();
            c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'),('r','r','codex','/'); INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
            let island = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
            let a = app(c);
            let store = &a.connectors.store;
            let id = key(&island);
            store
                .update(&id, |e| {
                    e.fields = fields("imap", port, 1);
                    e.fields.insert("bot".into(), "w".into());
                    if !matches!(change, Change::SignOut) {
                        e.fields.insert("watched".into(), "0:3".into());
                    }
                })
                .unwrap();
            let update = async {
                pause.reached.notified().await;
                match change {
                    Change::Revoke => {
                        let _ = grant_route(
                            State(a.clone()),
                            Path(("w".into(), island.clone())),
                            HeaderMap::new(),
                            Json(Grant { on: false }),
                        )
                        .await
                        .unwrap();
                    }
                    Change::SwitchAccount => {
                        let mut replacement = fields("imap", port, 1);
                        replacement.insert("address".into(), "other@example.test".into());
                        replacement.insert("watched".into(), "0:3".into());
                        keep(store, &island, replacement, "other@example.test").unwrap();
                    }
                    Change::ReplaceAssistant => store
                        .update(&id, |e| {
                            e.fields.insert("bot".into(), "r".into());
                        })
                        .unwrap(),
                    Change::AdvanceCursor => store
                        .update(&id, |e| {
                            e.fields.insert("watched".into(), "0:11".into());
                        })
                        .unwrap(),
                    Change::SignOut => store.remove(&[&id]).unwrap(),
                }
                pause.resume.notify_one();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(watch(&a, &island), update)
            })
            .await
            .expect("the synthetic IMAP reply should be released");
            result.unwrap();
            if command == "SELECT" {
                assert!(!heard
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|cmd| cmd.starts_with("UID")));
            }
            let queued: i64 =
                a.db.lock()
                    .unwrap()
                    .query_row("SELECT COUNT(*) FROM bot_messages", [], |r| r.get(0))
                    .unwrap();
            assert_eq!(queued, 0, "{change:?}");
            let current = store.get(&id);
            assert_eq!(current.is_some(), expected.is_some(), "{change:?}");
            assert_eq!(
                current
                    .as_ref()
                    .and_then(|e| e.fields.get("watched"))
                    .map(String::as_str),
                expected,
                "{change:?}"
            );
        }
    }
    #[tokio::test]
    async fn new_letters_run_even_when_saving_the_cursor_fails() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let inbox = Arc::new(Mutex::new(ImapInbox {
            validity: 11,
            uids: vec![7],
        }));
        let port = imap_server_with(
            heard.clone(),
            "IMAP4rev1 mOvE UIDPLUS",
            None,
            None,
            Some(inbox.clone()),
        )
        .await;
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute_batch("INSERT INTO bots(id,name,provider,project) VALUES('m','m','codex','/'),('w','w','codex','/'); INSERT INTO bot_metadata(bot_id,is_main) VALUES('m',1);").unwrap();
        let island = islands::add(&a, &c, "m", "邮箱", Some("mail")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        std::fs::create_dir(&vault).unwrap();
        let mut a = app(c);
        a.workspace_root = Arc::new(dir.path().join("workspaces"));
        a.connectors = Arc::new(Hub::new(
            Store::open(vault.join("credentials.json")).unwrap(),
        ));
        let store = &a.connectors.store;
        store
            .update(&key(&island), |e| {
                e.fields = fields("imap", port, 1);
                e.fields.insert("bot".into(), "w".into());
                e.fields.insert("watched".into(), "11:3".into());
            })
            .unwrap();
        let watched = || store.get(&key(&island)).unwrap().fields["watched"].clone();
        let finish_assistant = || async {
            let worker = a
                .worker_handles
                .lock()
                .unwrap()
                .pop()
                .expect("mail task started");
            worker.await.unwrap();
        };
        let prompts = || {
            let c = a.db.lock().unwrap();
            let mut q = c
                .prepare("SELECT p.prompt FROM bot_messages m JOIN task_execution_prompts p ON p.task_id=m.task_id WHERE m.bot_id='w' AND m.origin='quiet' ORDER BY m.rowid")
                .unwrap();
            q.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let saved = dir.path().join("saved");
        std::fs::rename(&vault, &saved).unwrap();
        std::fs::write(&vault, "not a directory").unwrap();
        let error = watch(&a, &island).await.unwrap_err();
        assert_eq!(error, "Cannot create private credentials file");
        assert_eq!(watched(), "11:3");
        finish_assistant().await;
        let first = prompts();
        assert_eq!(first.len(), 1);
        assert!(first[0].contains("（id 7）"), "{first:?}");
        assert_eq!(watch(&a, &island).await, Err(error));
        assert_eq!(watched(), "11:3");
        assert_eq!(prompts(), first);

        inbox.lock().unwrap().uids.push(8);
        heard.lock().unwrap().clear();
        std::fs::remove_file(&vault).unwrap();
        std::fs::rename(&saved, &vault).unwrap();
        watch(&a, &island).await.unwrap();
        finish_assistant().await;
        assert_eq!(watched(), "11:8");
        assert!(heard
            .lock()
            .unwrap()
            .iter()
            .any(|command| command == "UID SEARCH UID 8:* UNSEEN"));
        let retried = prompts();
        assert_eq!(retried.len(), 2);
        assert!(retried[1].contains("（id 8）"), "{retried:?}");
        assert!(!retried[1].contains("（id 7）"), "{retried:?}");
        watch(&a, &island).await.unwrap();
        assert_eq!(prompts(), retried);

        for (validity, new_address, previous_count) in
            [(12, None, 2), (11, Some("other@example.test"), 3)]
        {
            if let Some(address) = new_address {
                let mut replacement = fields("imap", port, 1);
                replacement.insert("address".into(), address.into());
                keep(store, &island, replacement, address).unwrap();
            }
            *inbox.lock().unwrap() = ImapInbox {
                validity,
                uids: vec![3],
            };
            watch(&a, &island).await.unwrap();
            assert_eq!(watched(), format!("{validity}:3"));
            assert_eq!(prompts().len(), previous_count);

            inbox.lock().unwrap().uids.push(4);
            watch(&a, &island).await.unwrap();
            finish_assistant().await;
            assert_eq!(watched(), format!("{validity}:4"));
            let current = prompts();
            assert_eq!(current.len(), previous_count + 1);
            assert!(current[previous_count].contains("（id 4）"), "{current:?}");
        }
    }
    #[tokio::test]
    async fn a_letter_opened_from_its_list_is_fetched_once_with_nothing_selected() {
        let a = crate::solo_app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::new(Mutex::new(String::new()));
        let (port, out) = (imap_server(heard.clone()).await, smtp_server(sent).await);
        let hub = Hub::new(Store::memory());
        sign_in(&a, &hub, "i", fields("imap", port, out))
            .await
            .unwrap();
        let get = |path: &str, folder: Option<&str>| Request {
            connector: CONNECTOR.into(),
            method: "GET".into(),
            path: path.into(),
            query: folder
                .map(|f| ("folder".to_owned(), json!(f)))
                .into_iter()
                .collect(),
            body: None,
        };
        let since = |from: usize| heard.lock().unwrap()[from..].to_vec();
        const FETCH: &str = "UID FETCH 7 (UID BODY[] FLAGS)";
        // The list leaves a session in the inbox: asked whether it lives, then for the letter.
        request(&a, &hub, &get("/i/messages", None)).await.unwrap();
        let from = since(0).len();
        let read = request(&a, &hub, &get("/i/messages/7", None))
            .await
            .unwrap();
        assert_eq!(read["data"]["message_id"], "one@example.test");
        assert_eq!(since(from), ["NOOP", FETCH]);
        // Its page, pictures and attachments come from the letter just read.
        let acct = account(&a, &hub, "i").await.unwrap();
        assert_eq!(
            again(&acct, "INBOX", "7").await.unwrap().as_slice(),
            MAIL.as_bytes()
        );
        assert_eq!(
            attachment(&acct, "INBOX", "7", "0").await.unwrap_err(),
            "没有这个附件"
        );
        assert_eq!(since(from), ["NOOP", FETCH]);
        // Another folder is selected first: a session left in the inbox reads the inbox.
        let from = since(0).len();
        request(&a, &hub, &get("/i/messages/7", Some("Archive")))
            .await
            .unwrap();
        assert_eq!(since(from), ["NOOP", "SELECT \"Archive\"", FETCH]);
        // A letter the waiting session does not give is asked for again the way it always was:
        // one that is not there, and one the server hangs up over.
        for id in ["404", "500"] {
            let from = since(0).len();
            let gone = request(
                &a,
                &hub,
                &get(&format!("/i/messages/{id}"), Some("Archive")),
            )
            .await;
            // Hung up on, it is that or the broken connection, as the race falls.
            assert!(gone.is_err_and(|e| id == "500" || e == "没有这封邮件"));
            let fetch = format!("UID FETCH {id} (UID BODY[] FLAGS)");
            let said = since(from);
            assert_eq!(said[..2], ["NOOP".to_owned(), fetch.clone()], "{said:?}");
            assert_eq!(
                said[said.len() - 2..],
                ["SELECT \"Archive\"".to_owned(), fetch],
                "{said:?}"
            );
        }
    }
    #[test]
    fn only_the_last_few_letters_read_are_kept_and_never_a_huge_one() {
        let mut read = Read::new();
        for n in 0..9 {
            remember(&mut read, n.to_string(), Arc::new(vec![0; 10]));
        }
        let kept: Vec<_> = read.iter().map(|(key, _, _)| key.as_str()).collect();
        assert_eq!(kept, ["1", "2", "3", "4", "5", "6", "7", "8"]);
        // Read again: the newest copy, once.
        remember(&mut read, "3".into(), Arc::new(vec![1; 10]));
        assert_eq!(read.len(), 8);
        assert_eq!(read.back().unwrap().1[0], 1);
        // One too big to keep pushes nothing out; enough smaller ones push out the oldest.
        remember(&mut read, "big".into(), Arc::new(vec![0; READ_BYTES + 1]));
        assert_eq!(read.len(), 8);
        remember(&mut read, "half".into(), Arc::new(vec![0; READ_BYTES / 2]));
        remember(&mut read, "more".into(), Arc::new(vec![0; READ_BYTES / 2]));
        let kept: Vec<_> = read.iter().map(|(key, _, _)| key.as_str()).collect();
        assert_eq!(kept, ["half", "more"]);
        // Entries older than READ_TTL are pruned cleanly.
        let future = Instant::now() + READ_TTL + Duration::from_secs(1);
        prune_read(&mut read, future);
        assert!(read.is_empty());
    }
    #[tokio::test]
    async fn formatting_leaves_as_html_beside_the_words_and_both_are_signed() {
        let mut f = fields("imap", 1, 1);
        f.insert("signature".into(), "Ann <QA>".into());
        let acct = from_fields(&f).unwrap();
        let a = crate::solo_app();
        let body = json!({"to": "z@example.test", "text": "hi", "html": "<p><b>hi</b></p>"});
        let sent = letter(&acct, "INBOX", &body, true, Caller::Owner(&a))
            .await
            .unwrap()
            .formatted();
        let sent = String::from_utf8_lossy(&sent);
        assert!(sent.contains("multipart/alternative"));
        assert!(sent.contains("<p><b>hi</b></p><p>-- <br>Ann &lt;QA&gt;</p>"));
        assert!(sent.contains("hi\r\n\r\n-- \r\nAnn <QA>"));
        let from_bot = letter(&acct, "INBOX", &body, true, Caller::Bot(&a, "b"))
            .await
            .unwrap()
            .formatted();
        assert!(!String::from_utf8_lossy(&from_bot).contains("multipart/alternative"));
        // Plain words stay one plain part.
        let plain = letter(
            &acct,
            "INBOX",
            &json!({"to": "z@example.test", "text": "hi"}),
            false,
            Caller::Owner(&a),
        )
        .await
        .unwrap()
        .formatted();
        assert!(!String::from_utf8_lossy(&plain).contains("multipart"));
    }
    #[tokio::test]
    async fn attached_files_ride_beside_the_words() {
        use base64::Engine;
        let acct = from_fields(&fields("imap", 1, 1)).unwrap();
        let a = crate::solo_app();
        let file = |name: &str, bytes: &[u8]| json!({"name": name, "data": base64::engine::general_purpose::STANDARD.encode(bytes)});
        let body = json!({"to": "z@example.test", "text": "hi", "html": "<p>hi</p>",
            "attachments": [file("报告.pdf", b"%PDF-1"), file("a.bin", b"\xff\xfe\x00")]});
        let sent = letter(&acct, "INBOX", &body, true, Caller::Owner(&a))
            .await
            .unwrap()
            .formatted();
        let sent = String::from_utf8_lossy(&sent);
        assert!(sent.contains("multipart/mixed") && sent.contains("multipart/alternative"));
        assert!(sent.contains("//4A") && sent.contains("a.bin"));
        // A draft keeps them too.
        let draft = json!({"text": "hi", "attachments": [file("a.bin", b"\xff\xfe\x00")]});
        let saved = letter(&acct, "INBOX", &draft, false, Caller::Owner(&a))
            .await
            .unwrap()
            .formatted();
        assert!(String::from_utf8_lossy(&saved).contains("//4A"));
        // Too many, too big, or not base64: refused, nothing half-built.
        let many: Vec<_> = (0..11).map(|n| file(&format!("{n}.txt"), b"x")).collect();
        let big = vec![0u8; FILES_LIMIT / 2 + 1];
        for attachments in [
            json!(many),
            json!([file("a.bin", &big), file("b.bin", &big)]),
            json!([{"name": "a.txt", "data": "not base64!"}]),
            json!([{"name": "", "data": "aGk="}]),
        ] {
            let body = json!({"to": "z@example.test", "text": "hi", "attachments": attachments});
            assert!(letter(&acct, "INBOX", &body, true, Caller::Owner(&a))
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn member_mail_keeps_the_requesting_bots_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory
            .path()
            .canonicalize()
            .unwrap()
            .join("bot-workspaces");
        let projects = [root.join("a"), root.join("b")];
        for project in &projects {
            std::fs::create_dir_all(project).unwrap();
        }
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        for (id, project) in ["a", "b"].into_iter().zip(&projects) {
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
                params![id, project.to_str().unwrap()],
            )
            .unwrap();
        }
        let mut app = app(c);
        app.workspace_root = Arc::new(root);
        let file = projects[0].join("notes.txt");
        std::fs::write(&file, "scoped attachment").unwrap();
        let account = from_fields(&fields("imap", 1, 1)).unwrap();
        let body = json!({"to": "z@example.test", "text": "hi", "files": [file]});
        // The personal workbench still accepts the same ordinary file without a Bot scope.
        assert!(letter(&account, "INBOX", &body, true, Caller::Owner(&app))
            .await
            .is_ok());
    }
    #[tokio::test]
    async fn create_route_caps_mail_islands() {
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('main','Main','claude','')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bot_metadata(bot_id,is_main) VALUES('main',1)",
            [],
        )
        .unwrap();
        let a = app(c);
        for _ in 0..MAX_MAIL_ISLANDS {
            let _ = create_route(State(a.clone())).await.unwrap();
        }
        let err = create_route(State(a.clone())).await.unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    /// Real servers, a wrong password: TLS and both protocols reach the point of being refused.
    #[tokio::test]
    #[ignore]
    async fn real_servers_refuse_a_wrong_password() {
        let mut f = fields("imap", 993, 465);
        f.insert("in_host".into(), "imap.gmail.com".into());
        f.insert("out_host".into(), "smtp.gmail.com".into());
        f.insert("password".into(), "wrong".into());
        let a = from_fields(&f).unwrap();
        assert_eq!(imap(&a).await.unwrap_err(), REFUSED);
        for port in [465, 587] {
            let mut f = f.clone();
            f.insert("out_port".into(), port.to_string());
            let e = smtp(&from_fields(&f).unwrap())
                .unwrap()
                .test_connection()
                .await;
            println!("smtp {port}: {e:?}");
        }
        f.insert("protocol".into(), "pop".into());
        f.insert("in_host".into(), "pop.gmail.com".into());
        f.insert("in_port".into(), "995".into());
        assert!(Pop::open(&from_fields(&f).unwrap()).await.is_err());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

        /// `window(len, from, take)` partitions `0..len` cleanly with no overlaps or gaps,
        /// and `more` is true iff older items (`start > 0`) remain.
        #[test]
        fn mail_window_pagination_partitions_exactly(
            len in 0usize..200usize,
            take in 1usize..50usize,
        ) {
            let mut seen = Vec::new();
            let mut from = 0usize;
            loop {
                let (range, more) = window(len, from, take);
                proptest::prop_assert_eq!(more, range.start > 0);
                proptest::prop_assert!(range.end <= len);
                proptest::prop_assert!(range.len() <= take);
                seen.extend(range.clone());
                if !more {
                    proptest::prop_assert_eq!(range.start, 0);
                    break;
                }
                from += range.len();
            }
            seen.sort_unstable();
            let expected: Vec<usize> = (0..len).collect();
            proptest::prop_assert_eq!(seen, expected);
        }

        /// Formatting display names containing RFC 5322 specials (commas, semicolons,
        /// quotes, angle/square brackets, parentheses, colons, backslashes, dots, `@`) with
        /// `names()` always round-trips through `mailboxes()` to the exact email address.
        #[test]
        fn mail_names_with_special_chars_round_trip_through_mailboxes(
            raw_name in "[A-Za-z0-9 ,;\"<>():\\\\.@\\[\\]_-]{1,24}",
            local in "[a-z][a-z0-9_-]{0,10}",
        ) {
            proptest::prop_assume!(!raw_name.trim().is_empty());
            let addr = format!("{local}@example.com");
            let parsed = mail_parser::Address::List(vec![mail_parser::Addr::new(
                Some(raw_name.as_str()),
                addr.as_str(),
            )]);
            let formatted = names(Some(&parsed)).join(", ");
            let reparsed = mailboxes(&json!(formatted));
            proptest::prop_assert!(
                reparsed.is_ok(),
                "mailboxes() failed to parse formatted sender {formatted:?}: {reparsed:?}"
            );
            let list = reparsed.unwrap();
            proptest::prop_assert_eq!(list.len(), 1);
            proptest::prop_assert_eq!(list[0].email.to_string(), addr);
        }

        /// 7c84a14e: `page()` always places `<base target="_blank">` after `<!DOCTYPE ...>`
        /// regardless of leading whitespace, UTF-8 BOM, or doctype casing.
        #[test]
        fn mail_page_keeps_doctype_before_injected_base_even_with_bom(
            bom in proptest::prelude::any::<bool>(),
            spaces in "[ \t\n]{0,4}",
            upper in proptest::prelude::any::<bool>(),
            body in "[A-Za-z0-9 _-]{1,32}",
        ) {
            let dt = if upper { "<!DOCTYPE html>" } else { "<!doctype html>" };
            let prefix = if bom { "\u{feff}" } else { "" };
            let html_doc = format!("{prefix}{spaces}{dt}<html><body><p>{body}</p></body></html>");
            let raw = format!(
                "From: a@example.com\r\nTo: b@example.com\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html_doc}"
            );
            let out = page(raw.as_bytes()).expect("valid HTML mail must render");
            let dt_pos = out.to_ascii_lowercase().find("<!doctype").expect("doctype present");
            let base_pos = out.find("<base target=\"_blank\">").expect("base tag injected");
            proptest::prop_assert!(
                dt_pos < base_pos,
                "base tag injected before DOCTYPE: {out:?}"
            );
        }

        /// a2acc40f: `whole()` never slices UTF-8 mid-codepoint and sets `truncated`/`html_truncated`
        /// accurately when text/HTML bodies exceed `TEXT_LIMIT`.
        #[test]
        fn mail_whole_truncates_utf8_cleanly_at_text_limit(
            repeat in 1usize..6usize,
            cjk in proptest::prelude::any::<bool>(),
        ) {
            let unit = if cjk { "测试邮件内容" } else { "hello-world-" };
            let chunk_count = (TEXT_LIMIT / unit.len()) + repeat * 10;
            let body = unit.repeat(chunk_count);
            let raw = format!(
                "From: a@example.com\r\nTo: b@example.com\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>{body}</p>"
            );
            let out = whole("1", raw.as_bytes(), Some(true)).expect("valid HTML mail");
            let html_text = out["html_text"].as_str().expect("html_text present");
            proptest::prop_assert!(html_text.len() <= TEXT_LIMIT);
            proptest::prop_assert_eq!(out["html_truncated"].as_bool(), Some(true));
        }
    }
}
