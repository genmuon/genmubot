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
const GOOGLE_REFUSED: &str = "Gmail 拒绝了这次谷歌登录，到「市场」→「应用」里重新连接 Gmail";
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

const IMAP_SUMMARY_QUERY: &str = "(UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE)])";

fn summarize_fetched(f: &async_imap::types::Fetch) -> (Value, Option<String>) {
    let mut seen = false;
    let mut flagged = false;
    for flag in f.flags() {
        match flag {
            async_imap::types::Flag::Seen => seen = true,
            async_imap::types::Flag::Flagged => flagged = true,
            _ => {}
        }
    }
    let header = MessageParser::default().parse_headers(f.header().unwrap_or_default());
    let single_sender = header.as_ref().and_then(|message| {
        let mut addresses = message.from()?.iter();
        let address = addresses.next().and_then(|from| from.address());
        match (address, addresses.next()) {
            (Some(address), None) => Some(plain(address)),
            _ => None,
        }
    });
    let item = summarize(
        f.uid.unwrap_or_default().to_string(),
        header.as_ref(),
        Some(seen),
        Some(flagged),
    );
    (item, single_sender)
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
            let fetched: Vec<async_imap::types::Fetch> = if seen.is_some() {
                s.uid_fetch(range, IMAP_SUMMARY_QUERY)
                    .await
                    .map_err(failed)?
                    .try_collect()
                    .await
            } else {
                s.fetch(range, IMAP_SUMMARY_QUERY)
                    .await
                    .map_err(failed)?
                    .try_collect()
                    .await
            }
            .map_err(failed)?;
            for f in &fetched {
                items.push(summarize_fetched(f).0);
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
        .uid_fetch(uids(ids)?, IMAP_SUMMARY_QUERY)
        .await
        .map_err(failed)?
        .try_collect()
        .await
        .map_err(failed)?;
    let mut items = Vec::new();
    let mut senders = HashMap::new();
    for f in &fetched {
        let Some(uid) = f.uid else { continue };
        let (item, single_sender) = summarize_fetched(f);
        if let Some(sender) = single_sender {
            senders.insert(uid, sender);
        }
        items.push(item);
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
            Self::Owner(a) => a.hooks.execution().workload_readable(a, path, None),
            Self::Bot(a, _) => self
                .workspace()
                .is_some_and(|root| a.hooks.execution().workload_readable(a, path, Some(root))),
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
                let (access, project) = {
                    let c = a.db.lock().unwrap();
                    let (access, _) = bot_config::run_settings(&c, bot).ok()?;
                    let project = bot_workbench::bot(a, &c, bot)
                        .ok()?
                        .get("project")?
                        .as_str()?
                        .to_owned();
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
        "login_id": get("login_id"),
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
        // A new login can use the same address as a pending deletion.
        e.fields
            .insert("login_id".into(), Uuid::new_v4().to_string());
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
    let provider_hint = fields
        .get("address")
        .or_else(|| fields.get("in_host"))
        .map(|s| {
            let lower = s.to_ascii_lowercase();
            if lower.contains("gmail") || lower.contains("googlemail") {
                "gmail"
            } else if lower.contains("outlook")
                || lower.contains("hotmail")
                || lower.contains("office365")
            {
                "outlook"
            } else if lower.contains("icloud") || lower.contains("me.com") {
                "icloud"
            } else {
                "imap"
            }
        })
        .unwrap_or("imap");
    let address = check(a, &a.connectors, &fields).await.map_err(bad)?;
    // Deleting a widget holds the same lock from checking its login through removing the row.
    let c = a.db.lock().unwrap();
    mail_exists(&c, island)?;
    keep(&a.connectors.store, island, fields, &address).map_err(bad)?;
    c.execute(
        "UPDATE islands SET name=?2 WHERE id=?1",
        params![island, address.chars().take(24).collect::<String>()],
    )?;
    if a.hooks.telemetry().enabled(a) {
        a.hooks.telemetry().track(
            a,
            "connector.connected",
            json!({"category": "mail", "provider": provider_hint}),
        );
    }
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
        .ok_or_else(|| bad("Gmail 没有给出邮箱地址，到「市场」→「应用」里重新连接 Gmail"))?;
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
#[derive(Deserialize)]
pub struct Logout {
    expected: Option<ExpectedLogin>,
}
#[derive(Deserialize)]
struct ExpectedLogin {
    address: String,
    login_id: String,
}
pub async fn logout_route(
    State(a): State<App>,
    Path(island): Path<String>,
    body: Option<Json<Logout>>,
) -> ApiResult {
    let c = a.db.lock().unwrap();
    mail_exists(&c, &island)?;
    let expected = body.and_then(|Json(body)| body.expected);
    let id = key(&island);
    let removed = a
        .connectors
        .store
        .update_entries(&id, |entries| {
            if let Some(login) = expected {
                let Some(entry) = entries.get(&id) else {
                    return Ok(false);
                };
                if !entry.fields.contains_key("password")
                    || entry.fields.get("address") != Some(&login.address)
                    || entry.fields.get("login_id").map_or("", String::as_str) != login.login_id
                {
                    return Ok(false);
                }
            }
            entries.remove(&id);
            Ok(true)
        })
        .map_err(bad)?;
    if !removed {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "邮箱账号已变化，请重新读取后操作。".into(),
        ));
    }
    READ.lock().unwrap().clear();
    IDLE.lock().unwrap().clear();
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
            if !a.accepting_work() || !a.hooks.policy().connector_allowed(&a, CONNECTOR) {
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
    if !a.accepting_work() || !a.hooks.policy().connector_allowed(a, CONNECTOR) {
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
        && a.accepting_work()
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
    a.accepting_work()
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
            if !a.accepting_work()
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
                place_mail_watch_thread(a, &c, island, &binding.bot, request_id, &entry.fields)
                    .map_err(|e| e.to_string())?;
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

fn place_mail_watch_thread(
    a: &App,
    c: &Connection,
    island: &str,
    bot: &str,
    request_id: &str,
    fields: &BTreeMap<String, String>,
) -> rusqlite::Result<()> {
    let Some(task_id): Option<String> = c
        .query_row(
            "SELECT task_id FROM bot_messages WHERE bot_id=?1 AND request_id=?2",
            params![bot, request_id],
            |r| r.get(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    if !crate::bot_workbench::thread_of(c, &task_id)?.is_empty() {
        return Ok(());
    }
    if a.hooks.policy().shared(a) {
        if let Ok(main) = a.hooks.policy().central_main_thread(a, bot) {
            if !main.is_empty() {
                let _ = crate::bot_workbench::threads::place(c, bot, &main, &task_id);
            }
        }
        return Ok(());
    }
    let setting_key = format!("mail_watch_thread:{island}:{bot}");
    let existing: Option<String> = c
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [&setting_key],
            |r| r.get(0),
        )
        .optional()?;
    let tab = match existing.filter(|tab| {
        crate::bot_workbench::threads::owned_open(c, bot, tab).unwrap_or(None) == Some(true)
    }) {
        Some(open_tab) => open_tab,
        None => {
            let new_tab = format!("a-{}", Uuid::new_v4());
            let address = fields.get("address").map(String::as_str).unwrap_or(island);
            let title = crate::bot_workbench::threads::title_from(&format!("收件箱 · {address}"));
            c.execute(
                "INSERT INTO bot_threads(id,bot_id) VALUES(?1,?2)",
                params![new_tab, bot],
            )?;
            c.execute(
                "INSERT INTO thread_meta(thread_id,title) VALUES(?1,?2)",
                params![new_tab, title],
            )?;
            c.execute(
                "INSERT INTO app_settings(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![setting_key, new_tab],
            )?;
            new_tab
        }
    };
    c.execute(
        "INSERT OR IGNORE INTO thread_tasks(task_id,thread_id) VALUES(?1,?2)",
        params![task_id, tab],
    )?;
    Ok(())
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

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_servers;
#[cfg(all(not(test), feature = "test-support"))]
#[doc(hidden)]
pub use test_servers as tests;

#[cfg(test)]
pub mod tests;
