pub use super::actions::*;
pub use super::compose::*;
pub use super::mailbox::*;
pub use super::providers::*;

use rune::TextEdit;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

/// Tracks the single active background mail worker job so job id, owner mailbox, and
/// in-flight draft revision are created and cleared atomically.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InFlight {
    pub id: u64,
    pub owner: Option<String>,
    pub draft: Option<(String, u64)>,
}

impl InFlight {
    pub fn new(id: u64, owner: Option<String>, draft: Option<(String, u64)>) -> Self {
        Self { id, owner, draft }
    }

    #[cfg(test)]
    pub fn job(id: u64) -> Self {
        Self::new(id, None, None)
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
    pub dragging: Option<MailRef>,
    /// Where the carried letter's chip is drawn, and the subject it shows.
    pub drag_chip: Option<([f32; 2], String)>,
    pub folder_drag: Option<([f32; 2], String)>,
    /// Where the row of folder tabs was drawn, which takes a carried folder.
    pub tabs_rect: Option<[f32; 4]>,
    /// The mailbox just signed in: once its status names the address, ask to make its
    /// assistant, as the web does after a sign-in.
    pub offer_bot: Option<String>,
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
    pub(crate) in_flight: Option<InFlight>,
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
        if self.current != id && self.login.failed {
            self.login.clear_secret();
        }
        if let Some(ref id) = id {
            self.uis.entry(id.clone()).or_default();
        }
        self.current = id;
    }
    pub fn with_active<R>(&mut self, id: Option<String>, f: impl FnOnce(&mut Self) -> R) -> R {
        if let Some(ref id) = id {
            self.uis.entry(id.clone()).or_default();
        }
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
        self.in_flight
            .as_ref()
            .is_some_and(|job| job.owner.as_deref() == Some(id))
            || self
                .actions
                .iter()
                .any(|action| action.scope().is_some_and(|scope| scope.island == id))
    }
    /// The letter being written is on its way out or into the drafts folder.
    pub fn draft_leaving(&self, id: &str) -> bool {
        self.in_flight
            .as_ref()
            .and_then(|job| job.draft.as_ref())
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
        // Only a draft being written, not one left behind a letter or already on its way.
        let leaving = self
            .current
            .as_deref()
            .is_some_and(|id| self.draft_leaving(id));
        if !self.writing || leaving || self.session.is_none() {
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
            d.files.push(file);
            if let Some(over) = d.over_limit() {
                d.files.pop();
                refused = Some(over);
                continue;
            }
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
                account: b.status.as_ref().and_then(|s| s.address.clone()),
                ..Default::default()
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
        draft.reply_body = draft.text.clone();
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
        let mut draft = DraftData {
            to: String::new(),
            cc: String::new(),
            reply_headers: Some([String::new(), String::new(), subject.clone()]),
            subject,
            reply_to: None,
            in_reply_to: None,
            folder: b.folder.clone(),
            account: b.status.as_ref().and_then(|s| s.address.clone()),
            ..Default::default()
        };
        if l.truncated || (l.text.trim().is_empty() && l.html_truncated) {
            // Not all its words are here to edit, so the server adds the letter as it is.
            draft.forward = Some(Forward {
                id: l.id.clone(),
                files: l.attachments.clone(),
            });
        } else {
            draft.text = format_forward_body(l);
            draft.files = letter_files(l);
            draft.reply_body = draft.text.clone();
            draft.reply_files = draft.files.clone();
        }
        let draft = Compose::new(draft);
        let over = draft.over_limit();
        // A whole letter keeps all its files, so one with too many could never leave.
        if let Some(over) = over.filter(|_| draft.forward.is_some()) {
            return Err(over.into());
        }
        let id = self.current.clone().unwrap();
        self.drafts.entry(id).or_insert(draft);
        self.sync_compose_format();
        self.writing = true;
        // Some have to be taken out first: say so before anything is written.
        if let Some(over) = over {
            self.error = Some(over.into());
        }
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
        if let Some(over) = draft.over_limit() {
            return Err(over.into());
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
                .filter_map(|(id, d)| Some((id.clone(), json!(d.kept()?))))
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
    }

    pub fn clear_transient(&mut self) {
        for binding in self.awaiting.values_mut() {
            *binding = None;
        }
        for b in self.boxes.values_mut() {
            b.approval_reads.clear();
        }
        if let Some((island, revision)) = self.in_flight.take().and_then(|job| job.draft)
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
    }
}
