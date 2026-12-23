pub use crate::composition::encode;
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT_COMPOSE_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_compose_revision() -> u64 {
    NEXT_COMPOSE_REVISION.fetch_add(1, Ordering::Relaxed)
}

pub const ROLES: [&str; 6] = ["inbox", "sent", "drafts", "junk", "archive", "trash"];
pub const FILE_LIMIT: usize = 25 * 1024 * 1024;
const MAX_SEARCH_PAGES: usize = 4;
pub const ATTACHMENTS_NEED_UPDATE: &str = "主服务器版本太旧，发不了附件，请先更新它。";
pub const RICH_DRAFT_REQUIRES_UPDATE: &str =
    "当前主服务器不支持富文本邮件。草稿已保留，更新主服务器后再发送或保存。";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct MailStatus {
    pub address: Option<String>,
    #[serde(default, skip_serializing)]
    pub login_id: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub signature: String,
    #[serde(default, skip_serializing)]
    pub rich_text: bool,
    /// The primary takes files with a letter; one from before them would drop them unsaid.
    #[serde(default, skip_serializing)]
    pub attachments: bool,
    pub folders: Option<Vec<String>>,
    /// Folders kept as tabs of their own, by the server's name for each.
    #[serde(default)]
    pub pins: Vec<String>,
    /// The Bots that may use this mailbox; absent on older primary servers.
    #[serde(default)]
    pub bots: Option<Vec<String>>,
    #[serde(default)]
    pub unread_only: bool,
    pub bot: Option<String>,
    #[serde(default)]
    pub google: bool,
    /// Signed in at Microsoft, so a new sign-in goes there too.
    #[serde(default)]
    pub microsoft: bool,
}
impl MailStatus {
    pub(crate) fn allows_bot(&self, id: &str) -> bool {
        self.address.is_some()
            && self.bots.as_ref().map_or_else(
                || self.bot.as_deref() == Some(id),
                |bots| bots.iter().any(|bot| bot == id),
            )
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Folder {
    pub name: String,
    pub label: String,
    pub role: Option<String>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Summary {
    pub id: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub subject: Option<String>,
    pub date: Option<String>,
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Part {
    pub name: String,
    pub size: u64,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Letter {
    pub id: String,
    /// The IMAP inbox generation and account that supplied this letter.
    pub identity: Option<String>,
    pub from: Option<String>,
    pub subject: Option<String>,
    pub date: Option<String>,
    pub seen: Option<bool>,
    #[serde(default)]
    pub flagged: Option<bool>,
    #[serde(default)]
    pub reply_to: String,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub html: bool,
    /// The laid-out letter's words, for a phone that can't show the layout.
    #[serde(default)]
    pub html_text: Option<String>,
    #[serde(default)]
    pub html_truncated: bool,
    /// A draft's own HTML, asked for only when it is read to be written on.
    #[serde(default)]
    pub draft_html: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Part>,
    pub in_reply_to: Option<String>,
    pub message_id: Option<String>,
}
impl Letter {
    /// Without a page, read the words of the letter a page would lay out: the plain part beside it
    /// can be junk (spam pads it to slip past filters).
    pub(crate) fn shown_text(&self, no_page: bool) -> (&str, bool) {
        self.html_text
            .as_deref()
            .filter(|text| no_page && !text.trim().is_empty())
            .map_or((&self.text, self.truncated), |text| {
                (text, self.html_truncated)
            })
    }
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Page {
    #[serde(rename = "messages", default)]
    pub list: Vec<Summary>,
    #[serde(default)]
    pub more: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum Filter {
    #[default]
    All,
    Unread,
    Read,
    Starred,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub session: u32,
    pub island: String,
    pub address: Option<String>,
    pub login_id: String,
    pub folder: String,
    pub revision: u64,
}
impl Scope {
    pub(crate) fn new(session: u32, island: &str, folder: &str, mailbox: Option<&Mailbox>) -> Self {
        let status = mailbox.and_then(|b| b.status.as_ref());
        Self {
            session,
            island: island.to_owned(),
            address: status.and_then(|s| s.address.clone()),
            login_id: status.map(|s| s.login_id.clone()).unwrap_or_default(),
            folder: folder.to_owned(),
            revision: mailbox.map_or(1, |b| b.revision),
        }
    }

    pub fn base(&self) -> Result<String, String> {
        Ok(format!("/mail/{}", encode_id(&self.island)?))
    }
    pub fn approval_path(&self, ids: Option<&str>) -> Result<String, String> {
        let base = self.base()?;
        Ok(if self.address.is_none() {
            format!("{base}/status")
        } else if let Some(ids) = ids {
            format!("{base}/messages{}&ids={}", query(&self.folder), encode(ids))
        } else {
            format!("{base}/folders")
        })
    }
}

pub fn encode_id(id: &str) -> Result<String, String> {
    if id.is_empty()
        || id.len() > 1024
        || matches!(id, "." | "..")
        || id
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ','))
    {
        Err("邮箱或邮件编号无效。".into())
    } else {
        Ok(encode(id))
    }
}
pub fn query(folder: &str) -> String {
    format!("?folder={}", encode(folder))
}
pub fn role_name(role: &str) -> &str {
    match role {
        "inbox" => "收件箱",
        "sent" => "已发送",
        "drafts" => "草稿箱",
        "junk" => "垃圾邮件",
        "archive" => "归档",
        "trash" => "回收站",
        other => other,
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DraftData {
    pub to: String,
    #[serde(default)]
    pub cc: String,
    pub subject: String,
    pub text: String,
    /// The same words with the owner's formatting, when there is any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    pub reply_to: Option<String>,
    /// Original reply headers (to, cc, subject); missing in drafts saved by older clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_headers: Option<[String; 3]>,
    pub draft: Option<String>,
    pub in_reply_to: Option<String>,
    pub folder: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub uncertain: bool,
    /// Files the owner attached, read only when the letter leaves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<OutFile>,
}
/// Store a reference in the device draft. Read the bytes only with the current user's transport.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum AttachmentPath {
    Device(std::path::PathBuf),
    Space { space: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OutFile {
    pub path: AttachmentPath,
    pub name: String,
    pub size: u64,
}
pub struct Compose {
    pub to: TextEdit,
    pub cc: TextEdit,
    pub subject: TextEdit,
    pub text: TextEdit,
    pub show_cc: bool,
    pub folder: String,
    pub reply_to: Option<String>,
    pub reply_headers: Option<[String; 3]>,
    pub draft: Option<String>,
    pub in_reply_to: Option<String>,
    pub account: Option<String>,
    pub revision: u64,
    pub uncertain: bool,
    pub checked_sent: bool,
    pub files: Vec<OutFile>,
}
fn body(data: &DraftData) -> TextEdit {
    match &data.html {
        Some(html) => rich_body(TextEdit::from_html(html)),
        None => TextEdit::new(&data.text),
    }
}
/// What the card's bar formats; anything else pasted in comes out as plain words.
fn rich_body(edit: TextEdit) -> TextEdit {
    edit.rich().allow_marks(marks()).allow_blocks(BLOCKS)
}
pub const BLOCKS: [rune::Block; 3] = [
    rune::Block::Bullet(0),
    rune::Block::Numbered(0),
    rune::Block::Quote,
];
pub fn marks() -> [rune::Mark; 5] {
    [
        rune::Mark::Bold,
        rune::Mark::Italic,
        rune::Mark::Underline,
        rune::Mark::Strike,
        rune::Mark::Link(String::new()),
    ]
}
impl Compose {
    pub fn new(data: DraftData) -> Self {
        Self {
            show_cc: !data.cc.is_empty(),
            to: TextEdit::new(&data.to),
            cc: TextEdit::new(&data.cc),
            subject: TextEdit::new(&data.subject),
            text: body(&data),
            folder: data.folder,
            reply_to: data.reply_to,
            reply_headers: data.reply_headers,
            draft: data.draft,
            in_reply_to: data.in_reply_to,
            account: data.account,
            revision: next_compose_revision(),
            uncertain: data.uncertain,
            checked_sent: false,
            files: data.files,
        }
    }
    pub fn data(&self) -> DraftData {
        DraftData {
            to: self.to.text.clone(),
            cc: self.cc.text.clone(),
            subject: self.subject.text.clone(),
            text: self.text.text.clone(),
            html: self.formatted().then(|| self.text.to_html()),
            reply_to: self.reply_to.clone(),
            reply_headers: self.reply_headers.clone(),
            draft: self.draft.clone(),
            in_reply_to: self.in_reply_to.clone(),
            folder: self.folder.clone(),
            account: self.account.clone(),
            uncertain: self.uncertain,
            files: self.files.clone(),
        }
    }
    pub fn formatted(&self) -> bool {
        !self.text.marks().is_empty()
            || self
                .text
                .blocks()
                .iter()
                .any(|b| *b != rune::Block::Paragraph)
    }
    fn set_rich_text(&mut self, supported: bool) {
        if supported && !self.text.is_rich() {
            self.text = rich_body(std::mem::take(&mut self.text));
        } else if !supported && self.text.is_rich() && !self.formatted() {
            let mut plain = TextEdit::new(&self.text.text);
            plain.set_selection(self.text.anchor, self.text.focus);
            plain.focused = self.text.focused;
            self.text = plain;
        }
    }
    pub fn changed(&mut self) {
        self.revision = next_compose_revision();
        self.checked_sent = false;
    }
    /// Nothing in it that the owner wrote: an answer fills in who it goes to and what about by
    /// itself. One taken from the drafts folder is somebody's writing already, and one that may
    /// have been sent waits to be checked.
    pub fn untouched(&self) -> bool {
        let blank = |edit: &TextEdit| edit.text.trim().is_empty();
        !self.uncertain
            && self.draft.is_none()
            && self.files.is_empty()
            && blank(&self.text)
            && if self.reply_to.is_some() {
                self.reply_headers.as_ref().is_some_and(|original| {
                    [&self.to, &self.cc, &self.subject]
                        .into_iter()
                        .zip(original)
                        .all(|(edit, initial)| &edit.text == initial)
                })
            } else {
                [&self.to, &self.cc, &self.subject].into_iter().all(blank)
            }
    }
}

pub struct LoginForm {
    pub provider: String,
    pub address: TextEdit,
    pub user: TextEdit,
    pub password: TextEdit,
    pub incoming: TextEdit,
    pub outgoing: TextEdit,
}
impl Default for LoginForm {
    fn default() -> Self {
        Self {
            provider: String::new(),
            address: TextEdit::new(""),
            user: TextEdit::new(""),
            password: TextEdit::new("").secure(),
            incoming: TextEdit::new(""),
            outgoing: TextEdit::new(""),
        }
    }
}
pub struct LoginAttempt {
    pub protocol: String,
    pub address: String,
    pub user: String,
    pub incoming: (String, u16),
    pub outgoing: (String, u16),
    password: Vec<u8>,
}
impl Drop for LoginAttempt {
    fn drop(&mut self) {
        self.password.fill(0);
    }
}
impl LoginAttempt {
    pub(crate) fn body(&self) -> Value {
        json!({"protocol":self.protocol,"address":self.address,"user":self.user,"password":String::from_utf8_lossy(&self.password),"in_host":self.incoming.0,"in_port":self.incoming.1.to_string(),"out_host":self.outgoing.0,"out_port":self.outgoing.1.to_string()})
    }
}
impl LoginForm {
    pub fn clear_secret(&mut self) {
        self.password = TextEdit::new("").secure();
    }
    pub fn take_attempt(&mut self) -> Result<LoginAttempt, String> {
        let provider = provider(&self.provider).ok_or("请选择邮箱服务。")?;
        let address = self.address.text.trim().to_string();
        if !address.contains('@') || address.len() > 320 || address.contains(['\r', '\n']) {
            return Err("邮箱地址不对。".into());
        }
        let parse = |given: &str, default: u16| -> Result<(String, u16), String> {
            let text = given.trim();
            let (host, port) = text
                .rsplit_once(':')
                .map_or((text, default.to_string()), |(h, p)| (h, p.to_string()));
            let port = port
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("服务器端口无效。")?;
            if host.is_empty()
                || host.len() > 253
                || host.contains(['/', '\\', '@', '\r', '\n', ' '])
            {
                return Err("服务器地址无效。".into());
            }
            Ok((host.into(), port))
        };
        let incoming = parse(
            if provider.incoming.is_empty() {
                &self.incoming.text
            } else {
                provider.incoming
            },
            if provider.id == "pop" { 995 } else { 993 },
        )?;
        let outgoing = parse(
            if provider.outgoing.is_empty() {
                &self.outgoing.text
            } else {
                provider.outgoing
            },
            465,
        )?;
        if self.password.text.is_empty() || self.password.text.len() > 4096 {
            return Err("请输入邮箱密码或授权码。".into());
        }
        let secret = std::mem::take(&mut self.password.text).into_bytes();
        self.clear_secret();
        Ok(LoginAttempt {
            protocol: if provider.id == "pop" { "pop" } else { "imap" }.into(),
            address: address.clone(),
            user: if self.user.text.trim().is_empty() {
                address
            } else {
                self.user.text.trim().into()
            },
            incoming,
            outgoing,
            password: secret,
        })
    }
}
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub incoming: &'static str,
    pub outgoing: &'static str,
    pub secret: &'static str,
    pub help: &'static str,
    pub help_label: &'static str,
}
macro_rules! providers {
    ($(($id:literal, $name:literal, $in:literal, $out:literal, $sec:literal $(, $help:literal $(, $label:literal)?)?)),* $(,)?) => {[
        $(Provider {
            id: $id, name: $name, incoming: $in, outgoing: $out, secret: $sec,
            help: providers!(@h $($help)?),
            help_label: providers!(@l $($help $(, $label)?)?),
        }),*
    ]};
    (@h) => { "" };
    (@h $h:literal) => { $h };
    (@l) => { "" };
    (@l $h:literal) => { "生成应用密码或授权码" };
    (@l $h:literal, $l:literal) => { $l };
}
// Outlook takes no password from another app: the owner signs in at Microsoft in the browser.
pub const PROVIDERS: [Provider; 11] = providers![
    (
        "gmail",
        "Gmail",
        "imap.gmail.com:993",
        "smtp.gmail.com:465",
        "应用专用密码",
        "https://myaccount.google.com/apppasswords"
    ),
    (
        "outlook",
        "Outlook",
        "outlook.office365.com:993",
        "smtp-mail.outlook.com:587",
        ""
    ),
    (
        "icloud",
        "iCloud",
        "imap.mail.me.com:993",
        "smtp.mail.me.com:587",
        "App 专用密码",
        "https://account.apple.com/account/manage"
    ),
    (
        "yahoo",
        "Yahoo",
        "imap.mail.yahoo.com:993",
        "smtp.mail.yahoo.com:465",
        "应用专用密码",
        "https://login.yahoo.com/account/security"
    ),
    (
        "yahoojp",
        "Yahoo! JAPAN",
        "imap.mail.yahoo.co.jp:993",
        "smtp.mail.yahoo.co.jp:465",
        "Yahoo! JAPAN ID 密码",
        "https://support.yahoo-net.jp/PccMail/s/article/H000007321",
        "先开启 IMAP 访问"
    ),
    (
        "qq",
        "QQ 邮箱",
        "imap.qq.com:993",
        "smtp.qq.com:465",
        "授权码",
        "https://wx.mail.qq.com/"
    ),
    (
        "163",
        "网易 163",
        "imap.163.com:993",
        "smtp.163.com:465",
        "授权码",
        "https://mail.163.com/"
    ),
    (
        "126",
        "网易 126",
        "imap.126.com:993",
        "smtp.126.com:465",
        "授权码",
        "https://mail.126.com/"
    ),
    (
        "aliyun",
        "阿里邮箱",
        "imap.aliyun.com:993",
        "smtp.aliyun.com:465",
        "密码"
    ),
    ("imap", "其他 IMAP", "", "", "密码"),
    ("pop", "其他 POP3", "", "", "密码"),
];
pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailRef {
    pub island: String,
    pub folder: String,
    pub id: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatTarget {
    pub session: u32,
    pub bot: String,
    pub thread: Option<String>,
    pub key: String,
    pub room: usize,
}
#[derive(Clone)]
pub struct Transfer {
    pub reference: MailRef,
    pub target: ChatTarget,
    pub request_ids: Vec<String>,
    pub account: Option<String>,
}

impl Transfer {
    pub fn matches(&self, scope: &Scope, target: &ChatTarget) -> bool {
        scope.island == self.reference.island
            && scope.folder == self.reference.folder
            && scope.address == self.account
            && target.session == self.target.session
            && target.bot == self.target.bot
            && target.thread == self.target.thread
            && target.key == self.target.key
    }
}

pub struct DeleteIntent {
    pub(crate) scope: Scope,
    pub ids: Vec<String>,
    pub subjects: Vec<String>,
    pub permanent: bool,
    pub(crate) snapshots: Vec<Summary>,
    pub(crate) confirmed: bool,
}
pub enum Confirmation {
    Delete(DeleteIntent),
    Logout(Scope),
    DeleteMailbox(Scope),
    MakeBot(Scope),
    DiscardDraft(String),
}
/// Carried only by the read that was clicked. Never a recipient, a send instruction,
/// or a pending flag that could apply to an unrelated letter.
pub struct CardRead {
    pub owner: String,
    pub proposal: Option<String>,
}
pub enum MailAction {
    CreateMailbox {
        settings: bool,
    },
    ReadStatus(Scope),
    ReadAssistant(Scope),
    ReadApproval {
        scope: Scope,
        ids: Option<String>,
    },
    Refresh {
        scope: Scope,
        q: String,
        filter: Option<Filter>,
        loaded: usize,
    },
    List {
        scope: Scope,
        q: String,
        filter: Filter,
        skip: usize,
    },
    Letter {
        scope: Scope,
        id: String,
        /// From the drafts folder: its formatting comes along, to write on.
        draft: bool,
        card: Option<CardRead>,
    },
    Login {
        scope: Scope,
        attempt: LoginAttempt,
    },
    Google(Scope),
    /// Opens Microsoft's sign-in for this address in the browser.
    Microsoft {
        scope: Scope,
        address: String,
    },
    /// Asks whether the sign-in the browser is on has come back.
    MicrosoftWait {
        scope: Scope,
        state: String,
    },
    Mark {
        scope: Scope,
        ids: Vec<String>,
        seen: Option<bool>,
        flagged: Option<bool>,
    },
    Move {
        scope: Scope,
        ids: Vec<String>,
        to: String,
    },
    Delete(DeleteIntent),
    Send {
        scope: Scope,
        draft: DraftData,
        revision: u64,
    },
    SaveDraft {
        scope: Scope,
        draft: DraftData,
        revision: u64,
    },
    Settings {
        scope: Scope,
        settings: Value,
    },
    Logout(Scope),
    DeleteMailbox(Scope),
    MakeBot(Scope),
    Grant {
        scope: Scope,
        bot: String,
        on: bool,
    },
    SaveAttachment {
        scope: Scope,
        id: String,
        index: usize,
    },
    ToChat {
        scope: Scope,
        transfer: Transfer,
    },
}
impl MailAction {
    pub fn scope(&self) -> Option<&Scope> {
        match self {
            Self::CreateMailbox { .. } => None,
            Self::ReadStatus(s)
            | Self::ReadAssistant(s)
            | Self::Google(s)
            | Self::Logout(s)
            | Self::DeleteMailbox(s)
            | Self::MakeBot(s) => Some(s),
            Self::Delete(i) => Some(&i.scope),
            Self::ReadApproval { scope, .. }
            | Self::Refresh { scope, .. }
            | Self::List { scope, .. }
            | Self::Letter { scope, .. }
            | Self::Login { scope, .. }
            | Self::Microsoft { scope, .. }
            | Self::MicrosoftWait { scope, .. }
            | Self::Mark { scope, .. }
            | Self::Move { scope, .. }
            | Self::Send { scope, .. }
            | Self::SaveDraft { scope, .. }
            | Self::Settings { scope, .. }
            | Self::Grant { scope, .. }
            | Self::SaveAttachment { scope, .. }
            | Self::ToChat { scope, .. } => Some(scope),
        }
    }
    pub fn mutation(&self) -> bool {
        !matches!(
            self,
            Self::ReadStatus(_)
                | Self::ReadAssistant(_)
                | Self::ReadApproval { .. }
                | Self::Refresh { .. }
                | Self::List { .. }
                | Self::Letter { .. }
        )
    }
}
pub enum MailEffect {
    Islands(Vec<Value>),
    OpenMailbox(String),
    Bot(Value),
    /// Open this bot's chat, as the web's `onBot`.
    SelectBot(String),
    /// A new letter read finished in this mailbox.
    Opened(String),
    ChatAttachments {
        island: String,
        target: ChatTarget,
        files: Vec<Value>,
        warning: Option<String>,
    },
}
pub enum Outcome {
    Status(MailStatus),
    Approval {
        path: String,
        value: Value,
    },
    Refreshed {
        status: MailStatus,
        folders: Vec<Folder>,
        page: Option<Page>,
        folder: String,
        filter: Filter,
    },
    Listed {
        key: String,
        page: Page,
        skip: usize,
    },
    Read(Letter, Option<CardRead>),
    Islands(Vec<Value>),
    /// Microsoft's sign-in page for the owner's browser, and the attempt it belongs to.
    Authorization {
        url: url::Url,
        state: String,
        address: String,
    },
    /// The browser has not come back yet.
    Pending,
    Changed {
        ids: Vec<String>,
        seen: Option<bool>,
        flagged: Option<bool>,
        removed: bool,
    },
    Sent {
        revision: u64,
        warning: Option<String>,
    },
    DraftSaved {
        revision: u64,
        warning: Option<String>,
    },
    /// Attachment preparation failed before the outgoing request was made.
    DraftNotSubmitted {
        revision: u64,
        was_uncertain: bool,
        error: String,
    },
    DraftFormatUnavailable {
        revision: u64,
        was_uncertain: bool,
    },
    Settings(MailStatus),
    LoggedOut(Vec<Value>),
    Bot(Value),
    Grants {
        bot: String,
        boxes: Value,
    },
    SavedAttachment(String),
    Transferred {
        target: ChatTarget,
        files: Vec<Value>,
        warning: Option<String>,
        retry: bool,
    },
}

pub struct Mailbox {
    /// A restored cache is visible immediately, but still needs its first live refresh.
    pub needs_refresh: bool,
    pub status: Option<MailStatus>,
    pub folders: Vec<Folder>,
    pub folder: String,
    pub filter: Filter,
    pub query: String,
    pub search: TextEdit,
    pub pages: HashMap<String, Page>,
    pub recent_search_keys: VecDeque<String>,
    /// Pending and completed approval header reads belong to this mailbox scope.
    pub approval_reads: HashMap<String, (Scope, Option<Value>)>,
    pub letter: Option<Letter>,
    pub selected: BTreeSet<String>,
    pub selecting: bool,
    pub revision: u64,
    /// Invalidates only the virtual list key order, never hashes all message text.
    pub list_revision: u64,
    pub name: TextEdit,
    pub signature: TextEdit,
    pub setting_roles: Vec<String>,
    pub unread_only: bool,
    pub relogin: bool,
    pub filter_override: bool,
    pub show_quote: bool,
    /// The backend's count of changes to this mailbox, as the widget list last had it.
    pub changes: Option<u64>,
    /// The provider may change flags outside this Genmubot server.
    pub last_list: Option<Instant>,
    /// Changed from another device since the list was last read whole.
    pub behind: bool,
    /// Widget-list rounds to sit out before asking again, after a read that failed.
    pub retry_in: u8,
}
impl Default for Mailbox {
    fn default() -> Self {
        Self {
            changes: None,
            last_list: None,
            behind: false,
            retry_in: 0,
            needs_refresh: false,
            status: None,
            folders: vec![],
            folder: "INBOX".into(),
            filter: Filter::All,
            query: String::new(),
            search: TextEdit::new(""),
            pages: HashMap::new(),
            recent_search_keys: VecDeque::new(),
            approval_reads: HashMap::new(),
            letter: None,
            selected: BTreeSet::new(),
            selecting: false,
            revision: 1,
            list_revision: 1,
            name: TextEdit::new(""),
            signature: TextEdit::new(""),
            setting_roles: ROLES.iter().map(|s| s.to_string()).collect(),
            unread_only: false,
            relogin: false,
            filter_override: false,
            show_quote: false,
        }
    }
}
impl Mailbox {
    pub fn supports_attachments(&self) -> bool {
        !self.needs_refresh && self.status.as_ref().is_some_and(|s| s.attachments)
    }
    pub fn supports_rich_text(&self) -> bool {
        !self.needs_refresh && self.status.as_ref().is_some_and(|s| s.rich_text)
    }
    pub fn key(&self) -> String {
        self.page_key(self.filter, &self.query)
    }
    pub(crate) fn page_key(&self, filter: Filter, query: &str) -> String {
        Self::list_key(&self.folder, filter, query)
    }
    pub(crate) fn list_key(folder: &str, filter: Filter, query: &str) -> String {
        // Starred filters the folder's loaded list client-side so pagination offsets stay exact.
        let wire = match filter {
            Filter::Starred => Filter::All,
            other => other,
        };
        format!("{folder}\0{wire:?}\0{query}")
    }
    pub fn page(&self) -> Option<&Page> {
        self.pages.get(&self.key())
    }
    pub(super) fn prune_search_pages(&mut self) {
        if !self.query.is_empty() {
            let active = self.key();
            self.recent_search_keys.retain(|k| k != &active);
            self.recent_search_keys.push_back(active);
        }
        while self.recent_search_keys.len() > MAX_SEARCH_PAGES {
            if let Some(old) = self.recent_search_keys.pop_front() {
                self.pages.remove(&old);
            }
        }
        let mut extra_search_keys: Vec<String> = self
            .pages
            .keys()
            .filter(|key| {
                key.splitn(3, '\0').nth(2).is_some_and(|q| !q.is_empty())
                    && !self.recent_search_keys.contains(*key)
            })
            .cloned()
            .collect();
        extra_search_keys.sort();
        let budget = MAX_SEARCH_PAGES.saturating_sub(self.recent_search_keys.len());
        if extra_search_keys.len() > budget {
            for key in &extra_search_keys[..extra_search_keys.len() - budget] {
                self.pages.remove(key);
            }
        }
    }
    pub fn is_flagged(&self, id: &str) -> bool {
        if let Some(flagged) = self
            .letter
            .as_ref()
            .filter(|l| l.id == id)
            .and_then(|l| l.flagged)
        {
            return flagged;
        }
        if let Some(flagged) = self
            .page()
            .and_then(|page| page.list.iter().find(|row| row.id == id))
            .and_then(|row| row.flagged)
        {
            return flagged;
        }
        self.pages
            .iter()
            .filter(|(key, _)| key.split('\0').next() == Some(self.folder.as_str()))
            .find_map(|(_, page)| {
                page.list
                    .iter()
                    .find(|row| row.id == id)
                    .and_then(|row| row.flagged)
            })
            .unwrap_or(false)
    }
    pub fn unread_count(&self) -> usize {
        let inbox = self.named("inbox").unwrap_or("INBOX");
        let count_unseen = |page: &Page| page.list.iter().filter(|m| m.seen == Some(false)).count();
        if let Some(page) = self.pages.get(&format!("{inbox}\0All\0")) {
            return count_unseen(page);
        }
        if let Some(page) = self.pages.get(&format!("{inbox}\0Unread\0")) {
            return page.list.iter().filter(|m| m.seen != Some(true)).count();
        }
        self.page().map_or(0, count_unseen)
    }
    pub(super) fn update_rows(
        &mut self,
        folder: &str,
        ids: &[String],
        seen: Option<bool>,
        flagged: Option<bool>,
        removed: bool,
    ) {
        for (key, page) in &mut self.pages {
            let mut parts = key.splitn(3, '\0');
            if parts.next() != Some(folder) {
                continue;
            }
            let filter = parts.next();
            page.list.retain_mut(|row| {
                if !ids.contains(&row.id) {
                    return true;
                }
                if let Some(on) = seen {
                    row.seen = Some(on);
                }
                if let Some(on) = flagged {
                    row.flagged = Some(on);
                }
                !removed
                    && !matches!(
                        (filter, seen),
                        (Some("Unread"), Some(true)) | (Some("Read"), Some(false))
                    )
            });
        }
        self.list_revision = self.list_revision.wrapping_add(1);
    }
    pub fn named(&self, role: &str) -> Option<&str> {
        self.folders
            .iter()
            .find(|f| f.role.as_deref() == Some(role))
            .map(|f| f.name.as_str())
    }
    pub fn role(&self) -> Option<&str> {
        self.folders
            .iter()
            .find(|f| f.name == self.folder)
            .and_then(|f| f.role.as_deref())
    }
    pub fn pop(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.protocol == "pop")
    }
    pub fn permanent_delete(&self) -> bool {
        self.pop() || self.role() == Some("trash") || self.named("trash").is_none()
    }
}

/// A sign-in at Microsoft that is open in the owner's browser.
pub struct MicrosoftWait {
    pub(crate) scope: Scope,
    pub url: url::Url,
    pub(crate) state: String,
    pub address: String,
    /// When the server is next asked whether the browser came back.
    pub(crate) next: std::time::Instant,
}

#[derive(Default)]
pub struct MailUi {
    pub login: LoginForm,
    pub microsoft: Option<MicrosoftWait>,
    pub writing: bool,
    pub settings: bool,
    pub settings_page: bool,
    pub confirmation: Option<Confirmation>,
    pub question_from_header: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// The notice on screen and when it goes: a confirmation shows for three seconds.
    pub notice_shown: Option<(String, std::time::Instant)>,
    /// The switches for who may use the mailbox are unfolded.
    pub grants_open: bool,
    pub transfer_retry: Option<Transfer>,
    /// Session-only correspondence between the original letter and its .eml
    /// attachment. Subject lines are neither unique nor stable identifiers.
    pub recent_exports: VecDeque<(MailRef, Option<String>, String)>,
    pub transfer_needs_retry: bool,
    pub transfer_reconcile_requested: bool,
    pub scratch: TextEdit,
    pub row_rects: HashMap<String, [f32; 4]>,
    pub dragging: Option<MailRef>,
    /// Where the carried letter's chip is (window points) and the subject it shows.
    pub drag_chip: Option<([f32; 2], String)>,
    pub folder_drag: Option<([f32; 2], String)>,
    /// Where the row of folder tabs was drawn, which takes a carried folder.
    pub tabs_rect: Option<[f32; 4]>,
    /// The mailbox just signed in: once its status names the address, ask to make its
    /// assistant, as the web does after a sign-in.
    pub offer_bot: Option<String>,
    /// The key of the draft's foot under the pointer: it opens out into words, the rest are
    /// glyphs. None is Send.
    pub foot_hover: Option<&'static str>,
}

impl MailUi {
    pub fn has_active_preedit(&self) -> bool {
        self.scratch.preedit().is_some()
            || self.login.address.preedit().is_some()
            || self.login.user.preedit().is_some()
            || self.login.password.preedit().is_some()
            || self.login.incoming.preedit().is_some()
            || self.login.outgoing.preedit().is_some()
    }
}

pub struct MailState {
    pub current: Option<String>,
    /// The mailbox whose letter or draft the card shows. Another pane's list may take
    /// `current` behind it; the card's own keys bind this one again.
    pub card: Option<String>,
    /// Per-mailbox transient UI state, indexed directly by `island_id` without swapping on focus.
    pub uis: HashMap<String, MailUi>,
    /// Fallback UI state when no mailbox is selected (`current == None`).
    pub unbound_ui: MailUi,
    pub boxes: HashMap<String, Mailbox>,
    pub drafts: HashMap<String, Compose>,
    pub actions: VecDeque<MailAction>,
    pub effects: VecDeque<MailEffect>,
    pub busy: bool,
    pub session: Option<u32>,
    /// Only this dispatched status read may navigate to the requested assistant.
    pub(crate) open_assistant: Option<u64>,
    pub(crate) next_job: u64,
    pub(crate) in_flight: Option<u64>,
    pub(crate) in_flight_owner: Option<String>,
    pub(crate) in_flight_draft: Option<(String, u64)>,
    /// A request without a verified account binding can only trigger a refresh.
    pub(crate) awaiting: HashMap<String, Option<Scope>>,
    #[cfg(test)]
    pub(crate) export_cache_calls: std::cell::Cell<usize>,
}
impl Default for MailState {
    fn default() -> Self {
        Self {
            current: None,
            card: None,
            uis: HashMap::new(),
            unbound_ui: MailUi::default(),
            boxes: HashMap::new(),
            drafts: HashMap::new(),
            actions: VecDeque::new(),
            effects: VecDeque::new(),
            busy: false,
            session: None,
            open_assistant: None,
            next_job: 1,
            in_flight: None,
            in_flight_owner: None,
            in_flight_draft: None,
            awaiting: Default::default(),
            #[cfg(test)]
            export_cache_calls: std::cell::Cell::new(0),
        }
    }
}
impl std::ops::Deref for MailState {
    type Target = MailUi;
    fn deref(&self) -> &MailUi {
        self.current_ui()
    }
}
impl std::ops::DerefMut for MailState {
    fn deref_mut(&mut self) -> &mut MailUi {
        self.current_ui_mut()
    }
}
impl MailState {
    pub fn current_ui(&self) -> &MailUi {
        self.current
            .as_deref()
            .and_then(|id| self.uis.get(id))
            .unwrap_or(&self.unbound_ui)
    }
    pub fn current_ui_mut(&mut self) -> &mut MailUi {
        match self.current.as_deref() {
            Some(id) => self.uis.entry(id.to_owned()).or_default(),
            None => &mut self.unbound_ui,
        }
    }
    pub fn ui_for(&self, id: &str) -> Option<&MailUi> {
        self.uis
            .get(id)
            .or_else(|| (self.current.as_deref() == Some(id)).then_some(&self.unbound_ui))
    }
    pub fn ui_mut(&mut self, id: &str) -> &mut MailUi {
        self.uis.entry(id.to_owned()).or_default()
    }
    pub fn all_uis(&self) -> impl Iterator<Item = &MailUi> {
        std::iter::once(&self.unbound_ui).chain(self.uis.values())
    }
    pub fn all_uis_mut(&mut self) -> impl Iterator<Item = &mut MailUi> {
        std::iter::once(&mut self.unbound_ui).chain(self.uis.values_mut())
    }
    /// Clears each docked mailbox's notice three seconds after it appeared. Returns whether
    /// any cleared and when the next one is due.
    pub fn expire_notice(&mut self) -> (bool, Option<std::time::Duration>) {
        let now = std::time::Instant::now();
        let mut cleared = false;
        let mut next: Option<std::time::Duration> = None;
        for ui in self.all_uis_mut() {
            let Some(notice) = ui.notice.clone() else {
                ui.notice_shown = None;
                continue;
            };
            let until = match &ui.notice_shown {
                Some((shown, until)) if *shown == notice => *until,
                _ => {
                    let until = now + std::time::Duration::from_secs(3);
                    ui.notice_shown = Some((notice, until));
                    until
                }
            };
            if now >= until {
                ui.notice = None;
                ui.notice_shown = None;
                cleared = true;
            } else {
                next = Some(next.map_or(until - now, |next| next.min(until - now)));
            }
        }
        (cleared, next)
    }
    /// Keep display caches across reconnects while invalidating old reads and selections.
    pub fn set_session(&mut self, session: u32) -> bool {
        if self.session == Some(session) {
            return false;
        }
        self.clear_transient();
        self.session = Some(session);
        for mailbox in self.boxes.values_mut() {
            mailbox.needs_refresh = true;
            mailbox.letter = None;
            mailbox.selected.clear();
            mailbox.selecting = false;
            mailbox.revision = mailbox.revision.wrapping_add(1);
        }
        self.sync_compose_format();
        true
    }
    pub fn activate(&mut self, id: Option<String>) {
        if let Some(ref id) = id {
            self.uis.entry(id.clone()).or_default();
        }
        self.current = id;
    }
    pub fn with_active<R>(&mut self, id: Option<String>, f: impl FnOnce(&mut Self) -> R) -> R {
        let previous = std::mem::replace(&mut self.current, id);
        let result = f(self);
        self.current = previous;
        result
    }
    pub fn refresh_for(&mut self, id: &str) {
        self.with_active(Some(id.to_owned()), Self::refresh);
    }
    pub fn open_for(&mut self, id: &str) {
        let owned = id.to_owned();
        self.with_active(Some(owned.clone()), |mail| mail.open(owned));
    }
    /// Any mailbox's confirmation: the dialog sits over the whole window, so every mail HTML view hides.
    pub fn confirming(&self) -> bool {
        self.all_uis().any(|ui| ui.confirmation.is_some())
    }
    pub fn busy_for(&self, id: &str) -> bool {
        (self.in_flight.is_some() && self.in_flight_owner.as_deref() == Some(id))
            || self
                .actions
                .iter()
                .any(|action| action.scope().is_some_and(|scope| scope.island == id))
    }
    /// The letter being written is on its way out or into the drafts folder.
    pub fn draft_leaving(&self, id: &str) -> bool {
        self.in_flight_draft
            .as_ref()
            .is_some_and(|(owner, _)| owner == id) || self.actions.iter().any(|action| {
            matches!(action, MailAction::Send { scope, .. } | MailAction::SaveDraft { scope, .. }
                    if scope.island == id)
        })
    }
    pub fn owner_busy(&self) -> bool {
        self.current.as_deref().is_some_and(|id| self.busy_for(id))
    }

    pub fn mailbox(&self) -> Option<&Mailbox> {
        self.current.as_ref().and_then(|id| self.boxes.get(id))
    }
    pub fn mailbox_mut(&mut self) -> Option<&mut Mailbox> {
        self.current.as_ref().and_then(|id| self.boxes.get_mut(id))
    }
    pub fn compose(&self) -> Option<&Compose> {
        self.current.as_ref().and_then(|id| self.drafts.get(id))
    }
    pub fn compose_mut(&mut self) -> Option<&mut Compose> {
        self.current.as_ref().and_then(|id| self.drafts.get_mut(id))
    }
    pub(crate) fn sync_compose_format(&mut self) {
        let supported = self.mailbox().is_some_and(Mailbox::supports_rich_text);
        if let Some(draft) = self.compose_mut() {
            draft.set_rich_text(supported);
        }
    }
    /// Files dropped on the card or picked with the paperclip join the open draft: ten at
    /// most and 25 MB together, as the mail server takes them.
    pub fn attach(&mut self, paths: Vec<std::path::PathBuf>) {
        self.attach_files(paths.into_iter().map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            let meta = std::fs::metadata(&path)
                .ok()
                .filter(|meta| meta.is_file())?;
            Some(OutFile {
                path: AttachmentPath::Device(path),
                name,
                size: meta.len(),
            })
        }));
    }

    pub(crate) fn attach_space_file(&mut self, space: String, name: String, size: u64) {
        self.attach_files([Some(OutFile {
            path: AttachmentPath::Space { space },
            name,
            size,
        })]);
    }

    fn attach_files(&mut self, files: impl IntoIterator<Item = Option<OutFile>>) {
        use crate::attachments::{MAX_DRAFT_FILES, MAX_FILE_BYTES};
        // Only a draft being written, not one left behind a letter or already on its way.
        if !self.writing || self.busy || self.session.is_none() {
            return;
        }
        if !self.mailbox().is_some_and(Mailbox::supports_attachments) {
            self.error = Some(ATTACHMENTS_NEED_UPDATE.into());
            return;
        }
        let Some(d) = self.compose_mut() else {
            return;
        };
        let mut refused = None;
        for file in files {
            let Some(file) = file else {
                refused = Some("只能添加文件，不能添加文件夹。");
                continue;
            };
            if d.files.iter().any(|other| other.path == file.path) {
                continue;
            }
            if d.files.len() >= MAX_DRAFT_FILES {
                refused = Some("附件最多 10 个。");
                break;
            }
            let total = d
                .files
                .iter()
                .fold(file.size, |size, f| size.saturating_add(f.size));
            if total > MAX_FILE_BYTES as u64 {
                refused = Some("附件加起来不能超过 25 MB。");
                continue;
            }
            d.files.push(file);
            d.changed();
        }
        if let Some(refused) = refused {
            self.error = Some(refused.into());
        }
    }
    /// Out of the draft. One with nothing written in it is not one to come back to: kept, it
    /// would turn every letter's Reply into Resume draft.
    pub fn leave_draft(&mut self) {
        if self.writing
            && self.compose().is_some_and(Compose::untouched)
            && let Some(id) = self.current.clone()
        {
            self.drafts.remove(&id);
        }
        self.writing = false;
    }
    pub fn scope(&self) -> Option<Scope> {
        self.scope_for(self.current.as_deref()?)
    }
    pub(crate) fn scope_for(&self, island: &str) -> Option<Scope> {
        let b = self.boxes.get(island)?;
        Some(Scope::new(self.session?, island, &b.folder, Some(b)))
    }
    // A saved filter must not navigate the visible mailbox. Only use another
    // folder from the current account's own directory, with the same revision.
    pub(crate) fn folder_scope(&self, island: &str, folder: &str) -> Option<Scope> {
        let mut scope = self.scope_for(island)?;
        if scope.folder != folder {
            if !self.matches_account(&scope)
                || !self
                    .boxes
                    .get(island)?
                    .folders
                    .iter()
                    .any(|f| f.name == folder)
            {
                return None;
            }
            scope.folder = folder.to_owned();
        }
        Some(scope)
    }

    pub(crate) fn matches_account(&self, scope: &Scope) -> bool {
        self.session == Some(scope.session)
            && scope.address.is_some()
            && self.boxes.get(&scope.island).is_some_and(|b| {
                !b.needs_refresh
                    && !b.relogin
                    && b.status.as_ref().and_then(|s| s.address.as_ref()) == scope.address.as_ref()
            })
    }
    pub(super) fn forget_bot_binding(&mut self, island: &str) {
        for binding in self.awaiting.values_mut() {
            if binding.as_ref().is_some_and(|scope| scope.island == island) {
                *binding = None;
            }
        }
    }
    pub fn enqueue(&mut self, action: MailAction) {
        if self.actions.len() >= 8 {
            self.error = Some("邮箱请求过于频繁，请等待当前操作完成。".into());
            return;
        }
        if matches!(action, MailAction::ReadAssistant(_)) {
            self.cancel_assistant();
        }
        self.actions.push_back(action);
        self.busy = true;
        self.error = None;
        self.notice = None;
    }
    pub fn read_approval(&mut self, mut scope: Scope, ids: Option<String>) {
        if self.session != Some(scope.session) || self.actions.len() >= 8 {
            return;
        }
        let b = self.boxes.get(&scope.island);
        if b.map_or(1, |b| b.revision) != scope.revision
            || b.and_then(|b| b.status.as_ref())
                .and_then(|s| s.address.as_ref())
                != scope.address.as_ref()
        {
            return;
        }
        if ids.is_none() && b.is_some_and(|b| b.needs_refresh) {
            scope.address = None;
        }
        let Ok(path) = scope.approval_path(ids.as_deref()) else {
            return;
        };
        let b = self.boxes.entry(scope.island.clone()).or_default();
        b.approval_reads.retain(|_, (old, _)| {
            old.session == scope.session
                && old.revision == scope.revision
                && old.address == scope.address
        });
        if b.approval_reads.contains_key(&path) {
            return;
        }
        if scope.address.is_none() {
            // Status reads use the mailbox's current navigation scope, even when
            // the approval names a different folder.
            scope.folder = b.folder.clone();
        }
        b.approval_reads.insert(path, (scope.clone(), None));
        // The chat's approval card asked, not the mailbox on screen: its error and notice stay.
        self.actions
            .push_back(MailAction::ReadApproval { scope, ids });
        self.busy = true;
    }
    pub fn open(&mut self, id: String) {
        if self.current.as_ref() != Some(&id) {
            self.cancel_assistant();
        }
        self.activate(Some(id.clone()));
        self.row_rects.clear();
        self.boxes.entry(id).or_default();
        self.refresh();
    }
    pub fn follow_bot(&mut self, action: &serde_json::Value) {
        let Some(id) = action["id"]
            .as_str()
            .filter(|_| action["connector"] == "mail")
        else {
            return;
        };
        let request = &action["request"];
        let Some(mut path) = request["path"]
            .as_str()
            .and_then(|path| path.strip_prefix('/'))
            .map(|path| path.split('/'))
        else {
            return;
        };
        let island = path.next().unwrap_or_default();
        let ids = match (
            request["method"].as_str(),
            path.next(),
            path.next(),
            path.next(),
        ) {
            (Some("PATCH" | "DELETE"), Some("messages"), Some(ids), None) => Some(ids),
            (Some("POST"), Some("send" | "drafts"), None, None) => None,
            _ => return,
        };
        match action["status"].as_str() {
            Some("pending" | "approved") => {
                if !self.awaiting.contains_key(id) {
                    let binding = self
                        .scope_for(island)
                        .filter(|s| self.matches_account(s))
                        .map(|mut scope| {
                            scope.folder = request["query"]["folder"]
                                .as_str()
                                .unwrap_or("INBOX")
                                .to_owned();
                            scope
                        });
                    self.awaiting.insert(id.to_owned(), binding);
                }
                return;
            }
            Some("running") => {
                self.awaiting.entry(id.to_owned()).or_insert(None);
                return;
            }
            Some("executed") => {}
            _ => {
                self.awaiting.remove(id);
                return;
            }
        }
        let Some(binding) = self.awaiting.remove(id) else {
            return;
        };
        if !self.boxes.contains_key(island) {
            return;
        }
        if let (Some(ids), Some(scope)) = (ids, binding)
            && scope.island == island
            && self.matches_account(&scope)
        {
            let body = &request["body"];
            super::runtime::apply(
                self,
                Some(&scope),
                super::runtime::Kind::Read,
                Outcome::Changed {
                    ids: ids.split(',').map(str::to_owned).collect(),
                    seen: body["seen"].as_bool(),
                    flagged: body["flagged"].as_bool(),
                    removed: request["method"] == "DELETE" || body["move_to"].is_string(),
                },
            );
        }
        self.refresh_for(island);
    }
    /// Every count change needs a list read: a local request cannot rule out a remote change.
    pub fn changed_elsewhere(&mut self, islands: &[serde_json::Value]) {
        let idle = self.in_flight.is_none() && self.actions.is_empty();
        for island in islands {
            let (Some(id), Some(count)) = (island["id"].as_str(), island["mail_changes"].as_u64())
            else {
                continue;
            };
            let Some(b) = self.boxes.get_mut(id) else {
                continue;
            };
            let previous = b.changes.replace(count);
            if previous.map_or(b.last_list.is_some() && count != 0, |old| old != count) {
                b.behind = true;
            }
        }
        if idle && let Some(id) = self.current.clone() {
            self.refresh_changed(&id);
        }
    }
    /// Called for each mailbox on screen, including a dock pane that doesn't own the keyboard.
    pub fn refresh_changed(&mut self, id: &str) {
        // Behind a question about deleting it, a read would lock the keys and drop its error.
        if self.busy_for(id)
            || self.actions.len() >= 8
            || self.ui_for(id).is_some_and(|ui| {
                ui.settings_page || matches!(ui.confirmation, Some(Confirmation::DeleteMailbox(_)))
            })
        {
            return;
        }
        let Some(b) = self.boxes.get_mut(id) else {
            return;
        };
        if b.last_list
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(120))
            && b.status.as_ref().is_some_and(|s| s.address.is_some())
        {
            b.behind = true;
        }
        if !b.behind {
            return;
        }
        if b.retry_in > 0 {
            b.retry_in -= 1;
            return;
        }
        self.refresh_for(id);
    }
    pub fn refocused(&mut self) {
        for b in self.boxes.values_mut() {
            b.behind = true;
        }
    }
    pub fn refresh(&mut self) {
        if let (Some(scope), Some(b)) = (self.scope(), self.mailbox()) {
            let action = if self.settings_page {
                MailAction::ReadStatus(scope)
            } else {
                MailAction::Refresh {
                    scope,
                    q: b.query.clone(),
                    filter: b.filter_override.then_some(b.filter),
                    loaded: b.page().map_or(0, |page| page.list.len()),
                }
            };
            self.enqueue(action);
        }
    }
    pub fn load_list(&mut self, skip: usize) {
        if let (Some(scope), Some(b)) = (self.scope(), self.mailbox()) {
            let (q, filter) = (b.query.clone(), b.filter);
            self.enqueue(MailAction::List {
                scope,
                q,
                filter,
                skip,
            });
        }
    }
    // Resolve the account and the saved folder in one refresh. A separate
    // list request would need an address we may not have at startup.
    pub(crate) fn open_filter(&mut self, folder: String, filter: Filter) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let b = self.boxes.entry(id.clone()).or_default();
        b.query.clear();
        b.search = TextEdit::new("");
        b.filter = filter;
        b.filter_override = true;
        self.select_folder(folder);
        self.actions.retain(
            |action| !matches!(action, MailAction::Refresh { scope, .. } if scope.island == id),
        );
        self.refresh();
    }

    fn select_folder(&mut self, folder: String) {
        self.row_rects.clear();
        if let Some(b) = self.mailbox_mut() {
            b.folder = folder;
            b.letter = None;
            b.selected.clear();
            b.selecting = false;
            b.revision = b.revision.wrapping_add(1);
        }
        self.confirmation = None;
    }
    pub fn folder(&mut self, folder: String) {
        self.select_folder(folder);
        self.load_list(0);
    }
    pub fn filter(&mut self, filter: Filter) {
        self.row_rects.clear();
        let needs_load = if let Some(b) = self.mailbox_mut() {
            let prev_key = b.key();
            b.filter = filter;
            b.filter_override = true;
            b.selected.clear();
            b.revision = b.revision.wrapping_add(1);
            b.key() != prev_key || b.page().is_none()
        } else {
            false
        };
        self.confirmation = None;
        if needs_load {
            self.load_list(0);
        }
    }
    pub fn search(&mut self, query: String) {
        self.row_rects.clear();
        let trimmed = query.trim().to_owned();
        if let Some(b) = self.mailbox_mut() {
            b.query = trimmed.clone();
            b.prune_search_pages();
            let focused = b.search.focused;
            if b.search.text != trimmed {
                b.search = TextEdit::new(&trimmed);
                b.search.focused = focused;
            }
            b.selected.clear();
            b.selecting = false;
            b.revision = b.revision.wrapping_add(1);
        }
        self.confirmation = None;
        if let (Some(scope), Some(b)) = (self.scope(), self.mailbox()) {
            let action = MailAction::Refresh {
                scope,
                q: b.query.clone(),
                filter: b.filter_override.then_some(b.filter),
                loaded: 0,
            };
            self.enqueue(action);
        }
    }
    pub fn read(&mut self, id: String) {
        self.read_letter(id, None)
    }
    pub(crate) fn read_letter(&mut self, id: String, card: Option<CardRead>) {
        if let Some(scope) = self.scope() {
            let b = self.mailbox_mut().unwrap();
            let draft = b.role() == Some("drafts");
            b.letter = None;
            self.enqueue(MailAction::Letter {
                scope,
                id,
                draft,
                card,
            });
        }
    }
    pub(crate) fn propose_reply(&mut self, body: &str) -> bool {
        if self.compose().is_some()
            || self.mailbox().is_none_or(|b| b.role() == Some("drafts"))
            || crate::composition::protected_chat_text(body)
            || self.reply().is_err()
        {
            return false;
        }
        if !body.is_empty()
            && let Some(draft) = self.compose_mut()
        {
            draft.text = TextEdit::new(body);
            draft.changed();
        }
        true
    }
    pub fn start_compose(&mut self) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let folder = self
            .mailbox()
            .map(|b| b.folder.clone())
            .unwrap_or("INBOX".into());
        let account = self
            .mailbox()
            .and_then(|b| b.status.as_ref())
            .and_then(|s| s.address.clone());
        self.drafts.entry(id).or_insert_with(|| {
            Compose::new(DraftData {
                folder,
                account,
                ..Default::default()
            })
        });
        self.sync_compose_format();
        self.writing = true;
        self.confirmation = None;
    }
    pub fn reply(&mut self) -> Result<(), String> {
        let b = self.mailbox().ok_or("邮箱尚未打开。")?;
        let l = b.letter.as_ref().ok_or("请先打开邮件。")?;
        let draft = if b.role() == Some("drafts") {
            if !l.attachments.is_empty() || l.truncated || !l.bcc.is_empty() {
                return Err("这份草稿带附件、密送或太长，请在原来的邮箱里接着写。".into());
            }
            if self.compose().is_none()
                && l.html
                && (!b.supports_rich_text() || l.draft_html.is_none())
            {
                return Err("无法载入这份草稿的格式，请在原来的邮箱里接着写。".into());
            }
            DraftData {
                to: l.to.join(", "),
                cc: l.cc.join(", "),
                subject: l.subject.clone().unwrap_or_default(),
                text: l.text.clone(),
                html: l.draft_html.clone(),
                draft: Some(l.id.clone()),
                in_reply_to: l.in_reply_to.clone(),
                folder: b.folder.clone(),
                reply_to: None,
                reply_headers: None,
                account: b.status.as_ref().and_then(|s| s.address.clone()),
                uncertain: false,
                files: Vec::new(),
            }
        } else {
            let subject = l.subject.clone().unwrap_or_default();
            let mut draft = DraftData {
                to: l.reply_to.clone(),
                subject: if subject.to_ascii_lowercase().starts_with("re:") {
                    subject
                } else {
                    format!("Re: {subject}")
                },
                reply_to: Some(l.id.clone()),
                in_reply_to: l.message_id.clone(),
                folder: b.folder.clone(),
                account: b.status.as_ref().and_then(|s| s.address.clone()),
                ..Default::default()
            };
            draft.reply_headers = Some([draft.to.clone(), draft.cc.clone(), draft.subject.clone()]);
            draft
        };
        let id = self.current.clone().unwrap();
        self.drafts.entry(id).or_insert_with(|| Compose::new(draft));
        self.sync_compose_format();
        self.writing = true;
        Ok(())
    }
    pub fn can_reply_all(l: &Letter) -> bool {
        !l.cc.is_empty() || l.to.len() > 1
    }
    pub fn reply_all(&mut self) -> Result<(), String> {
        let b = self.mailbox().ok_or("邮箱尚未打开。")?;
        let l = b.letter.as_ref().ok_or("请先打开邮件。")?;
        let own = b
            .status
            .as_ref()
            .and_then(|s| s.address.as_deref())
            .map(bare_email);
        let mut seen = std::collections::HashSet::new();
        let mut take_addr = |raw: &str, out: &mut Vec<String>| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return;
            }
            let addr = bare_email(trimmed);
            if addr.is_empty() || own.as_deref() == Some(addr.as_str()) {
                return;
            }
            if seen.insert(addr) {
                out.push(trimmed.to_owned());
            }
        };
        let mut to_list = Vec::new();
        let sender = if !l.reply_to.trim().is_empty() {
            l.reply_to.as_str()
        } else {
            l.from.as_deref().unwrap_or("")
        };
        for part in split_addresses(sender) {
            take_addr(part, &mut to_list);
        }
        for recipient in &l.to {
            for part in split_addresses(recipient) {
                take_addr(part, &mut to_list);
            }
        }
        let mut cc_list = Vec::new();
        for recipient in &l.cc {
            for part in split_addresses(recipient) {
                take_addr(part, &mut cc_list);
            }
        }
        if to_list.is_empty() {
            if !cc_list.is_empty() {
                to_list = std::mem::take(&mut cc_list);
            } else if !sender.trim().is_empty() {
                to_list.push(sender.trim().to_owned());
            }
        }
        let subject = l.subject.clone().unwrap_or_default();
        let subject = if subject.to_ascii_lowercase().starts_with("re:") {
            subject
        } else {
            format!("Re: {subject}")
        };
        let mut draft = DraftData {
            to: to_list.join(", "),
            cc: cc_list.join(", "),
            subject,
            text: quote_reply_body(l),
            reply_to: Some(l.id.clone()),
            in_reply_to: l.message_id.clone(),
            folder: b.folder.clone(),
            account: b.status.as_ref().and_then(|s| s.address.clone()),
            ..Default::default()
        };
        draft.reply_headers = Some([draft.to.clone(), draft.cc.clone(), draft.subject.clone()]);
        let id = self.current.clone().unwrap();
        self.drafts.entry(id).or_insert_with(|| Compose::new(draft));
        self.sync_compose_format();
        self.writing = true;
        Ok(())
    }
    pub fn forward(&mut self) -> Result<(), String> {
        let b = self.mailbox().ok_or("邮箱尚未打开。")?;
        let l = b.letter.as_ref().ok_or("请先打开邮件。")?;
        let subject = l.subject.clone().unwrap_or_default();
        let lower = subject.to_ascii_lowercase();
        let subject = if lower.starts_with("fwd:") || lower.starts_with("fw:") {
            subject
        } else {
            format!("Fwd: {subject}")
        };
        let draft = DraftData {
            to: String::new(),
            cc: String::new(),
            subject,
            text: format_forward_body(l),
            reply_to: None,
            in_reply_to: None,
            folder: b.folder.clone(),
            account: b.status.as_ref().and_then(|s| s.address.clone()),
            ..Default::default()
        };
        let id = self.current.clone().unwrap();
        self.drafts.entry(id).or_insert_with(|| Compose::new(draft));
        self.sync_compose_format();
        self.writing = true;
        Ok(())
    }
    pub fn submit(&mut self, save: bool) -> Result<(), String> {
        if self.owner_busy() {
            return Err("请等待当前邮箱操作完成。".into());
        }
        let scope = self.scope().ok_or("后台未连接。")?;
        let draft = self.compose().ok_or("没有未发草稿。")?;
        if draft.account != scope.address {
            return Err("这份草稿属于另一个邮箱账号，请确认发件账号后再继续。".into());
        }
        if draft.formatted() && !self.mailbox().is_some_and(Mailbox::supports_rich_text) {
            return Err(RICH_DRAFT_REQUIRES_UPDATE.into());
        }
        if !save && draft.to.text.trim().is_empty() {
            return Err("至少要有一个收件人。".into());
        }
        if draft.uncertain && !draft.checked_sent {
            return Err("上次结果不确定，请先检查邮箱，再确认是否重试。".into());
        }
        let action = if save {
            MailAction::SaveDraft {
                scope,
                draft: draft.data(),
                revision: draft.revision,
            }
        } else {
            MailAction::Send {
                scope,
                draft: draft.data(),
                revision: draft.revision,
            }
        };
        self.enqueue(action);
        Ok(())
    }
    pub fn request_delete(&mut self, ids: Vec<String>) -> Result<(), String> {
        let scope = self.scope().ok_or("后台未连接。")?;
        let b = self.mailbox().ok_or("邮箱尚未打开。")?;
        if ids.is_empty() || ids.len() > 200 {
            return Err("请先选择邮件。".into());
        }
        let snapshots = ids
            .iter()
            .map(|id| {
                b.page()
                    .and_then(|p| p.list.iter().find(|l| &l.id == id))
                    .cloned()
                    .or_else(|| {
                        b.letter.as_ref().filter(|l| &l.id == id).map(|l| Summary {
                            id: l.id.clone(),
                            from: l.from.clone(),
                            to: Some(l.to.join(", ")),
                            subject: l.subject.clone(),
                            date: l.date.clone(),
                            seen: l.seen,
                            flagged: None,
                        })
                    })
                    .ok_or_else(|| "邮件列表已变化，请刷新后重新选择。".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let intent = DeleteIntent {
            scope,
            subjects: snapshots
                .iter()
                .map(|s| s.subject.clone().unwrap_or_else(|| "（无主题）".into()))
                .collect(),
            ids,
            permanent: b.permanent_delete(),
            snapshots,
            confirmed: false,
        };
        if intent.permanent {
            self.confirmation = Some(Confirmation::Delete(intent));
        } else {
            self.enqueue(MailAction::Delete(intent));
        }
        Ok(())
    }
    pub fn confirm(&mut self) -> Result<(), String> {
        let confirmation = self.confirmation.take().ok_or("确认已失效。")?;
        let scope = match &confirmation {
            Confirmation::Delete(intent) => Some(&intent.scope),
            Confirmation::Logout(scope)
            | Confirmation::DeleteMailbox(scope)
            | Confirmation::MakeBot(scope) => Some(scope),
            Confirmation::DiscardDraft(_) => None,
        };
        if scope.is_some_and(|scope| self.scope().as_ref() != Some(scope)) {
            return Err("邮箱或文件夹已变化，请重新确认。".into());
        }
        match confirmation {
            Confirmation::Delete(mut intent) => {
                if self.scope().as_ref() != Some(&intent.scope) {
                    return Err("邮箱或文件夹已变化，请重新确认删除。".into());
                }
                intent.confirmed = true;
                self.enqueue(MailAction::Delete(intent));
            }
            Confirmation::Logout(scope) => self.enqueue(MailAction::Logout(scope)),
            Confirmation::DeleteMailbox(scope) => {
                // The question stays until the mailbox is gone, and says what stopped it.
                self.confirmation = Some(Confirmation::DeleteMailbox(scope.clone()));
                if !self.owner_busy() {
                    self.enqueue(MailAction::DeleteMailbox(scope));
                }
            }
            Confirmation::MakeBot(scope) => self.enqueue(MailAction::MakeBot(scope)),
            Confirmation::DiscardDraft(id) => {
                self.drafts.remove(&id);
                self.writing = false;
            }
        }
        Ok(())
    }
    pub fn transfer(&mut self, reference: MailRef, target: ChatTarget) {
        if self.owner_busy() || self.transfer_needs_retry {
            self.error = Some("请先核对上一封邮件的附件上传结果。".into());
            return;
        }
        if target.room == 0 {
            self.error = Some("当前聊天的附件已满。".into());
            return;
        }
        let Some(scope) = self
            .folder_scope(&reference.island, &reference.folder)
            .filter(|s| self.current.as_deref() == Some(&s.island))
        else {
            return;
        };
        let transfer = Transfer {
            reference,
            target,
            account: scope.address.clone(),
            request_ids: (0..10)
                .map(|_| genmubot_client_core::Api::request_id())
                .collect(),
        };
        self.transfer_retry = Some(transfer.clone());
        self.transfer_needs_retry = false;
        self.transfer_reconcile_requested = false;
        self.enqueue(MailAction::ToChat { scope, transfer });
    }
    pub fn can_reconcile_transfer(&self, target: &ChatTarget) -> bool {
        self.transfer_retry.as_ref().is_some_and(|transfer| {
            self.scope()
                .is_some_and(|scope| transfer.matches(&scope, target))
        })
    }

    /// Reuses all ten request IDs. The server binds each to bytes and rejects a
    /// changed payload; the UI must reload the original conversation drafts first.
    pub fn retry_transfer(&mut self, target: &ChatTarget) -> Result<(), String> {
        if self.owner_busy() || !self.transfer_needs_retry || !self.transfer_reconcile_requested {
            return Err("请先重新读取原聊天的附件草稿。".into());
        }
        if !self.can_reconcile_transfer(target) {
            return Err("请返回原邮箱、文件夹和聊天，不能把未确认的上传换到其他目标。".into());
        }
        let transfer = self
            .transfer_retry
            .clone()
            .ok_or("没有待确认的邮件附件。")?;
        let scope = self.scope().ok_or("请先打开原邮箱和文件夹。")?;
        self.transfer_needs_retry = false;
        self.transfer_reconcile_requested = false;
        self.enqueue(MailAction::ToChat { scope, transfer });
        Ok(())
    }
    pub fn export_drafts(&self) -> Value {
        Value::Object(
            self.drafts
                .iter()
                .map(|(id, d)| (id.clone(), json!(d.data())))
                .collect(),
        )
    }
    /// Cheap invalidation key for exported mail drafts only.
    pub fn drafts_only_revision(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut combined = 0u64;
        for (id, d) in &self.drafts {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            id.hash(&mut hash);
            d.revision.hash(&mut hash);
            d.uncertain.hash(&mut hash);
            combined ^= hash.finish().rotate_left(13);
        }
        let mut out = std::collections::hash_map::DefaultHasher::new();
        self.drafts.len().hash(&mut out);
        combined.hash(&mut out);
        out.finish()
    }
    /// Cheap invalidation key for exported mailbox list cache only.
    pub fn cache_revision(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut combined = 0u64;
        for (id, b) in &self.boxes {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            id.hash(&mut hash);
            b.list_revision.hash(&mut hash);
            if let Some(status) = &b.status {
                true.hash(&mut hash);
                status.address.hash(&mut hash);
                status.protocol.hash(&mut hash);
                status.name.hash(&mut hash);
                status.signature.hash(&mut hash);
                status.attachments.hash(&mut hash);
                status.rich_text.hash(&mut hash);
                status.folders.hash(&mut hash);
                status.pins.hash(&mut hash);
                status.bots.hash(&mut hash);
                status.unread_only.hash(&mut hash);
                status.bot.hash(&mut hash);
                status.google.hash(&mut hash);
                status.microsoft.hash(&mut hash);
            } else {
                false.hash(&mut hash);
            }
            b.folders.len().hash(&mut hash);
            for folder in &b.folders {
                folder.name.hash(&mut hash);
                folder.label.hash(&mut hash);
                folder.role.hash(&mut hash);
            }
            b.pages.len().hash(&mut hash);
            b.folder.hash(&mut hash);
            b.filter.hash(&mut hash);
            b.query.hash(&mut hash);
            combined ^= hash.finish().rotate_left(7);
        }
        let mut out = std::collections::hash_map::DefaultHasher::new();
        self.boxes.len().hash(&mut out);
        combined.hash(&mut out);
        out.finish()
    }
    /// Cheap invalidation key for preference capture; do not clone/serialize every
    /// draft body on each idle UI poll.
    pub fn draft_revision(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        self.drafts_only_revision().hash(&mut hash);
        self.cache_revision().hash(&mut hash);
        hash.finish()
    }
    /// What each signed-in mailbox last listed, so it opens at once after a restart while it
    /// refreshes, as the web keeps it in localStorage: the newest 50 of up to 4 lists each.
    pub fn export_cache(&self) -> Value {
        #[cfg(test)]
        self.export_cache_calls
            .set(self.export_cache_calls.get().saturating_add(1));
        let mut all = serde_json::Map::new();
        for (id, b) in &self.boxes {
            let Some(status) = b.status.as_ref().filter(|s| s.address.is_some()) else {
                continue;
            };
            let current = b.key();
            let mut keys: Vec<&String> = b.pages.keys().collect();
            keys.sort_by_key(|key| **key != current);
            let pages: serde_json::Map<String, Value> = keys
                .into_iter()
                .take(4)
                .map(|key| (key, &b.pages[key]))
                .map(|(key, page)| {
                    let first = Page {
                        list: page.list.iter().take(50).cloned().collect(),
                        more: page.more || page.list.len() > 50,
                    };
                    (key.clone(), json!(first))
                })
                .collect();
            all.insert(
                id.clone(),
                json!({"status": status, "folders": b.folders, "pages": pages}),
            );
        }
        let all = Value::Object(all);
        // Known limit: past 512 KB nothing is kept; trim per mailbox if big inboxes lose it.
        if serde_json::to_vec(&all).map_or(true, |bytes| bytes.len() > 512 * 1024) {
            return json!({});
        }
        all
    }
    pub fn restore_cache(&mut self, saved: &Value) {
        for (id, value) in saved.as_object().into_iter().flatten().take(24) {
            if encode_id(id).is_err() || self.boxes.get(id).is_some_and(|b| b.status.is_some()) {
                continue;
            }
            let (Ok(status), Ok(folders), Ok(pages)) = (
                serde_json::from_value::<MailStatus>(value["status"].clone()),
                serde_json::from_value::<Vec<Folder>>(value["folders"].clone()),
                serde_json::from_value::<HashMap<String, Page>>(value["pages"].clone()),
            ) else {
                continue;
            };
            let b = self.boxes.entry(id.clone()).or_default();
            // The cached account comes along, so a refresh that finds another one clears it.
            b.status = Some(status);
            b.needs_refresh = true;
            b.folders = folders;
            b.pages = pages;
            b.list_revision = b.list_revision.wrapping_add(1);
        }
    }
    pub fn restore_drafts(&mut self, saved: &Value) {
        for (id, value) in saved.as_object().into_iter().flatten().take(24) {
            if encode_id(id).is_err() {
                continue;
            }
            if let Ok(d) = serde_json::from_value::<DraftData>(value.clone())
                && d.text.len() <= 1024 * 1024
                && d.to.len() <= 16000
                && d.cc.len() <= 16000
                && d.subject.len() <= 4000
                && d.folder.len() <= 1024
            {
                // One nobody wrote in was only a form left open.
                let draft = Compose::new(d);
                if !draft.untouched() {
                    self.drafts.entry(id.clone()).or_insert(draft);
                }
            }
        }
    }
    pub fn cancel_assistant(&mut self) {
        self.open_assistant = None;
        self.actions
            .retain(|action| !matches!(action, MailAction::ReadAssistant(_)));
        self.busy = self.in_flight.is_some() || !self.actions.is_empty();
    }
    pub fn hide(&mut self) {
        self.cancel_assistant();
        let ui = self.current_ui_mut();
        ui.login.clear_secret();
        ui.confirmation = None;
        ui.dragging = None;
        ui.drag_chip = None;
        ui.row_rects.clear();
    }

    pub fn clear_transient(&mut self) {
        for binding in self.awaiting.values_mut() {
            *binding = None;
        }
        for b in self.boxes.values_mut() {
            b.approval_reads.clear();
        }
        if let Some((island, revision)) = self.in_flight_draft.take()
            && let Some(draft) = self
                .drafts
                .get_mut(&island)
                .filter(|d| d.revision == revision)
        {
            draft.uncertain = true;
            draft.checked_sent = false;
        }
        self.hide();
        let current = self.current.clone();
        self.uis
            .retain(|id, _| current.as_deref() == Some(id.as_str()));
        let ui = self.current_ui_mut();
        ui.microsoft = None;
        ui.transfer_reconcile_requested = false;
        self.actions.clear();
        self.busy = false;
        self.in_flight = None;
        self.in_flight_owner = None;
    }
}

fn split_addresses(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    let mut angle_depth: usize = 0;
    let mut paren_depth: usize = 0;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_quotes || paren_depth > 0) {
            escaped = true;
            continue;
        }
        if in_quotes {
            if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        match ch {
            '"' if paren_depth == 0 => in_quotes = true,
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '<' if paren_depth == 0 => angle_depth += 1,
            '>' if paren_depth == 0 => angle_depth = angle_depth.saturating_sub(1),
            ',' if angle_depth == 0 && paren_depth == 0 => {
                parts.push(&raw[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&raw[start..]);
    parts
}

fn bare_email(raw: &str) -> String {
    let trimmed = raw.trim();
    if let (Some(open), Some(close)) = (trimmed.rfind('<'), trimmed.rfind('>'))
        && open < close
    {
        return trimmed[open + 1..close].trim().to_ascii_lowercase();
    }
    trimmed
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>'))
        .trim()
        .to_ascii_lowercase()
}

fn quote_reply_body(l: &Letter) -> String {
    let body = if !l.text.trim().is_empty() {
        l.text.as_str()
    } else {
        l.html_text.as_deref().unwrap_or("")
    };
    let body = body.trim();
    if body.is_empty() {
        return String::new();
    }
    let from = l.from.as_deref().unwrap_or("").trim();
    let date = l.date.as_deref().unwrap_or("").trim();
    let header = match (date.is_empty(), from.is_empty()) {
        (false, false) => format!("On {date}, {from} wrote:"),
        (true, false) => format!("{from} wrote:"),
        _ => "---------- Original Message ----------".into(),
    };
    let quoted = body
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("\n\n{header}\n{quoted}")
}

fn format_forward_body(l: &Letter) -> String {
    let body = if !l.text.trim().is_empty() {
        l.text.as_str()
    } else {
        l.html_text.as_deref().unwrap_or("")
    };
    let mut header = vec!["---------- Forwarded message ---------".to_owned()];
    if let Some(from) = l.from.as_deref().filter(|s| !s.trim().is_empty()) {
        header.push(format!("From: {}", from.trim()));
    }
    if let Some(date) = l.date.as_deref().filter(|s| !s.trim().is_empty()) {
        header.push(format!("Date: {}", date.trim()));
    }
    if let Some(subject) = l.subject.as_deref().filter(|s| !s.trim().is_empty()) {
        header.push(format!("Subject: {}", subject.trim()));
    }
    if !l.to.is_empty() {
        header.push(format!("To: {}", l.to.join(", ")));
    }
    if !l.cc.is_empty() {
        header.push(format!("Cc: {}", l.cc.join(", ")));
    }
    let body = body.trim();
    if body.is_empty() {
        format!("\n\n{}", header.join("\n"))
    } else {
        format!("\n\n{}\n\n{body}", header.join("\n"))
    }
}
