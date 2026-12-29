use super::{executor::execute, types::*};
use genmubot_client_core::Api;
use rune::{TextEdit, Tx};
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Read,
    /// A read for an approval card in the chat: the mailbox on screen keeps its error and notice.
    Approval,
    Assistant,
    Login,
    Create {
        settings: bool,
    },
    Send(u64),
    Draft(u64),
    Settings,
    Mutation,
    Transfer,
}
struct Job {
    id: u64,
    epoch: u64,
    api: Api,
    mail_changes: Option<u64>,
    action: MailAction,
}
struct Reply {
    id: u64,
    epoch: u64,
    scope: Option<Scope>,
    kind: Kind,
    mail_changes: Option<u64>,
    result: Result<Outcome, String>,
}
struct Worker {
    send: SyncSender<Job>,
    receive: Receiver<Reply>,
}
#[derive(Default)]
struct Runtime {
    api: Option<Api>,
    epoch: Arc<AtomicU64>,
    worker: Option<Worker>,
}
thread_local! {static RUNTIME:RefCell<Runtime>=RefCell::new(Runtime::default());}
fn kind(action: &MailAction) -> Kind {
    match action {
        MailAction::ReadAssistant(_) => Kind::Assistant,
        MailAction::Login { .. }
        | MailAction::Google(_)
        | MailAction::Microsoft { .. }
        | MailAction::MicrosoftWait { .. } => Kind::Login,
        MailAction::CreateMailbox { settings } => Kind::Create {
            settings: *settings,
        },
        MailAction::ToChat { .. } => Kind::Transfer,
        MailAction::Send { revision, .. } => Kind::Send(*revision),
        MailAction::SaveDraft { revision, .. } => Kind::Draft(*revision),
        MailAction::Settings { .. } => Kind::Settings,
        MailAction::ReadApproval { .. } => Kind::Approval,
        _ if action.mutation() => Kind::Mutation,
        _ => Kind::Read,
    }
}
impl Runtime {
    fn worker(&mut self) -> Result<&Worker, String> {
        if self.worker.is_none() {
            let (send, jobs) = mpsc::sync_channel::<Job>(2);
            let (results, receive) = mpsc::sync_channel(2);
            let epoch = self.epoch.clone();
            std::thread::Builder::new()
                .name("genmubot-mail-io".into())
                .spawn(move || {
                    while let Ok(job) = jobs.recv() {
                        if job.epoch != epoch.load(Ordering::Acquire) {
                            continue;
                        }
                        let scope = job.action.scope().cloned();
                        let kind = kind(&job.action);
                        let result = execute(&job.api, job.action);
                        if job.epoch == epoch.load(Ordering::Acquire)
                            && results
                                .send(Reply {
                                    id: job.id,
                                    epoch: job.epoch,
                                    scope,
                                    kind,
                                    mail_changes: job.mail_changes,
                                    result,
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                })
                .map_err(|_| "无法启动邮箱线程。".to_string())?;
            self.worker = Some(Worker { send, receive });
        }
        Ok(self.worker.as_ref().unwrap())
    }
}
pub fn connected(api: Api) {
    RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        if r.api
            .as_ref()
            .is_none_or(|old| old.session() != api.session() || old.port != api.port)
        {
            r.epoch.fetch_add(1, Ordering::AcqRel);
        }
        r.api = Some(api);
    });
}
/// Call on session reset. On App close also call `state.mail.clear_transient()` to
/// erase the login editor; unsent drafts remain available for preference persistence.
pub fn invalidate() {
    RUNTIME.with(|r| {
        let r = r.borrow_mut();
        r.epoch.fetch_add(1, Ordering::AcqRel);
        // Keep the managed lease for a close/reopen of the same app window. A reset
        // backend invalidates it independently; clear_transient cancels queued UI jobs.
    });
}

/// How often the server is asked whether a Microsoft sign-in came back, as a connector's is.
const MICROSOFT_WAIT: Duration = Duration::from_secs(2);

fn microsoft_waits(state: &mut MailState) -> impl Iterator<Item = &mut MicrosoftWait> {
    state.all_uis_mut().filter_map(|ui| ui.microsoft.as_mut())
}
/// The question for a sign-in that is due one, whichever mailbox is on screen.
pub(super) fn microsoft_due(state: &mut MailState) -> Option<MailAction> {
    let now = Instant::now();
    let wait = microsoft_waits(state).find(|wait| wait.next <= now)?;
    wait.next = now + MICROSOFT_WAIT;
    Some(MailAction::MicrosoftWait {
        scope: wait.scope.clone(),
        state: wait.state.clone(),
    })
}

fn matching(state: &MailState, scope: &Scope) -> bool {
    state.session == Some(scope.session)
        && state
            .boxes
            .get(&scope.island)
            .is_some_and(|b| b.revision == scope.revision && b.folder == scope.folder)
}
fn offer_assistant(state: &mut MailState, island: &str, open: bool) {
    if open {
        let bot = state
            .boxes
            .get(island)
            .and_then(|b| b.status.as_ref()?.bot.clone());
        match bot {
            Some(bot) => state.effects.push_back(MailEffect::SelectBot(bot)),
            None => {
                if let Some(scope) = state.scope().filter(|s| s.address.is_some()) {
                    state.confirmation = Some(Confirmation::MakeBot(scope));
                }
            }
        }
        return;
    }
    if state.offer_bot.as_deref() != Some(island) {
        return;
    }
    let Some(status) = state.boxes.get(island).and_then(|b| b.status.as_ref()) else {
        return;
    };
    if status.address.is_none() {
        return;
    }
    let make = status.bot.is_none();
    state.offer_bot = None;
    if make && let Some(scope) = state.scope() {
        state.confirmation = Some(Confirmation::MakeBot(scope));
    }
}

fn put_status(b: &mut Mailbox, status: MailStatus) {
    if b.status.as_ref().and_then(|s| s.address.as_ref()) != status.address.as_ref() {
        b.approval_reads.clear();
    }
    b.approval_reads
        .retain(|_, (scope, _)| scope.address.is_some());
    b.needs_refresh = false;
    b.name = TextEdit::new(&status.name);
    b.signature = TextEdit::new(&status.signature);
    b.setting_roles = status
        .folders
        .clone()
        .unwrap_or_else(|| ROLES.iter().map(|s| s.to_string()).collect());
    b.unread_only = status.unread_only;
    b.status = Some(status);
    b.relogin = false;
    b.list_revision = b.list_revision.wrapping_add(1);
}

pub(super) fn apply(
    state: &mut MailState,
    scope: Option<&Scope>,
    mut kind: Kind,
    outcome: Outcome,
) {
    // Reply ownership swaps below are not user navigation. Check the visible owner first.
    if matches!(kind, Kind::Assistant)
        && scope.is_none_or(|scope| state.current.as_deref() != Some(scope.island.as_str()))
    {
        kind = Kind::Read;
    }
    if let Some(scope) = scope.filter(|s| state.current.as_deref() != Some(s.island.as_str())) {
        state.with_active(Some(scope.island.clone()), |state| {
            apply_owned(state, Some(scope), kind, outcome);
        });
    } else {
        apply_owned(state, scope, kind, outcome);
    }
}

/// The mailbox in `scope`, when there is one, is the current one here.
fn apply_owned(state: &mut MailState, scope: Option<&Scope>, kind: Kind, outcome: Outcome) {
    match outcome {
        Outcome::Approval { path, value } => {
            if let Some(scope) = scope
                && state.session == Some(scope.session)
                && let Some(b) = state.boxes.get_mut(&scope.island)
                && b.revision == scope.revision
                && b.status.as_ref().and_then(|s| s.address.as_ref()) == scope.address.as_ref()
                && let Some((asked, cached)) = b.approval_reads.get_mut(&path)
                && *asked == *scope
            {
                *cached = Some(value);
            }
        }
        Outcome::Status(status) => {
            if let Some(scope) = scope.filter(|s| matching(state, s)) {
                let b = state.boxes.get_mut(&scope.island).unwrap();
                let ui = state.uis.entry(scope.island.clone()).or_default();
                let signed_in = status.address.is_some();
                let unread = b.status.is_none();
                // A question about deleting it learns the account here, or that it signed out
                // before deleting failed. It never turns to another account.
                let deleting = matches!(ui.confirmation, Some(Confirmation::DeleteMailbox(_)))
                    && (unread || !signed_in);
                let changed_account = b.status.as_ref().is_some_and(|old| {
                    old.address != status.address || old.login_id != status.login_id
                });
                if changed_account {
                    // Keep local drafts, which already carry their original account.
                    *b = Mailbox {
                        revision: b.revision.wrapping_add(1),
                        ..Mailbox::default()
                    };
                    ui.login = LoginForm::default();
                    ui.confirmation = None;
                }
                let open = matches!(kind, Kind::Assistant) && !changed_account && signed_in;
                put_status(b, status);
                if unread && matches!(kind, Kind::Read) && !ui.settings_page {
                    // Such a question asked, even if it was left since: the letters are still to
                    // be read when the mailbox is opened.
                    b.needs_refresh = signed_in;
                }
                if changed_account {
                    state.forget_bot_binding(&scope.island);
                }
                state.sync_compose_format();
                if deleting {
                    state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
                } else {
                    offer_assistant(state, &scope.island, open);
                }
            }
        }
        Outcome::Refreshed {
            status,
            folders,
            page,
            folder,
            filter,
        } => {
            if let Some(scope) = scope.filter(|s| matching(state, s)) {
                let b = state.boxes.entry(scope.island.clone()).or_default();
                let ui = state.uis.entry(scope.island.clone()).or_default();
                if ui.settings_page {
                    b.behind = true;
                    return;
                }
                let changed_account = b.status.as_ref().is_some_and(|old| {
                    old.address != status.address || old.login_id != status.login_id
                });
                if changed_account || status.address.is_none() {
                    b.pages.clear();
                    b.recent_search_keys.clear();
                    b.letter = None;
                    b.selected.clear();
                    ui.confirmation = None;
                    ui.login.clear_secret();
                }
                b.retry_in = 0;
                b.folder = folder;
                b.filter = filter;
                b.folders = folders;
                if let Some(page) = page {
                    let key = b.key();
                    b.pages.clear();
                    b.recent_search_keys.clear();
                    if !b.query.is_empty() {
                        b.recent_search_keys.push_back(key.clone());
                    }
                    b.pages.insert(key, page);
                    b.last_list = Some(Instant::now());
                    b.list_revision = b.list_revision.wrapping_add(1);
                }
                put_status(b, status);
                if changed_account {
                    state.forget_bot_binding(&scope.island);
                }
                state.sync_compose_format();
                offer_assistant(state, &scope.island, false);
            }
        }
        Outcome::Listed { key, page, skip } => {
            // A saved filter can load beside the current folder. Store its
            // response under the requested filter, never the selected one.
            if let Some(scope) = scope.filter(|s| {
                state.matches_account(s)
                    && state.folder_scope(&s.island, &s.folder).as_ref() == Some(*s)
                    && key.split('\0').next() == Some(s.folder.as_str())
            }) {
                let b = state.boxes.get_mut(&scope.island).unwrap();
                let next = if skip > 0 {
                    let mut previous = b.pages.remove(&key).unwrap_or_default();
                    for item in page.list {
                        if !previous.list.iter().any(|old| old.id == item.id) {
                            previous.list.push(item);
                        }
                    }
                    previous.more = page.more;
                    previous
                } else {
                    page
                };
                b.pages.insert(key, next);
                b.prune_search_pages();
                b.list_revision = b.list_revision.wrapping_add(1);
            }
        }
        Outcome::Read(mut letter, card) => {
            if let Some(scope) = scope.filter(|s| state.matches_account(s)) {
                let visible = matching(state, scope);
                let b = state.boxes.get_mut(&scope.island).unwrap();
                if let Some(card) = &card
                    && (state.card.as_ref() != Some(&scope.island)
                        || b.needs_refresh
                        || !b.status.as_ref().is_some_and(|s| s.allows_bot(&card.owner)))
                {
                    return;
                }
                if letter.seen.is_some() {
                    b.update_rows(
                        &scope.folder,
                        std::slice::from_ref(&letter.id),
                        letter.seen,
                        None,
                        false,
                    );
                }
                if letter.flagged.is_none() {
                    letter.flagged = b
                        .pages
                        .iter()
                        .filter(|(key, _)| key.split('\0').next() == Some(scope.folder.as_str()))
                        .find_map(|(_, page)| {
                            page.list
                                .iter()
                                .find(|row| row.id == letter.id)
                                .and_then(|row| row.flagged)
                        });
                }
                if !visible {
                    return;
                }
                // Mail reads run in order. A later click in this scope owns the card.
                let superseded = state.actions.iter().any(|action| {
                    matches!(action, MailAction::Letter { scope: next, .. } if next == scope)
                });
                if !superseded {
                    b.letter = Some(letter);
                    if let Some(body) = card.and_then(|card| card.proposal) {
                        state.propose_reply(&body);
                    }
                    state
                        .effects
                        .push_back(MailEffect::Opened(scope.island.clone()));
                }
            }
        }
        Outcome::Authorization {
            url,
            state: attempt,
            address,
        } => {
            if let Some(scope) = scope.filter(|s| matching(state, s)) {
                state.error = crate::desktop::open_private_url(&url).err();
                state.microsoft = Some(MicrosoftWait {
                    scope: scope.clone(),
                    url,
                    state: attempt,
                    address,
                    next: Instant::now() + MICROSOFT_WAIT,
                });
            }
        }
        Outcome::Pending => {}
        Outcome::Islands(islands) => {
            let newest = islands
                .iter()
                .rev()
                .find(|i| i["kind"] == "mail")
                .and_then(|i| i["id"].as_str())
                .map(str::to_owned);
            state.effects.push_back(MailEffect::Islands(islands));
            state.login.clear_secret();
            if let Kind::Create { settings } = kind {
                if let Some(id) = newest {
                    state.activate(Some(id.clone()));
                    state.settings_page = settings;
                    state.open(id.clone());
                    if !settings {
                        state.effects.push_back(MailEffect::OpenMailbox(id));
                    }
                }
            } else {
                if let Some(scope) = scope
                    && let Some(b) = state.boxes.get_mut(&scope.island)
                {
                    // Login may replace the account while keeping this island and
                    // reusing its message UIDs. None of its previous read or folder
                    // state can belong to the newly authenticated account.
                    *b = Mailbox {
                        revision: b.revision.wrapping_add(1),
                        ..Mailbox::default()
                    };
                    state.forget_bot_binding(&scope.island);
                    // Local drafts keep their original account binding and require
                    // the existing explicit rebind before another account can send.
                    let settings_page = state.settings_page;
                    *state.ui_mut(&scope.island) = MailUi {
                        settings_page,
                        offer_bot: Some(scope.island.clone()),
                        ..MailUi::default()
                    };
                    state.actions.retain(|action| {
                        action
                            .scope()
                            .is_none_or(|queued| queued.island != scope.island)
                    });
                }
                state.refresh();
            }
        }
        Outcome::Changed {
            ids,
            seen,
            flagged,
            removed,
        } => {
            if let Some(scope) = scope {
                if !state.matches_account(scope) {
                    state.refresh();
                    return;
                }
                if let Some(b) = state.boxes.get_mut(&scope.island) {
                    b.update_rows(&scope.folder, &ids, seen, flagged, removed);
                    // UIDs belong to one folder: what is open or selected in another stays.
                    if b.folder == scope.folder {
                        b.selected.clear();
                        b.selecting = false;
                        if let Some(l) = &mut b.letter
                            && ids.contains(&l.id)
                        {
                            if removed {
                                b.letter = None;
                            } else {
                                if let Some(on) = seen {
                                    l.seen = Some(on);
                                }
                                if let Some(on) = flagged {
                                    l.flagged = Some(on);
                                }
                            }
                        }
                    }
                }
                state.notice = Some(
                    if removed {
                        "邮件已移走。"
                    } else {
                        "标记已更新。"
                    }
                    .into(),
                );
            }
        }
        Outcome::Sent { revision, warning } | Outcome::DraftSaved { revision, warning } => {
            if let Some(scope) = scope {
                if state
                    .drafts
                    .get(&scope.island)
                    .is_some_and(|d| d.revision == revision)
                {
                    state.drafts.remove(&scope.island);
                    state.writing = false;
                }
                if let Some(b) = state.boxes.get_mut(&scope.island) {
                    b.letter = None;
                    b.pages.clear();
                    b.list_revision = b.list_revision.wrapping_add(1);
                }
                state.notice = Some(warning.unwrap_or_else(|| {
                    if matches!(kind, Kind::Send(_)) {
                        "已发送"
                    } else {
                        "已存到草稿箱"
                    }
                    .into()
                }));
                state.refresh();
            }
        }
        Outcome::Settings(status) => {
            if let Some(scope) = scope {
                // A folder pinned or let go shows in the tabs; it needs no banner.
                let mut pinned = false;
                if let Some(b) = state.boxes.get_mut(&scope.island) {
                    let keep_name = b.status.as_ref().is_some_and(|old| {
                        old.name == status.name && b.name.text.trim() != old.name
                    });
                    let keep_signature = b.status.as_ref().is_some_and(|old| {
                        old.signature == status.signature && b.signature.text != old.signature
                    });
                    let unsaved_name = keep_name.then(|| b.name.clone());
                    let unsaved_signature = keep_signature.then(|| b.signature.clone());
                    pinned = b.status.as_ref().is_some_and(|old| old.pins != status.pins);
                    put_status(b, status);
                    if let Some(name) = unsaved_name {
                        b.name = name;
                    }
                    if let Some(signature) = unsaved_signature {
                        b.signature = signature;
                    }
                }
                state.sync_compose_format();
                if !pinned {
                    state.notice = Some("邮箱设置已保存。".into());
                }
            }
        }
        Outcome::DraftNotSubmitted {
            revision,
            was_uncertain,
            error,
        } => {
            if let Some(draft) = state.compose_mut().filter(|d| d.revision == revision) {
                draft.uncertain = was_uncertain;
                state.error = Some(error);
            }
        }
        Outcome::DraftFormatUnavailable {
            revision,
            was_uncertain,
        } => {
            if let Some(scope) = scope {
                if let Some(status) = state
                    .boxes
                    .get_mut(&scope.island)
                    .and_then(|b| b.status.as_mut())
                {
                    status.rich_text = false;
                }
                if let Some(draft) = state.compose_mut().filter(|d| d.revision == revision) {
                    draft.uncertain = was_uncertain;
                }
                state.sync_compose_format();
            }
        }
        Outcome::LoggedOut(islands) => {
            if let Some(scope) = scope {
                let was_settings_page = state
                    .ui_for(&scope.island)
                    .is_some_and(|ui| ui.settings_page);
                // The question said the draft goes too; signing out alone keeps it.
                if let Some(Confirmation::DeleteMailbox(_)) =
                    state.ui_mut(&scope.island).confirmation.take()
                {
                    state.drafts.remove(&scope.island);
                }
                state.forget_bot_binding(&scope.island);
                state.boxes.remove(&scope.island);
                let still_exists = islands.iter().any(|i| i["id"] == scope.island);
                if still_exists {
                    let ui = state.ui_mut(&scope.island);
                    ui.writing = false;
                    ui.login = LoginForm::default();
                } else {
                    state.uis.remove(&scope.island);
                }
                state.current = None;
                if was_settings_page && still_exists {
                    state.activate(Some(scope.island.clone()));
                    state.settings_page = true;
                    state.open(scope.island.clone());
                }
            }
            state.effects.push_back(MailEffect::Islands(islands));
            state.notice = Some("邮箱已退出，缓存与显示设置已清除。".into());
        }
        Outcome::Bot(bot) => {
            if let Some(scope) = scope
                && let Some(status) = state
                    .boxes
                    .get_mut(&scope.island)
                    .and_then(|b| b.status.as_mut())
            {
                status.bot = bot["id"].as_str().map(str::to_owned);
            }
            let id = bot["id"].as_str().map(str::to_owned);
            state.effects.push_back(MailEffect::Bot(bot));
            if let Some(id) = id {
                state.effects.push_back(MailEffect::SelectBot(id));
            }
            state.notice = Some("邮件助手已创建；它的发信、移动和删除仍需原有审批。".into());
        }
        Outcome::Grants { bot, boxes } => {
            // Each mailbox's own list follows, so its switches show the answer at once.
            for one in boxes.as_array().into_iter().flatten() {
                if let Some(bots) = one["island"]
                    .as_str()
                    .and_then(|id| state.boxes.get_mut(id))
                    .and_then(|b| b.status.as_mut())
                    .and_then(|status| status.bots.as_mut())
                {
                    bots.retain(|b| b != &bot);
                    if one["on"] == true {
                        bots.push(bot.clone());
                    }
                }
            }
        }
        Outcome::SavedAttachment(path) => {
            state.notice = Some(genmubot_client_core::i18n::t("已存到 {0}", &[&path]));
        }
        Outcome::Transferred {
            target,
            files,
            warning,
            retry,
        } => {
            if let Some(id) = files.first().and_then(|file| file["id"].as_str())
                && let Some((reference, account)) = state
                    .transfer_retry
                    .as_ref()
                    .filter(|transfer| transfer.target == target)
                    .map(|transfer| (transfer.reference.clone(), transfer.account.clone()))
            {
                state
                    .recent_exports
                    .push_front((reference, account, id.to_owned()));
                state
                    .recent_exports
                    .truncate(crate::attachments::MAX_DRAFT_FILES);
            }
            state.transfer_needs_retry = retry;
            state.transfer_reconcile_requested = false;
            if !retry {
                state.transfer_retry = None;
            }
            // The attachment showing up in the composer says it worked; only a problem is told.
            state.notice = warning.clone();
            state.effects.push_back(MailEffect::ChatAttachments {
                island: scope.map(|scope| scope.island.clone()).unwrap_or_default(),
                target,
                files,
                warning,
            });
        }
    }
}

fn complete(state: &mut MailState, reply: Reply) {
    state.busy = false;
    state.in_flight = None;
    let assistant = state.open_assistant == Some(reply.id);
    if assistant {
        state.open_assistant = None;
    }
    let kind = if matches!(reply.kind, Kind::Assistant) && !assistant {
        Kind::Read
    } else {
        reply.kind
    };
    match reply.result {
        Ok(outcome) => {
            if matches!(outcome, Outcome::Refreshed { .. })
                && let Some(scope) = reply.scope.as_ref().filter(|s| matching(state, s))
            {
                let b = state.boxes.get_mut(&scope.island).unwrap();
                // A successful read covers only changes already known when it was dispatched.
                if b.changes == reply.mail_changes {
                    b.behind = false;
                }
            }
            // A sign-in still out in the browser says nothing about what is on screen, and what
            // stopped a mailbox from going stays in its question.
            if !matches!(outcome, Outcome::Pending) && !matches!(kind, Kind::Approval) {
                let ui = match &reply.scope {
                    Some(scope) => state.ui_mut(&scope.island),
                    None => state.current_ui_mut(),
                };
                if !matches!(ui.confirmation, Some(Confirmation::DeleteMailbox(_))) {
                    ui.error = None;
                }
            }
            apply(state, reply.scope.as_ref(), kind, outcome);
        }
        // A failed status read belongs to the requesting card. End its
        // loading state without disturbing the mailbox the user is reading.
        Err(_) if matches!(kind, Kind::Approval) => {
            if let Some(scope) = reply.scope.as_ref().filter(|q| q.address.is_none())
                && state.session == Some(scope.session)
                && let Some(b) = state.boxes.get_mut(&scope.island)
                && b.revision == scope.revision
                && let Ok(path) = scope.approval_path(None)
                && let Some((asked, cached)) = b.approval_reads.get_mut(&path)
                && *asked == *scope
            {
                *cached = Some(serde_json::Value::Null);
            }
        }
        Err(error) => {
            let apply_error = |state: &mut MailState| {
                if matches!(reply.kind, Kind::Transfer) {
                    state.transfer_needs_retry = true;
                    state.transfer_reconcile_requested = false;
                }
                if let (Some(scope), Kind::Send(revision) | Kind::Draft(revision)) =
                    (reply.scope.as_ref(), reply.kind)
                    && let Some(draft) = state
                        .drafts
                        .get_mut(&scope.island)
                        .filter(|d| d.revision == revision)
                {
                    // It may have gone out before it failed; only a look at Sent and Drafts can tell.
                    draft.uncertain = true;
                    draft.checked_sent = false;
                }
                // Known limit: a fixed half minute between tries; back off further if a mailbox
                // that stays broken turns out to be asked too often.
                if let Some(b) = reply
                    .scope
                    .as_ref()
                    .and_then(|scope| state.boxes.get_mut(&scope.island))
                    .filter(|b| b.behind)
                {
                    b.retry_in = 12;
                }
                // It may have signed out before it failed: read what the question is about now.
                if matches!(reply.kind, Kind::Mutation)
                    && matches!(state.confirmation, Some(Confirmation::DeleteMailbox(_)))
                    && let Some(scope) = state.scope()
                {
                    state.enqueue(MailAction::ReadStatus(scope));
                }
                if matches!(reply.kind, Kind::Settings)
                    && let Some(b) = reply
                        .scope
                        .as_ref()
                        .and_then(|scope| state.boxes.get_mut(&scope.island))
                    && let Some(status) = b.status.as_ref()
                {
                    b.setting_roles = status
                        .folders
                        .clone()
                        .unwrap_or_else(|| ROLES.iter().map(|s| s.to_string()).collect());
                    b.unread_only = status.unread_only;
                }
                state.error = Some(error);
                if matches!(reply.kind, Kind::Login) {
                    // Known limit: one failed question ends the wait, though the browser may still
                    // finish; ask a few more times if flaky links to the server show up.
                    state.microsoft = None;
                    state.login.failed = true;
                }
            };
            if let Some(scope) = reply
                .scope
                .as_ref()
                .filter(|s| state.current.as_deref() != Some(s.island.as_str()))
            {
                state.with_active(Some(scope.island.clone()), |state| {
                    apply_error(state);
                    if state.login.failed {
                        state.login.clear_secret();
                    }
                });
            } else {
                apply_error(state);
            }
        }
    }
}

pub fn poll(state: &mut MailState, tx: &mut Tx) -> bool {
    RUNTIME.with(|runtime| {
        let mut runtime = runtime.borrow_mut();
        let api = runtime.api.as_ref().filter(|api| api.is_current()).cloned();
        let Some(api) = api else {
            if state.session.take().is_some() {
                state.clear_transient();
                for b in state.boxes.values_mut() {
                    b.pages.clear();
                    b.list_revision = b.list_revision.wrapping_add(1);
                    b.letter = None;
                    b.status = None;
                    b.folders.clear();
                    b.selected.clear();
                }
                state.error = Some("后台未连接；未发邮件草稿已保留。".into());
                return true;
            }
            return false;
        };
        let mut changed = false;
        if api
            .session()
            .is_some_and(|session| state.set_session(session))
        {
            if state.current.is_some() {
                state.refresh();
            }
            changed = true;
        }
        let epoch = runtime.epoch.load(Ordering::Acquire);
        let replies: Vec<_> = runtime
            .worker
            .as_ref()
            .map(|w| w.receive.try_iter().collect())
            .unwrap_or_default();
        for reply in replies {
            if reply.epoch != epoch || state.in_flight.as_ref().map(|job| job.id) != Some(reply.id)
            {
                continue;
            }
            complete(state, reply);
            changed = true;
        }
        if state.in_flight.is_none()
            && let Some(action) = state.actions.pop_front().or_else(|| microsoft_due(state))
        {
            if action
                .scope()
                .is_some_and(|s| Some(s.session) != api.session())
            {
                state.busy = !state.actions.is_empty();
                state.error = Some("后台已变化，请重新读取后手动操作。".into());
                return true;
            }
            let assistant = matches!(action, MailAction::ReadAssistant(_));
            // Asked behind the owner's back every two seconds: nothing dims for it.
            let quiet = matches!(action, MailAction::MicrosoftWait { .. });
            let context = match &action {
                MailAction::Send {
                    scope, revision, ..
                }
                | MailAction::SaveDraft {
                    scope, revision, ..
                } => Some((scope.island.clone(), *revision)),
                _ => None,
            };
            let id = state.next_job;
            state.next_job = state.next_job.wrapping_add(1).max(1);
            let owner = action.scope().map(|scope| scope.island.clone());
            let mail_changes = owner
                .as_ref()
                .and_then(|island| state.boxes.get(island)?.changes);
            let job = Job {
                id,
                epoch,
                api,
                mail_changes,
                action,
            };
            match runtime.worker() {
                Ok(worker) => match worker.send.try_send(job) {
                    Ok(()) => {
                        if assistant {
                            state.open_assistant = Some(id);
                        }
                        if let Some((island, revision)) = &context
                            && let Some(draft) = state
                                .drafts
                                .get_mut(island)
                                .filter(|d| d.revision == *revision)
                        {
                            draft.uncertain = true;
                            draft.checked_sent = false;
                        }
                        state.in_flight =
                            Some(InFlight::new(id, owner.filter(|_| !quiet), context));
                        state.busy = !quiet;
                        changed |= !quiet;
                    }
                    Err(TrySendError::Full(job)) => state.actions.push_front(job.action),
                    Err(TrySendError::Disconnected(_)) => {
                        runtime.worker = None;
                        state.busy = !state.actions.is_empty();
                        state.error = Some("邮箱线程停止，请重新打开后手动重试。".into());
                        changed = true;
                    }
                },
                Err(error) => {
                    state.busy = !state.actions.is_empty();
                    state.error = Some(error);
                    changed = true;
                }
            }
        }
        if state.busy || state.in_flight.is_some() || !state.actions.is_empty() {
            tx.wake_after(Duration::from_millis(100));
        } else if let Some(next) = microsoft_waits(state).map(|wait| wait.next).min() {
            tx.wake_after(
                next.saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(100)),
            );
        }
        changed
    })
}

#[cfg(test)]
mod tests;
