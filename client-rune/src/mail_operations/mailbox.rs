//! Mailbox metadata, folder/message records, pagination state, and address helpers.
use super::{AttachmentPath, OutFile};
pub use crate::composition::encode;
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::Instant;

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

pub(super) fn split_addresses(raw: &str) -> Vec<&str> {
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

pub(super) fn bare_email(raw: &str) -> String {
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

pub(super) fn quote_reply_body(l: &Letter) -> String {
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

pub(super) fn format_forward_body(l: &Letter) -> String {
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

/// A letter's files for a draft that forwards it.
pub(super) fn letter_files(l: &Letter) -> Vec<OutFile> {
    l.attachments
        .iter()
        .enumerate()
        .map(|(part, Part { name, size })| {
            // Nobody here chose this name, and the server takes none that is blank or over 255
            // bytes: one too long keeps its end, with the extension.
            let end = &name[name.ceil_char_boundary(name.len().saturating_sub(255))..];
            let name = if end.trim().is_empty() { "附件" } else { end };
            OutFile {
                path: AttachmentPath::Letter {
                    letter: l.id.clone(),
                    part,
                },
                name: name.into(),
                size: *size,
            }
        })
        .collect()
}
