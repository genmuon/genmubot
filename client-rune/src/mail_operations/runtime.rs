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
fn offer_assistant(state: &mut MailState, island: &str, current: bool, open: bool) {
    if open {
        let bot = state
            .boxes
            .get(island)
            .and_then(|b| b.status.as_ref()?.bot.clone());
        match bot {
            Some(bot) => state.effects.push_back(MailEffect::SelectBot(bot)),
            None if current => {
                if let Some(scope) = state.scope().filter(|s| s.address.is_some()) {
                    state.confirmation = Some(Confirmation::MakeBot(scope));
                }
            }
            None => {}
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
    if make
        && current
        && let Some(scope) = state.scope()
    {
        state.confirmation = Some(Confirmation::MakeBot(scope));
    }
}

fn put_status(b: &mut Mailbox, status: MailStatus) {
    if b.status.as_ref().and_then(|s| s.address.as_ref()) != status.address.as_ref() {
        b.approval_reads.clear();
    }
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
    let previous = state.current.clone();
    // Reply ownership swaps below are not user navigation. Check the visible owner first.
    if matches!(kind, Kind::Assistant)
        && scope.is_none_or(|scope| previous.as_ref() != Some(&scope.island))
    {
        kind = Kind::Read;
    }
    if let Some(scope) = scope {
        state.activate(Some(scope.island.clone()));
    }
    apply_owned(state, scope, kind, outcome);
    if scope.is_some_and(|scope| previous.as_ref() != Some(&scope.island)) {
        state.activate(previous);
    }
}

fn apply_owned(state: &mut MailState, scope: Option<&Scope>, kind: Kind, outcome: Outcome) {
    let current = scope.is_none_or(|s| state.current.as_ref() == Some(&s.island));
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
                    if current {
                        ui.login = LoginForm::default();
                        ui.confirmation = None;
                    }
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
                    offer_assistant(state, &scope.island, current, open);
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
                offer_assistant(state, &scope.island, current, false);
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
                if current {
                    state.refresh();
                }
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
                if current {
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
        }
        Outcome::Sent { revision, warning } | Outcome::DraftSaved { revision, warning } => {
            if let Some(scope) = scope {
                if state
                    .drafts
                    .get(&scope.island)
                    .is_some_and(|d| d.revision == revision)
                {
                    state.drafts.remove(&scope.island);
                    if current {
                        state.writing = false;
                    }
                }
                if let Some(b) = state.boxes.get_mut(&scope.island) {
                    b.letter = None;
                    b.pages.clear();
                    b.list_revision = b.list_revision.wrapping_add(1);
                }
                if current {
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
        }
        Outcome::Settings(status) => {
            if let Some(scope) = scope {
                // A folder pinned or let go shows in the tabs; it needs no banner.
                let mut pinned = false;
                if let Some(b) = state.boxes.get_mut(&scope.island) {
                    pinned = b.status.as_ref().is_some_and(|old| old.pins != status.pins);
                    put_status(b, status);
                }
                state.sync_compose_format();
                if current && !pinned {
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
                    ui.settings = false;
                    ui.login = LoginForm::default();
                } else {
                    state.uis.remove(&scope.island);
                }
                if current {
                    state.current = None;
                    if was_settings_page && still_exists {
                        state.activate(Some(scope.island.clone()));
                        state.settings_page = true;
                        state.open(scope.island.clone());
                    }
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
    state.in_flight_owner = None;
    state.in_flight_draft = None;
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
        // The card asked, not the mailbox on screen: nothing there changes.
        Err(_) if matches!(kind, Kind::Approval) => {}
        Err(error) => {
            let previous = state.current.clone();
            if let Some(scope) = &reply.scope {
                state.activate(Some(scope.island.clone()));
            }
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
            state.error = Some(error);
            state.login.clear_secret();
            if matches!(reply.kind, Kind::Login) {
                // Known limit: one failed question ends the wait, though the browser may still
                // finish; ask a few more times if flaky links to the server show up.
                state.microsoft = None;
            }
            if reply
                .scope
                .as_ref()
                .is_some_and(|scope| previous.as_ref() != Some(&scope.island))
            {
                state.activate(previous);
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
            if reply.epoch != epoch || state.in_flight != Some(reply.id) {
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
                        state.in_flight = Some(id);
                        state.in_flight_owner = owner.filter(|_| !quiet);
                        state.in_flight_draft = context;
                        if let Some((island, revision)) = &state.in_flight_draft
                            && let Some(draft) = state
                                .drafts
                                .get_mut(island)
                                .filter(|d| d.revision == *revision)
                        {
                            draft.uncertain = true;
                            draft.checked_sent = false;
                        }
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
mod tests {
    use super::*;

    fn mailbox() -> MailState {
        let mut state = MailState {
            session: Some(7),
            current: Some("mail-1".into()),
            ..Default::default()
        };
        state.boxes.insert(
            "mail-1".into(),
            Mailbox {
                status: Some(MailStatus {
                    address: Some("owner@example.invalid".into()),
                    bot: Some("assistant".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        state.open_assistant = Some(1);
        state.in_flight = Some(1);
        state.in_flight_owner = Some("mail-1".into());
        state
    }
    #[test]
    fn an_in_flight_preview_cannot_reset_the_filter_opened_from_a_bookmark() {
        let mut state = mailbox();
        let read = |state: &MailState, folder: &str, filter| {
            reply(
                state,
                Kind::Read,
                Ok(Outcome::Refreshed {
                    status: status(state),
                    folders: vec![],
                    page: Some(Page::default()),
                    folder: folder.into(),
                    filter,
                }),
            )
        };
        let stale = read(&state, "INBOX", Filter::All);
        state.open_filter("Archive".into(), Filter::Unread);
        complete(&mut state, stale);
        assert_eq!(state.mailbox().unwrap().folder, "Archive");
        assert!(state.mailbox().unwrap().page().is_none());
        let requested = state.actions.pop_front().unwrap();
        let current = read(&state, "Archive", Filter::Unread);
        assert_eq!(requested.scope(), current.scope.as_ref());
        complete(&mut state, current);
        let b = state.mailbox().unwrap();
        assert_eq!(b.filter, Filter::Unread);
        assert!(b.page().is_some());
        assert!(!state.busy_for("mail-1") && !state.busy);
    }

    #[test]
    fn a_saved_filter_updates_its_own_folder_only_while_the_mailbox_still_matches() {
        let mut state = mailbox();
        let b = state.mailbox_mut().unwrap();
        b.needs_refresh = false;
        b.folders.push(Folder {
            name: "Archive".into(),
            label: "Archive".into(),
            role: None,
        });
        let key = Mailbox::list_key("Archive", Filter::Unread, "");
        let source = state.folder_scope("mail-1", "Archive").unwrap();
        assert!(state.folder_scope("mail-1", "Missing").is_none());
        let update = |s: &mut MailState| {
            apply(
                s,
                Some(&source),
                Kind::Read,
                Outcome::Listed {
                    key: key.clone(),
                    page: Page::default(),
                    skip: 0,
                },
            )
        };
        update(&mut state);
        assert_eq!(state.mailbox().unwrap().folder, "INBOX");
        assert!(state.mailbox_mut().unwrap().pages.remove(&key).is_some());
        state.mailbox_mut().unwrap().revision += 1;
        update(&mut state);
        assert!(state.mailbox().unwrap().pages.is_empty());
        state.mailbox_mut().unwrap().revision -= 1;
        state
            .mailbox_mut()
            .unwrap()
            .status
            .as_mut()
            .unwrap()
            .address = Some("another@example.invalid".into());
        update(&mut state);
        assert!(state.mailbox().unwrap().pages.is_empty());
    }
    fn reply(state: &MailState, kind: Kind, result: Result<Outcome, String>) -> Reply {
        Reply {
            id: 1,
            epoch: 1,
            scope: state.scope(),
            kind,
            mail_changes: state.mailbox().and_then(|b| b.changes),
            result,
        }
    }
    fn status(state: &MailState) -> MailStatus {
        state.boxes["mail-1"].status.clone().unwrap()
    }
    fn no_navigation(state: &MailState) {
        assert!(
            !state
                .effects
                .iter()
                .any(|e| matches!(e, MailEffect::SelectBot(_)))
        );
        assert!(state.confirmation.is_none());
    }

    #[test]
    fn a_new_letter_click_supersedes_an_in_flight_body_read() {
        let mut state = mailbox();
        let b = state.mailbox_mut().unwrap();
        b.pages.insert(
            b.key(),
            Page {
                list: vec![Summary {
                    id: "41".into(),
                    seen: Some(false),
                    ..Default::default()
                }],
                more: false,
            },
        );
        let opened = |state: &MailState, id: &str| {
            reply(
                state,
                Kind::Read,
                Ok(Outcome::Read(
                    Letter {
                        id: id.into(),
                        seen: Some(true),
                        ..Default::default()
                    },
                    None,
                )),
            )
        };
        let first = opened(&state, "41");
        state.read("42".into());
        complete(&mut state, first);
        let b = state.mailbox().unwrap();
        assert_eq!(b.page().unwrap().list[0].seen, Some(true));
        assert!(b.letter.is_none());
        assert!(state.effects.is_empty());

        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::Letter { id, .. }) if id == "42"
        ));
        let second = opened(&state, "42");
        complete(&mut state, second);
        assert_eq!(state.mailbox().unwrap().letter.as_ref().unwrap().id, "42");
        assert!(
            matches!(state.effects.pop_front(), Some(MailEffect::Opened(island)) if island == "mail-1")
        );
    }

    #[test]
    fn reading_inbox_updates_only_its_folder_and_unread_filter() {
        let mut state = mailbox();
        let b = state.mailbox_mut().unwrap();
        let unread = Page {
            list: vec![Summary {
                id: "7".into(),
                seen: Some(false),
                ..Default::default()
            }],
            more: false,
        };
        for key in ["INBOX\0All\0", "INBOX\0Unread\0", "Archive\0All\0"] {
            b.pages.insert(key.into(), unread.clone());
        }
        let done = reply(
            &state,
            Kind::Read,
            Ok(Outcome::Read(
                Letter {
                    id: "7".into(),
                    seen: Some(true),
                    ..Default::default()
                },
                None,
            )),
        );
        complete(&mut state, done);
        let pages = &state.mailbox().unwrap().pages;
        assert_eq!(pages["INBOX\0All\0"].list[0].seen, Some(true));
        assert!(pages["INBOX\0Unread\0"].list.is_empty());
        assert_eq!(pages["Archive\0All\0"].list[0].seen, Some(false));
    }

    #[test]
    fn a_local_reply_does_not_consume_a_remote_mailbox_change() {
        for (mutate, during) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut state = mailbox();
            let list = |count| [serde_json::json!({"id":"mail-1","mail_changes":count})];
            let summary = |id: &str, date: &str, seen| {
                serde_json::from_value::<Summary>(serde_json::json!({
                    "id":id,"date":date,"seen":seen
                }))
                .unwrap()
            };
            let b = state.mailbox_mut().unwrap();
            b.pages.insert(
                b.key(),
                Page {
                    list: vec![
                        summary("remote", "3", false),
                        summary("local", "2", false),
                        summary("older", "1", false),
                    ],
                    more: true,
                },
            );
            b.selected.insert("local".into());
            b.letter = Some(Letter {
                id: "local".into(),
                ..Default::default()
            });
            state.changed_elsewhere(&list(5));
            let outcome = if mutate {
                Outcome::Changed {
                    ids: vec!["local".into()],
                    seen: Some(true),
                    flagged: None,
                    removed: false,
                }
            } else {
                Outcome::Status(status(&state))
            };
            let done = reply(&state, Kind::Read, Ok(outcome));
            let count = if mutate { 7 } else { 6 };
            if during {
                state.changed_elsewhere(&list(count));
                assert!(state.actions.is_empty());
            }
            complete(&mut state, done);
            let selected = state.mailbox().unwrap().selected.clone();
            state.changed_elsewhere(&list(count));
            assert!(
                matches!(state.actions.pop_front(), Some(MailAction::Refresh { .. })),
                "a remote change around a local reply must refresh the visible list"
            );
            let done = reply(
                &state,
                Kind::Read,
                Ok(Outcome::Refreshed {
                    status: status(&state),
                    folders: vec![],
                    page: Some(Page {
                        list: vec![
                            summary("remote", "3", true),
                            summary("local", "2", mutate),
                            summary("older", "1", true),
                        ],
                        more: true,
                    }),
                    folder: "INBOX".into(),
                    filter: Filter::All,
                }),
            );
            complete(&mut state, done);
            let b = state.mailbox().unwrap();
            let page = &b.pages[&b.key()];
            assert_eq!(
                page.list
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<Vec<_>>(),
                ["remote", "local", "older"]
            );
            assert_eq!(page.list[0].seen, Some(true));
            assert_eq!(page.list[1].seen, Some(mutate));
            assert_eq!(page.list[2].seen, Some(true));
            assert!(page.more);
            assert_eq!(b.selected, selected);
            assert_eq!(b.letter.as_ref().unwrap().id, "local");
            assert!(!b.behind);
            state.changed_elsewhere(&list(count));
            assert!(state.actions.is_empty());
        }
    }

    #[test]
    fn a_refresh_does_not_consume_a_newer_mailbox_change() {
        let mut state = mailbox();
        state.in_flight = None;
        let list = |count| [serde_json::json!({"id":"mail-1","mail_changes":count})];
        state.changed_elsewhere(&list(5));
        state.changed_elsewhere(&list(6));
        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::Refresh { .. })
        ));
        let done = reply(
            &state,
            Kind::Read,
            Ok(Outcome::Refreshed {
                status: status(&state),
                folders: vec![],
                page: None,
                folder: "INBOX".into(),
                filter: Filter::All,
            }),
        );
        state.in_flight = Some(done.id);
        state.changed_elsewhere(&list(7));
        complete(&mut state, done);
        state.changed_elsewhere(&list(7));
        assert!(
            matches!(state.actions.pop_front(), Some(MailAction::Refresh { .. })),
            "a change observed during refresh must trigger another list read"
        );
        let done = reply(
            &state,
            Kind::Read,
            Ok(Outcome::Refreshed {
                status: status(&state),
                folders: vec![],
                page: None,
                folder: "INBOX".into(),
                filter: Filter::All,
            }),
        );
        complete(&mut state, done);
        state.changed_elsewhere(&list(7));
        assert!(state.actions.is_empty() && !state.mailbox().unwrap().behind);
    }

    #[test]
    fn a_refresh_reply_preserves_settings_opened_while_it_was_in_flight() {
        let mut state = mailbox();
        let done = reply(
            &state,
            Kind::Read,
            Ok(Outcome::Refreshed {
                status: status(&state),
                folders: vec![],
                page: None,
                folder: "INBOX".into(),
                filter: Filter::All,
            }),
        );
        state.settings_page = true;
        let b = state.mailbox_mut().unwrap();
        b.name = TextEdit::new("unsaved name");
        b.signature = TextEdit::new("unsaved signature");
        complete(&mut state, done);
        let b = state.mailbox().unwrap();
        assert_eq!(b.name.text, "unsaved name");
        assert_eq!(b.signature.text, "unsaved signature");
        assert!(b.behind);
        state.settings_page = false;
        state.changed_elsewhere(&[]);
        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::Refresh { .. })
        ));
    }

    #[test]
    fn a_mailbox_changed_on_another_device_reads_its_list_again() {
        let list =
            |count: u64| [serde_json::json!({"id":"mail-1","kind":"mail","mail_changes":count})];
        let read = |state: &mut MailState, result: Result<(), &str>| {
            assert!(matches!(
                state.actions.pop_front(),
                Some(MailAction::Refresh { .. })
            ));
            let result = result
                .map(|()| Outcome::Refreshed {
                    status: status(state),
                    folders: vec![],
                    page: None,
                    folder: "INBOX".into(),
                    filter: Filter::All,
                })
                .map_err(str::to_owned);
            let done = reply(state, Kind::Read, result);
            complete(state, done);
        };
        let mut state = mailbox();
        state.in_flight = None;
        state.in_flight_owner = None;
        // The first count seen is where this device starts from.
        state.changed_elsewhere(&list(5));
        state.changed_elsewhere(&list(5));
        assert!(state.actions.is_empty());
        // It moved with nothing of ours going on: read on another device, or by a Bot.
        state.changed_elsewhere(&list(6));
        // The read failed: the list is still behind, and is asked for again after a wait.
        read(&mut state, Err("imap down"));
        assert!(state.boxes["mail-1"].behind);
        for _ in 0..12 {
            state.changed_elsewhere(&list(6));
            assert!(state.actions.is_empty());
        }
        state.changed_elsewhere(&list(6));
        read(&mut state, Ok(()));
        assert!(!state.boxes["mail-1"].behind);
        state.changed_elsewhere(&list(6));
        assert!(state.actions.is_empty());
        // Even a local operation cannot rule out a simultaneous remote change.
        let opened = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
        complete(&mut state, opened);
        state.changed_elsewhere(&list(7));
        read(&mut state, Ok(()));
        // A count received during a request is remembered until the mailbox is free.
        state.in_flight = Some(2);
        state.changed_elsewhere(&list(8));
        state.in_flight = None;
        state.changed_elsewhere(&list(8));
        read(&mut state, Ok(()));
        // The settings page keeps what is being typed: the list is read once it is left.
        state.settings_page = true;
        state.changed_elsewhere(&list(9));
        assert!(state.actions.is_empty() && state.boxes["mail-1"].behind);
        state.settings_page = false;
        state.changed_elsewhere(&list(9));
        read(&mut state, Ok(()));
        assert!(!state.boxes["mail-1"].behind);
        // Back from another app, where a letter may have been read: the list is read again.
        state.changed_elsewhere(&list(9));
        assert!(state.actions.is_empty());
        state.refocused();
        state.changed_elsewhere(&list(9));
        read(&mut state, Ok(()));
        // A mailbox not on screen waits; opening it reads it anyway.
        state.current = None;
        state.changed_elsewhere(&list(10));
        assert!(state.actions.is_empty() && state.boxes["mail-1"].behind);
    }

    #[test]
    fn a_visible_mailbox_rechecks_the_provider_without_a_local_change() {
        let mut state = mailbox();
        state.in_flight = None;
        let b = state.mailbox_mut().unwrap();
        b.changes = Some(5);
        b.last_list = Some(Instant::now() - Duration::from_secs(120));
        state.changed_elsewhere(&[serde_json::json!({"id":"mail-1","mail_changes":5})]);
        assert!(matches!(
            state.actions.front(),
            Some(MailAction::Refresh { .. })
        ));
    }

    #[test]
    fn a_request_for_one_mailbox_does_not_hide_a_change_to_another() {
        let list = |a: u64, b: u64| {
            [
                serde_json::json!({"id":"mail-1","kind":"mail","mail_changes":a}),
                serde_json::json!({"id":"mail-2","kind":"mail","mail_changes":b}),
            ]
        };
        let mut state = mailbox();
        state.boxes.insert("mail-2".into(), Mailbox::default());
        state.changed_elsewhere(&list(1, 1));
        // Ours is out to the first mailbox while the second is read on another device.
        state.changed_elsewhere(&list(2, 2));
        assert!(state.boxes["mail-1"].behind && state.boxes["mail-2"].behind);
        // Back, and the second mailbox is now the one on screen: it reads its list again.
        let done = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
        complete(&mut state, done);
        state.current = Some("mail-2".into());
        state.changed_elsewhere(&list(2, 2));
        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::Refresh { scope, .. }) if scope.island == "mail-2"
        ));
    }

    #[test]
    fn attachment_read_failure_allows_retry_without_replaying_an_uncertain_send() {
        let mut state = mailbox();
        let mut draft = Compose::new(DraftData::default());
        let revision = draft.revision;
        draft.uncertain = true;
        state.drafts.insert("mail-1".into(), draft);
        for was_uncertain in [true, false] {
            let result = reply(
                &state,
                Kind::Send(revision),
                Ok(Outcome::DraftNotSubmitted {
                    revision,
                    was_uncertain,
                    error: "file unavailable".into(),
                }),
            );
            complete(&mut state, result);
            assert_eq!(state.drafts["mail-1"].uncertain, was_uncertain);
            assert_eq!(state.error.as_deref(), Some("file unavailable"));
        }
    }

    #[test]
    fn a_send_that_timed_out_in_japanese_waits_for_a_look_at_sent() {
        let mut state = mailbox();
        state
            .drafts
            .insert("mail-1".into(), Compose::new(DraftData::default()));
        // api.rs's timed-out write as a Japanese UI shows it.
        let timeout = "リクエストがタイムアウトし、操作の結果は不明です。まず最新の状態を確認してください。再試行する場合は、内容を変えずに手動でやり直してください。";
        let revision = state.drafts["mail-1"].revision;
        let failed = reply(&state, Kind::Send(revision), Err(timeout.into()));
        complete(&mut state, failed);
        let draft = &state.drafts["mail-1"];
        assert!(draft.uncertain && !draft.checked_sent);
    }

    #[test]
    fn failed_assistant_read_cannot_be_consumed_by_a_later_refresh() {
        let mut state = mailbox();
        let failed = reply(&state, Kind::Assistant, Err("status read failed".into()));
        complete(&mut state, failed);
        assert!(state.open_assistant.is_none());
        let refreshed = Outcome::Refreshed {
            status: status(&state),
            folders: vec![],
            page: None,
            folder: "INBOX".into(),
            filter: Filter::All,
        };
        let refreshed = reply(&state, Kind::Read, Ok(refreshed));
        complete(&mut state, refreshed);
        no_navigation(&state);
    }

    #[test]
    fn only_the_requested_read_can_open_or_offer_the_assistant() {
        for bot in [Some("assistant".to_owned()), None] {
            let mut state = mailbox();
            let ordinary = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
            let ordinary = Reply { id: 2, ..ordinary };
            complete(&mut state, ordinary);
            no_navigation(&state);
            assert_eq!(state.open_assistant, Some(1));
            let mut latest = status(&state);
            latest.bot = bot.clone();
            let requested = reply(&state, Kind::Assistant, Ok(Outcome::Status(latest)));
            complete(&mut state, requested);
            assert!(state.open_assistant.is_none());
            assert_eq!(
                state
                    .effects
                    .iter()
                    .any(|e| matches!(e, MailEffect::SelectBot(id) if id == "assistant")),
                bot.is_some()
            );
            assert_eq!(
                matches!(state.confirmation, Some(Confirmation::MakeBot(_))),
                bot.is_none()
            );
        }
    }

    #[test]
    fn hide_cancels_both_queued_and_dispatched_assistant_reads() {
        let mut state = mailbox();
        let scope = state.scope().unwrap();
        state
            .actions
            .push_back(MailAction::ReadAssistant(scope.clone()));
        state.actions.push_back(MailAction::ReadStatus(scope));
        let late = reply(&state, Kind::Assistant, Ok(Outcome::Status(status(&state))));
        state.hide();
        assert!(state.open_assistant.is_none());
        assert!(matches!(
            state.actions.front(),
            Some(MailAction::ReadStatus(_))
        ));
        assert_eq!(state.actions.len(), 1);
        complete(&mut state, late);
        no_navigation(&state);
    }

    #[test]
    fn leaving_mailbox_cancels_navigation_even_if_the_reply_updates_its_cache() {
        let mut state = mailbox();
        let late = reply(&state, Kind::Assistant, Ok(Outcome::Status(status(&state))));
        state.open("mail-2".into());
        complete(&mut state, late);
        assert_eq!(state.current.as_deref(), Some("mail-2"));
        assert!(state.open_assistant.is_none());
        no_navigation(&state);
    }

    #[test]
    fn hiding_before_dispatch_does_not_leave_mail_busy() {
        let mut state = mailbox();
        state.in_flight = None;
        let scope = state.scope().unwrap();
        state.enqueue(MailAction::ReadAssistant(scope));
        state.hide();
        assert!(state.actions.is_empty());
        assert!(!state.busy);
        assert!(state.open_assistant.is_none());
    }

    #[test]
    fn a_microsoft_sign_in_waits_on_the_browser_in_its_own_mailbox() {
        let mut state = mailbox();
        state.open_assistant = None;
        let scope = state.scope().unwrap();
        let page = || Outcome::Authorization {
            url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?state=attempt"
                .parse()
                .unwrap(),
            state: "attempt".into(),
            address: "owner@example.invalid".into(),
        };
        let answer = |result| Reply {
            id: 1,
            epoch: 1,
            scope: Some(scope.clone()),
            kind: Kind::Login,
            mail_changes: None,
            result,
        };
        // A page for a mailbox that has changed since it was asked for opens nothing.
        let mut stale = scope.clone();
        stale.revision += 1;
        apply(&mut state, Some(&stale), Kind::Login, page());
        assert!(state.microsoft.is_none());

        complete(&mut state, answer(Ok(page())));
        assert_eq!(
            state.microsoft.as_ref().unwrap().address,
            "owner@example.invalid"
        );
        assert!(microsoft_due(&mut state).is_none(), "not asked at once");

        // The wait is its mailbox's, whichever one is on screen.
        state.activate(Some("mail-2".into()));
        fn waiting(state: &mut MailState) -> &mut MailUi {
            state.ui_mut("mail-1")
        }
        waiting(&mut state).microsoft.as_mut().unwrap().next = Instant::now();
        let Some(MailAction::MicrosoftWait {
            scope: asked,
            state: attempt,
        }) = microsoft_due(&mut state)
        else {
            panic!("a sign-in that is due is asked about");
        };
        assert_eq!(
            (asked.island.as_str(), attempt.as_str()),
            ("mail-1", "attempt")
        );
        assert!(microsoft_due(&mut state).is_none(), "nor twice in a row");

        // Still out in the browser: what is on screen stays as it is.
        state.error = Some("别处的报错".into());
        complete(&mut state, answer(Ok(Outcome::Pending)));
        assert_eq!(state.error.as_deref(), Some("别处的报错"));
        assert!(waiting(&mut state).microsoft.is_some());

        // The server gave up on it: the wait ends where it began, with the reason.
        complete(&mut state, answer(Err("这次登录已经过期，重新开始".into())));
        assert_eq!(state.current.as_deref(), Some("mail-2"));
        assert!(waiting(&mut state).microsoft.is_none());
        assert_eq!(
            waiting(&mut state).error.as_deref(),
            Some("这次登录已经过期，重新开始")
        );
        assert_eq!(state.error.as_deref(), Some("别处的报错"));

        // Back signed in: the same end as a password login, and the wait is over.
        state.activate(Some("mail-1".into()));
        complete(&mut state, answer(Ok(page())));
        assert!(state.microsoft.is_some());
        complete(&mut state, answer(Ok(Outcome::Islands(vec![]))));
        assert!(state.microsoft.is_none());
        assert_eq!(state.offer_bot.as_deref(), Some("mail-1"));
        assert!(matches!(
            state.actions.front(),
            Some(MailAction::Refresh { .. })
        ));

        // A backend that restarted knows nothing of the attempt.
        state.actions.clear();
        let scope = state.scope().unwrap();
        apply(&mut state, Some(&scope), Kind::Login, page());
        assert!(state.microsoft.is_some());
        assert!(state.set_session(8));
        assert!(state.microsoft.is_none());
    }

    #[test]
    fn a_question_about_deleting_a_mailbox_stays_until_it_is_gone() {
        let asked = |state: &MailState| match &state.confirmation {
            Some(Confirmation::DeleteMailbox(scope)) => Some(scope.address.clone()),
            _ => None,
        };
        let mut state = mailbox();
        state.open_assistant = None;
        state.in_flight = None;
        state.drafts.insert(
            "mail-1".into(),
            Compose::new(DraftData {
                text: "未发".into(),
                ..Default::default()
            }),
        );
        state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
        let unread = reply(&state, Kind::Read, Err("读不到".into()));
        complete(&mut state, unread);
        assert!(state.actions.is_empty(), "a failed read is not repeated");
        state.confirm().unwrap();
        state.confirm().unwrap();
        assert_eq!(state.actions.len(), 1, "a second click sends nothing");
        state.actions.clear();

        // It signed out, but the widget could not be deleted: the question stays with the
        // reason and asks about the empty mailbox that is left.
        let failed = reply(&state, Kind::Mutation, Err("删不掉".into()));
        complete(&mut state, failed);
        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::ReadStatus(_))
        ));
        let left = Ok(Outcome::Status(MailStatus::default()));
        let left = reply(&state, Kind::Read, left);
        complete(&mut state, left);
        // Coming back to the window reads the list again, but not behind the question.
        state.refocused();
        state.refresh_changed("mail-1");
        assert!(state.actions.is_empty());
        assert_eq!(asked(&state), Some(None));
        assert_eq!(state.error.as_deref(), Some("删不掉"));
        assert!(state.drafts.contains_key("mail-1"));

        state.confirm().unwrap();
        assert!(state.error.is_none());
        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::DeleteMailbox(scope)) if scope.address.is_none()
        ));
        let gone = reply(&state, Kind::Mutation, Ok(Outcome::LoggedOut(vec![])));
        complete(&mut state, gone);
        assert!(!state.confirming() && state.boxes.is_empty() && state.drafts.is_empty());
    }

    #[test]
    fn signing_back_into_the_same_mailbox_cancels_deletion_and_keeps_the_draft() {
        let mut state = mailbox();
        state.drafts.insert(
            "mail-1".into(),
            Compose::new(DraftData {
                text: "unfinished".into(),
                ..Default::default()
            }),
        );
        state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
        let mut again = status(&state);
        again.login_id = "new".into();
        let changed = reply(&state, Kind::Read, Ok(Outcome::Status(again)));
        complete(&mut state, changed);
        assert!(!state.confirming());
        assert!(state.drafts.contains_key("mail-1"));
    }

    #[test]
    fn a_question_about_deleting_a_mailbox_learns_its_account_but_never_turns_to_another() {
        let mut state = mailbox();
        let known = status(&state);
        let mut other = known.clone();
        other.address = Some("other@example.invalid".into());
        state.boxes.insert("mail-1".into(), Mailbox::default());
        state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
        let read = reply(&state, Kind::Read, Ok(Outcome::Status(known.clone())));
        complete(&mut state, read);
        assert!(matches!(
            &state.confirmation,
            Some(Confirmation::DeleteMailbox(asked)) if asked.address == known.address
        ));
        // Its letters are still to be read when it is opened.
        assert!(state.boxes["mail-1"].needs_refresh);
        let changed = reply(&state, Kind::Read, Ok(Outcome::Status(other)));
        complete(&mut state, changed);
        assert!(!state.confirming());

        // An empty mailbox has no letters, and reading them would close the question.
        state.boxes.insert("mail-1".into(), Mailbox::default());
        state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
        let empty = Ok(Outcome::Status(MailStatus::default()));
        let empty = reply(&state, Kind::Read, empty);
        complete(&mut state, empty);
        assert!(state.confirming() && !state.boxes["mail-1"].needs_refresh);

        // Left before the answer, the question does not come back, and the letters of a mailbox
        // that was not known are still to be read. What Settings or the chat reads is not that.
        for (before, kind, settings, unread) in [
            (None, Kind::Read, false, true),
            (Some(known.clone()), Kind::Read, false, false),
            (None, Kind::Read, true, false),
            (None, Kind::Approval, false, false),
        ] {
            let mailbox = Mailbox {
                status: before,
                ..Mailbox::default()
            };
            state.boxes.insert("mail-1".into(), mailbox);
            state.confirmation = None;
            state.settings_page = settings;
            let late = reply(&state, kind, Ok(Outcome::Status(known.clone())));
            complete(&mut state, late);
            assert!(!state.confirming());
            assert_eq!(state.boxes["mail-1"].needs_refresh, unread);
        }
    }

    #[test]
    fn changed_account_does_not_open_another_accounts_assistant() {
        let mut state = mailbox();
        let mut changed = status(&state);
        changed.address = Some("other@example.invalid".into());
        let changed = reply(&state, Kind::Assistant, Ok(Outcome::Status(changed)));
        complete(&mut state, changed);
        no_navigation(&state);
    }

    #[test]
    fn an_approval_read_leaves_the_mailbox_on_screen_as_it_is() {
        let mut state = mailbox();
        state.error = Some("没发出去".into());
        state.notice = Some("已保存".into());
        let kept = |state: &MailState| {
            state.error.as_deref() == Some("没发出去") && state.notice.as_deref() == Some("已保存")
        };
        let asked = state.scope().unwrap();
        state.read_approval(asked.clone(), Some("7".into()));
        let action = state.actions.back().unwrap();
        assert!(matches!(action, MailAction::ReadApproval { .. }));
        assert!(matches!(kind(action), Kind::Approval));
        assert!(kept(&state));
        let path = asked.approval_path(Some("7")).unwrap();
        let read = Outcome::Approval {
            path: path.clone(),
            value: serde_json::Value::Null,
        };
        let read = reply(&state, Kind::Approval, Ok(read));
        complete(&mut state, read);
        assert!(kept(&state));
        assert!(state.boxes["mail-1"].approval_reads[&path].1.is_some());
        state.in_flight = Some(1);
        let failed = reply(&state, Kind::Approval, Err("读不到".into()));
        complete(&mut state, failed);
        assert!(kept(&state));
        assert_eq!(state.current.as_deref(), Some("mail-1"));

        // A read the mailbox itself asked for still reports its failure and clears it.
        state.in_flight = Some(1);
        let failed = reply(&state, Kind::Read, Err("读不到".into()));
        complete(&mut state, failed);
        assert_eq!(state.error.as_deref(), Some("读不到"));
        state.in_flight = Some(1);
        let read = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
        complete(&mut state, read);
        assert!(state.error.is_none());
    }

    #[test]
    fn a_successful_read_clears_only_its_own_mailbox_error() {
        let mut state = mailbox();
        state.error = Some("First read failed".into());
        let read = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));

        state.boxes.insert("mail-2".into(), Mailbox::default());
        state.activate(Some("mail-2".into()));
        state.error = Some("Second read failed".into());
        complete(&mut state, read);

        assert_eq!(state.current.as_deref(), Some("mail-2"));
        assert_eq!(state.error.as_deref(), Some("Second read failed"));
        assert!(state.ui_for("mail-1").unwrap().error.is_none());
    }

    #[test]
    fn an_approval_read_for_another_mailbox_touches_neither() {
        let mut state = mailbox();
        // reply() takes the scope on screen: keep the one the card asked with.
        let asked = state.scope().unwrap();
        let read = Outcome::Approval {
            path: asked.approval_path(Some("7")).unwrap(),
            value: serde_json::Value::Null,
        };
        state.boxes.insert("mail-2".into(), Mailbox::default());
        state.activate(Some("mail-2".into()));
        state.error = Some("别处的报错".into());
        for result in [Ok(read), Err("读不到".into())] {
            state.in_flight = Some(1);
            let answer = Reply {
                scope: Some(asked.clone()),
                ..reply(&state, Kind::Approval, result)
            };
            complete(&mut state, answer);
            assert_eq!(state.current.as_deref(), Some("mail-2"));
            assert_eq!(state.error.as_deref(), Some("别处的报错"));
            assert!(state.ui_for("mail-1").unwrap().error.is_none());
        }
    }

    #[test]
    fn an_approval_read_that_first_learns_the_account_is_still_the_cards() {
        let mut state = mailbox();
        let known = status(&state);
        state.boxes.get_mut("mail-1").unwrap().status = None;
        state.error = Some("没发出去".into());
        let asked = state.scope().unwrap();
        state.read_approval(asked, Some("7".into()));
        let action = state.actions.back().unwrap();
        assert!(
            matches!(action, MailAction::ReadApproval { scope, .. } if scope.address.is_none())
        );
        assert!(matches!(kind(action), Kind::Approval));
        let learned = reply(&state, Kind::Approval, Ok(Outcome::Status(known)));
        complete(&mut state, learned);
        assert_eq!(state.error.as_deref(), Some("没发出去"));
        assert!(state.boxes["mail-1"].status.is_some());
    }
}
