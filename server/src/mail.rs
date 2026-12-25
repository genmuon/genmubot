//! Mailboxes the owner signs into on a mail island. The owner's panel and the bots' `mail`
//! connector both come through `request`, so a bot can do nothing here the panel can't.
use super::*;
use crate::connectors::{Hub, Request};
use crate::credentials::Store;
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

mod compose;
mod mailbox;
mod mime;
mod routes;
mod transport;
mod watcher;

use compose::{draft, outgoing_refused, send, smtp, Caller};
pub use compose::{escape, FILES_LIMIT};
#[cfg(test)]
use compose::{letter, mailboxes};
use mailbox::{
    again, attachment, change, draft_html, find, folders, list, listing, new_sent, picked,
    picked_in, prune_read, read, remove, save, uid, READ,
};
#[cfg(test)]
use mailbox::{
    keep_attachment, named_role, read_key, remember, window, Read, READ_BYTES, READ_TTL,
};
pub(super) use mime::attachment_summary;
use mime::{
    html, mark_pop, matches, names, newest, page, plain, pop_reads, summarize, summarize_fetched,
    summary, utc, whole, IMAP_SUMMARY_QUERY,
};
#[cfg(test)]
pub use routes::request;
pub use routes::{
    accounts, accounts_for_bot, attachment_route, bot_route, changes, create_route, gate,
    login_route, logout_route, mailbox_permitted, marks_only, owner_route, request_for_bot, routes,
    settings_route, Grant, Logout, Setup,
};
use routes::{check, explicit_grantees, keep, mail_exists, mail_html};
#[cfg(test)]
use routes::{grant_route, status, MAX_MAIL_ISLANDS};
pub use transport::prune_idle;
#[cfg(test)]
use transport::Quiet;
use transport::{
    ask, failed, idle_key, imap, left_in, login, note, park, refused, search, Imap, Pop, IDLE,
};
#[cfg(test)]
use watcher::watch;
pub use watcher::{client_mail, current_inbox, spawn_watch, ClientMailSource};
use watcher::{current_inbox_account, watch_fingerprint};

pub const CONNECTOR: &str = "mail";
pub const HINT: &str = "邮箱挂件里登录的邮箱。GET /accounts 列出邮箱；GET /{account}/folders 列出文件夹，role 是 inbox、sent、junk、archive、trash、drafts；GET /{account}/messages（query: folder 默认 INBOX，q 按发件人和主题筛最近 200 封，unseen=1 只要未读，seen=1 只要已读；每次 50 封，more 为 true 时用 skip=已拿到的封数 取更早的）；GET /{account}/messages/{id}?folder= 读全文，Bot 读取保留未读状态；POST /{account}/messages/{id}/attachments/{n}/save?folder= 把第 n 个附件（从 0 数）存进你的工作目录，返回 path，可以直接读，也可以放进 files 发出去；POST /{account}/send（body: to, cc, subject, text, reply_to 是要回复的邮件 id，forward 是要转发的邮件 id（原信和它的附件附在后面，subject 不写就是 Fwd: 原主题），这两封不在 INBOX 时 query 加 folder；files 是要附上的文件在这台电脑上的完整路径列表，加上转发的附件最多 10 个、共 25 MB；签名自动加在末尾；draft 是草稿箱里那一封草稿的 id，发出后移到垃圾箱）；POST /{account}/drafts 存到草稿箱，body 同 send，不用主人批准；draft 是要替换的那一封旧草稿 id，旧的移到垃圾箱（替换要主人批准）；PATCH /{account}/messages/{id}?folder=（body: seen, flagged, move_to 是文件夹 name；id 可以用逗号连多封）；DELETE /{account}/messages/{id}?folder= 移到垃圾箱，已在垃圾箱里就彻底删除；id 也可以用逗号连多封。POP3 邮箱只有 INBOX；Genmubot 会同步已读状态，不能加星或移动。";
const WAIT: Duration = Duration::from_secs(30);
const PAGE: usize = 50;
/// How far back `q` looks. Known limit: filtered here, not by the server's SEARCH, which wants
/// literals for anything but ASCII; a server-side search when 200 is not enough.
const RECENT: usize = 200;
const TEXT_LIMIT: usize = 64 * 1024;
const UNREACHABLE: &str = "连不上邮件服务器，检查网络后再试。服务器地址是自己填的，也核对一下。";
const GONE: &str = "没有这封邮件";
const REFUSED: &str = "邮箱没有接受这个账号、密码或授权码";
const OUTGOING: &str = "发信服务器没有接受这个账号、密码或授权码";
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

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_servers;
#[cfg(all(not(test), feature = "test-support"))]
#[doc(hidden)]
pub use test_servers as tests;

#[cfg(test)]
pub mod tests;
