//! The chat's side panel: beside the chat, what this conversation holds at a glance (pending
//! questions, task progress, recent cards, bookmarks, and files), plus quick inline Bot rename,
//! avatar editing, and a one-click gear to open the two-column Bot settings dialog.
use super::*;
use std::collections::HashSet;

pub(super) mod recent;

pub(super) const WIDTH: f32 = 280.0;
const DEV_TAB_WIDTH: f32 = 460.0;
const PANEL_PAD: f32 = 8.0;
const BODY_PAD: f32 = 4.0;
/// Each section is one card; its rows stand close, `ROW_INSET` in from the card's edge.
const SECTION_GAP: f32 = 8.0;
const TURN_GAP: f32 = 8.0;
const ROW_INSET: f32 = 4.0;
const ROW_GAP: f32 = 2.0;
const MIN_WIDTH: f32 = 280.0;
const MAX_WIDTH: f32 = 640.0;
const MIN_HEIGHT: f32 = 240.0;
/// How far an edge's grip reaches into the panel; the corner's is 10 square.
const GRIP: f32 = 6.0;
const CORNER: f32 = 10.0;

fn selected_bot(s: &State) -> Option<&Value> {
    let id = s.selected.as_deref()?;
    s.bots.iter().find(|bot| bot["id"].as_str() == Some(id))
}

pub(super) fn can_show_changes(s: &State) -> bool {
    changes_eligible(s, selected_bot(s))
}

fn changes_eligible(s: &State, bot: Option<&Value>) -> bool {
    crate::capabilities::chat_side_dev_tabs(s) && super::conversation::context_eligible(bot, false)
}

fn width_bounds(s: &State) -> (f32, f32) {
    let window_w = super::island_dock::window_width(s);
    if window_w <= 0.0 {
        return (MIN_WIDTH, MAX_WIDTH);
    }
    let left_reserve = (super::island_dock::rail_width(s) + 20.0).min(window_w * 0.25);
    let max_w = (window_w - left_reserve - 10.0).clamp(180.0, MAX_WIDTH);
    (MIN_WIDTH.min(max_w), max_w)
}

fn is_wide_tab(s: &State) -> bool {
    use crate::model::ChatSideTab;
    matches!(
        s.chat_side_tab,
        ChatSideTab::Terminal | ChatSideTab::Browser
    ) && shown_tab(s) == s.chat_side_tab
}

pub(super) fn width(s: &State) -> f32 {
    let (min_w, max_w) = width_bounds(s);
    let wide = is_wide_tab(s);
    let custom = if wide {
        s.chat_side_wide_width
    } else {
        s.chat_side_width
    };
    if custom > 0.0 && crate::capabilities::chat_side_resizable(s) {
        return custom.clamp(min_w, max_w);
    }
    let base = if wide { DEV_TAB_WIDTH } else { WIDTH };
    base.clamp(min_w, max_w)
}

pub(super) fn thread_picker_width(s: &State) -> f32 {
    width(s) - 2.0 * (PANEL_PAD + BODY_PAD)
}

pub(crate) fn virtual_browser_bot_id(s: &State) -> Option<String> {
    if !s.virtual_browser_active() {
        return None;
    }
    let from_surface = s
        .virtual_browser
        .as_ref()
        .and_then(|vb| vb["surface_id"].as_str())
        .and_then(|id| id.strip_prefix("virtual:"))
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    from_surface.or_else(|| s.selected.clone().filter(|id| !id.is_empty()))
}

fn can_show_terminal(s: &State) -> bool {
    selected_bot(s).is_some_and(|bot| crate::capabilities::terminal_for_bot(s, bot))
}

pub(crate) fn terminal_bot_id(s: &State) -> Option<String> {
    s.selected.clone().filter(|_| can_show_terminal(s))
}

pub(super) fn close(s: &mut State) {
    if s.chat_side {
        super::bot_details::side_closed(s);
        s.chat_side = false;
        s.chat_side_drag = None;
        s.chat_side_drawn = 0.0;
        super::panels::screen::leave_docked(s);
        super::panels::screen::leave_virtual_browser_docked(s);
    }
}

pub(super) fn toggle(s: &mut State) {
    if s.chat_side {
        close(s);
    } else {
        open(s);
    }
}

/// Keep a docked panel visible, but get a floating panel out of the way of the result.
pub(super) fn close_overlay(s: &mut State) {
    close_drawer(s);
    if s.chat_side && is_overlay_sheet(s) {
        close(s);
    }
}

/// The phone's drawer makes way for what was chosen in it.
fn close_drawer(s: &mut State) {
    if s.panel.as_deref() == Some(super::conversation::THREAD_MENU) {
        super::panels::close(s);
    }
}

pub(super) fn escape_overlay(s: &mut State) -> bool {
    if s.chat_side && is_overlay_sheet(s) {
        close(s);
        true
    } else {
        false
    }
}

fn is_overlay_sheet(s: &State) -> bool {
    if super::island_dock::narrow(s) {
        return true;
    }
    let window_w = super::island_dock::window_width(s);
    if window_w <= 0.0 {
        return false;
    }
    let dock_w = super::island_dock::width(s);
    let sidebar_w = if dock_w > 0.0 {
        super::island_dock::geometry(s).left + dock_w
    } else {
        0.0
    };
    !fits_beside_chat(window_w, sidebar_w, width(s))
}

pub(super) fn fits_beside_chat(window: f32, dock: f32, side: f32) -> bool {
    window - dock - side - 30. >= super::island_dock::CHAT_WIDTH
}

/// The tab in sight: the one chosen last or, where the open chat does not have it, Overview.
fn shown_tab(s: &State) -> crate::model::ChatSideTab {
    use crate::model::ChatSideTab;
    // The chosen one can come into being while Overview is in use, as Context does with the first
    // figures. It waits for what was begun there.
    if s.panel.as_deref() == Some(super::conversation::THREAD_MENU)
        || super::bot_details::edits_on_overview(s)
    {
        return ChatSideTab::Overview;
    }
    let has = match s.chat_side_tab {
        ChatSideTab::Overview => true,
        ChatSideTab::Context => super::conversation::context_meter(s, selected_bot(s)).is_some(),
        ChatSideTab::Changes => can_show_changes(s),
        ChatSideTab::Terminal => can_show_terminal(s),
        ChatSideTab::Browser => s.virtual_browser_active(),
    };
    if has {
        s.chat_side_tab
    } else {
        ChatSideTab::Overview
    }
}

pub(super) fn shows(s: &State, tab: crate::model::ChatSideTab) -> bool {
    s.chat_side && shown_tab(s) == tab
}

/// Overview is in sight, whose picker names the conversation and counts what waits in the others.
pub(super) fn on_overview(s: &State) -> bool {
    shows(s, crate::model::ChatSideTab::Overview)
}

/// Opens on the tab in sight. The one chosen last stays chosen, for the chats that have it.
pub(super) fn open(s: &mut State) {
    let chosen = s.chat_side_tab;
    open_tab(s, shown_tab(s));
    s.chat_side_tab = chosen;
}

/// Follows how the panel stands for the next start, once it has brought back how the last one
/// left it. A narrow window has no panel: it neither restores nor changes what is saved.
pub(crate) fn remember(s: &mut State) -> bool {
    use crate::model::ChatSideTab;
    // The widgets come after the settings. Whether the panel fits depends on those that are open.
    let early = s.chat_side_restore && !s.bots_loaded;
    if super::island_dock::window_width(s) <= 0.0
        || super::island_dock::narrow(s)
        || s.chat_side_drag.is_some()
        || early
    {
        return false;
    }
    let restored = std::mem::take(&mut s.chat_side_restore);
    // One opened or pulled before the settings were read stays so.
    if restored {
        let saved = s.chat_side_saved;
        let sizes = [
            &mut s.chat_side_width,
            &mut s.chat_side_wide_width,
            &mut s.chat_side_height,
        ];
        for (size, saved) in sizes.into_iter().zip(saved.size) {
            if *size == 0.0 {
                *size = saved;
            }
        }
        if !s.chat_side {
            s.chat_side_tab = match saved.tab {
                // No shell and no browser starts by itself.
                ChatSideTab::Terminal | ChatSideTab::Browser => ChatSideTab::Overview,
                tab => tab,
            };
            if saved.open && !is_overlay_sheet(s) {
                open(s);
            }
        }
    }
    s.chat_side_saved = crate::model::ChatSideSaved {
        open: s.chat_side,
        tab: s.chat_side_tab,
        size: [
            s.chat_side_width,
            s.chat_side_wide_width,
            s.chat_side_height,
        ],
    };
    restored
}

pub(super) fn open_tab(s: &mut State, tab: crate::model::ChatSideTab) {
    s.chat_side = true;
    super::bot_details::sync_side_bot(s);
    let effective = match tab {
        crate::model::ChatSideTab::Terminal => {
            super::panels::screen::leave_virtual_browser_docked(s);
            if let Some(bot_id) = terminal_bot_id(s) {
                super::bot_details::leave_overview(s);
                s.chat_side_tab = tab;
                super::panels::screen::show_bot_docked(s, &bot_id);
                tab
            } else {
                s.chat_side_tab = crate::model::ChatSideTab::Overview;
                super::panels::screen::leave_docked(s);
                crate::model::ChatSideTab::Overview
            }
        }
        crate::model::ChatSideTab::Browser => {
            super::panels::screen::leave_docked(s);
            if let Some(bot_id) = virtual_browser_bot_id(s) {
                super::bot_details::leave_overview(s);
                s.chat_side_tab = tab;
                super::panels::screen::show_virtual_browser_docked(s, &bot_id);
                tab
            } else {
                s.chat_side_tab = crate::model::ChatSideTab::Overview;
                super::panels::screen::leave_virtual_browser_docked(s);
                crate::model::ChatSideTab::Overview
            }
        }
        crate::model::ChatSideTab::Overview
        | crate::model::ChatSideTab::Context
        | crate::model::ChatSideTab::Changes => {
            if tab != crate::model::ChatSideTab::Overview {
                super::bot_details::leave_overview(s);
            }
            if tab == crate::model::ChatSideTab::Context {
                s.replies.dev_context_read = None;
            }
            s.chat_side_tab = tab;
            super::panels::screen::leave_docked(s);
            super::panels::screen::leave_virtual_browser_docked(s);
            tab
        }
    };
    if effective == crate::model::ChatSideTab::Overview {
        s.replies.recent_read = None;
        // A list that is here or on its way is in the cache and not asked for again.
        s.replies.bookmarks_read = None;
        sync_bookmarks(s);
    }
}

pub(super) fn open_turn_changes(
    s: &mut State,
    task: &str,
    prefer_normal_files: bool,
    tx: &mut rune::Tx,
) {
    if !super::island_dock::narrow(s) && s.developer && can_show_changes(s) {
        open_changes_turn(s, task, tx);
        return;
    }
    open_activity_turn(s, task, prefer_normal_files, !prefer_normal_files, false);
}

pub(super) fn open_turn_activity(s: &mut State, task: &str) {
    open_activity_turn(s, task, false, false, true);
}

fn open_activity_turn(
    s: &mut State,
    task: &str,
    open_normal_files: bool,
    open_changes_disclosure: bool,
    open_steps: bool,
) {
    s.edits.remove("chat-side-plan-folded");
    if !task.is_empty() {
        let index = timeline::TimelineIndex::cached(s);
        let tasks = task_rows(s, &index);
        let limit = s.thinking.len().max(3);
        if tasks
            .iter()
            .position(|m| m["task_id"].as_str() == Some(task))
            .is_some_and(|pos| pos >= limit)
        {
            s.edits
                .entry("chat-side-history-folded".to_owned())
                .or_default();
        }
        if open_normal_files {
            s.edits
                .entry(format!("normal-changes-open-{task}"))
                .or_default();
        }
        if open_changes_disclosure {
            s.edits.entry(format!("changes-{task}")).or_default();
        }
        if open_steps {
            let live = s.thinking.iter().any(|(id, ..)| id == task);
            let key = if live {
                format!("plan-{task}")
            } else {
                format!("plan-done-{task}")
            };
            s.edits.entry(key).or_default();
        }
    }
    if super::island_dock::narrow(s) {
        super::open_panel(s, super::conversation::THREAD_MENU, None);
    } else {
        open_tab(s, crate::model::ChatSideTab::Overview);
    }
}

pub(super) fn open_changes_turn(s: &mut State, task: &str, tx: &mut rune::Tx) {
    open_tab(s, crate::model::ChatSideTab::Changes);
    let turn = super::changes::side_turns(s).find(|(m, _, _)| m["task_id"].as_str() == Some(task));
    let Some((_, key, latest)) = turn else {
        return;
    };
    let folded = format!("{key}-folded");
    if latest {
        s.edits.remove(&folded);
        if !task.is_empty() {
            s.edits
                .entry(format!("chat-side-changes-head-{task}-false-folded"))
                .or_default();
        }
    } else {
        s.edits.entry(folded).or_default();
    }
    tx.scroll_key_to(key, 0.0);
}

fn process_message(m: &Value) -> bool {
    m["role"] == "changes"
        || matches!(m["role"].as_str(), Some("assistant" | "plan"))
            && m["notice"] != true
            && (m["activity"].is_object()
                || m.str_nonempty("thinking").is_some()
                || !m.list("steps").is_empty()
                || !m.list("run_steps").is_empty())
}

pub(super) fn has_activity_or_bookmarks(s: &State, bot: &str) -> bool {
    s.cached_bookmarks(bot).is_some_and(|items| {
        items
            .iter()
            .any(|item| item["entry_id"].as_i64().is_some_and(|id| id > 0))
    }) || has_activity(s)
}

fn has_activity(s: &State) -> bool {
    !s.thinking.is_empty()
        || s.messages
            .iter()
            .rev()
            .any(|m| m.str_nonempty("task_id").is_some() && process_message(m))
}

/// Prefer a live task over history, and keep one disclosure when a reply is split across models.
fn task_rows<'a>(s: &'a State, index: &timeline::TimelineIndex) -> Vec<Cow<'a, Value>> {
    let mut seen = HashSet::new();
    let mut tasks = Vec::new();
    for (task, ..) in &s.thinking {
        if seen.insert(task.as_str()) {
            let id = Value::String(task.clone());
            tasks.push(index.host(s, &id).map(Cow::Borrowed).unwrap_or_else(|| {
                Cow::Owned(serde_json::json!({"task_id": task, "streaming": true}))
            }));
        }
    }
    for m in s.messages.iter().rev().filter(|m| process_message(m)) {
        if let Some(task) = m.str_nonempty("task_id")
            && seen.insert(task)
        {
            let host = index
                .host(s, &m["task_id"])
                .filter(|host| process_message(host));
            tasks.push(Cow::Borrowed(host.unwrap_or(m)));
        }
    }
    tasks
}

/// The Bot whose task this is, where the chat has several.
fn member(s: &State, m: &Value) -> Option<String> {
    selected_bot(s).filter(|b| b["members"].is_array())?;
    let id = m["speaker"].as_str().or_else(|| {
        let live = s.thinking.iter().find(|(id, ..)| m["task_id"] == **id)?;
        Some(live.1.as_str())
    })?;
    let bot = s.bots.iter().find(|b| b["id"] == id)?;
    bot["name"].as_str().map(str::to_owned)
}

/// Both the docked overview and the narrow thread drawer share the same permission-aware rows.
pub(super) fn activity(s: &State, k: &Kit) -> Option<El> {
    if !has_activity(s) {
        return None;
    }
    let (head, open) = fold(s, k, "chat-side-plan", tr("任务过程"), el(), true);
    if !open {
        return Some(group(k, "chat-side-activity", head, None));
    }
    let index = timeline::TimelineIndex::cached(s);
    let tasks = task_rows(s, &index);
    // Keep old traces out of the render tree until requested. Do not cap concurrent tasks.
    let limit = s.thinking.len().max(3);
    let history_expanded = s.edits.contains_key("chat-side-history-folded");
    let mut questions = std::collections::HashMap::new();
    for q in &s.messages {
        if q["role"] == "user"
            && let Some(task) = q.str_nonempty("task_id")
        {
            questions.insert(task, q.str_nonempty("text"));
        }
    }
    let mut recent = Vec::new();
    let mut older = Vec::new();
    let mut has_more = false;
    for m in &tasks {
        let Some(task_id) = m["task_id"].as_str() else {
            continue;
        };
        let title = |words: String| {
            text(words)
                .font(font(k, 12., 600.))
                .color(k.c.text_base)
                .max_lines(1)
                .truncate()
        };
        let mut name = member(s, m);
        let question = questions.get(task_id).copied().flatten();
        // A list at work stands on its own lines; a settled one is a key among the turn's facts.
        let (at_work, settled) = steps::Checklist::read(s, m)
            .map(|list| {
                list.render(s, k, question.is_some(), || {
                    title(name.take().unwrap_or_else(|| tr("任务清单")))
                })
            })
            .unwrap_or_default();
        let summary = conversation::task_summary_indexed(
            s,
            m,
            k,
            index.changes(s, &m["task_id"]),
            question,
            settled,
        );
        if summary.is_none() && at_work.is_none() {
            continue;
        }
        if !history_expanded && recent.len() == limit {
            has_more = true;
            break;
        }
        let item = col()
            .key(format!("chat-side-task-{task_id}"))
            .w_full()
            .min_w(0.)
            .children(name.map(|name| title(name).px(6.)))
            .children(summary)
            .children(at_work.map(|list| list.px(6.)));
        if recent.len() < limit {
            recent.push(item);
        } else {
            older.push(item);
        }
    }
    if recent.is_empty() {
        return None;
    }
    // Turns are told apart by the space between them, not by lines.
    let turns = |turns: Vec<El>| col().w_full().min_w(0.).gap(TURN_GAP).children(turns);
    let mut body = col().w_full().min_w(0.).gap(4.).child(turns(recent));
    if has_more || !older.is_empty() {
        let more =
            super::quiet_disclosure(k, "chat-side-history", tr("查看全部"), history_expanded)
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    s.toggle_edit_flag("chat-side-history-folded");
                    tx.instant();
                });
        body = body.child(row().pt(TURN_GAP - 4.).child(more));
        if history_expanded {
            body = body.child(turns(older));
        }
    }
    Some(group(k, "chat-side-activity", head, Some(body)))
}

/// The files of this chat, newest first, each once.
fn files(s: &State) -> Vec<&Value> {
    let mut seen = HashSet::new();
    s.messages
        .iter()
        .rev()
        // What the owner attached, and what a Bot sent as a message of its own.
        .flat_map(|m| {
            let sent = (m["role"] == "file").then_some(&m["file"]);
            m.list("attachments").iter().chain(sent)
        })
        .filter(|file| file["id"].as_str().is_some_and(|id| seen.insert(id)))
        .collect()
}

pub(super) fn documents(s: &State) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for m in s.messages.iter().rev() {
        let said = m["text"].as_str().unwrap_or("");
        for (at, _) in said.match_indices("genmubot-space:") {
            let rest = &said[at + "genmubot-space:".len()..];
            // `<…>` holds spaces and brackets; a bare link ends at the first of either.
            let end = if said[..at].ends_with('<') {
                rest.find('>')
            } else {
                rest.find(|c: char| c == ')' || c.is_whitespace())
            };
            let path = &rest[..end.unwrap_or(rest.len())];
            if !path.is_empty() && seen.insert(path) {
                found.push(path.to_owned());
            }
        }
    }
    found
}

/// What waits on the owner, newest first: the question the Bot asked, or what it asked to do.
pub(super) fn waiting_entries(s: &State) -> Vec<(usize, String)> {
    let mut seen = HashSet::new();
    s.messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| matches!(m["role"].as_str(), Some("approval" | "question")))
        .filter_map(|(index, m)| {
            let action = &m["action"];
            if action.str_nonempty("id").is_some_and(|id| !seen.insert(id))
                || action["status"] != "pending"
                || !super::sidebar::needs_decision(action)
            {
                return None;
            }
            Some((index, super::sidebar::tray_action_summary(s, action)))
        })
        .collect()
}

#[cfg(test)]
fn waiting(s: &State) -> Vec<String> {
    waiting_entries(s)
        .into_iter()
        .map(|(_, text)| text)
        .collect()
}

fn document(k: &Kit, path: String) -> El {
    let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
    let key = format!("chat-side-doc-{path}");
    named(
        k,
        key,
        &super::panels::icons::FILE_TEXT,
        name,
        move |s: &mut State| super::space::go_to(s, &path),
    )
}

/// A file of the chat by its name alone: a press opens it as the chat does, else downloads it.
pub(super) fn attachment(s: &State, k: &Kit, file: &Value, key: &str) -> El {
    let id = file["id"].as_str().unwrap_or("").to_owned();
    let name = file["filename"]
        .as_str()
        .map_or_else(|| tr("附件"), str::to_owned);
    let bot = file["bot_id"]
        .as_str()
        .or(s.selected.as_deref())
        .unwrap_or("")
        .to_owned();
    let open = crate::attachments::attachment_kind(&name).is_some();
    let target = super::context_menu::Target::File {
        bot: bot.clone(),
        id: id.clone(),
        name: name.clone(),
        open,
    };
    let key_suffix = if id.is_empty() {
        name.as_str()
    } else {
        id.as_str()
    };
    let key = format!("{key}-{key_suffix}");
    let (glyph, title) = if crate::attachments::attachment_kind(&name) == Some("mail") {
        (
            &super::panels::icons::MAIL,
            super::source_card::mail_title(file),
        )
    } else {
        (&super::panels::icons::FILE_TEXT, name.clone())
    };
    named(k, key, glyph, title, move |s: &mut State| {
        if !s.ready || id.is_empty() || bot.is_empty() {
            return;
        }
        close_drawer(s);
        if open {
            super::content::open_file(s, bot.clone(), id.clone(), name.clone());
        } else {
            s.dispatch(Action::Download(crate::model::DownloadTarget::File {
                bot: bot.clone(),
                id: id.clone(),
                name: name.clone(),
            }));
        }
    })
    .on_secondary_press(move |s: &mut State, at, _| {
        super::context_menu::open(s, target.clone(), at)
    })
}

/// A picture or download named by its checksum keeps its start and its kind.
fn short_name(name: &str) -> Cow<'_, str> {
    match name.rsplit_once('.') {
        Some((stem, kind))
            if stem.len() >= 24 && stem.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') =>
        {
            Cow::Owned(format!("{}…{kind}", &stem[..8]))
        }
        _ => Cow::Borrowed(name),
    }
}

fn named(
    k: &Kit,
    key: String,
    glyph: &'static rune::Icon,
    name: String,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let e = super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key(key)
        .role("button")
        .label(format!("{} {name}", tr("打开")))
        .help(name.clone())
        .focusable(true)
        .h(28.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(super::icons::hover_glyph(
            glyph,
            16.0,
            1.8,
            [k.c.text_muted, k.c.text_accent],
            false,
        ))
        .child(
            text(short_name(&name))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_base)
                .min_w(0.0)
                .max_lines(1)
                .truncate()
                .shrink(),
        )
        .on_press(press);
    super::list_row::states(k, e, false)
}

pub(super) fn jump_to_waiting(s: &mut State, tx: &mut rune::Tx, bot: &str, entry_id: i64) {
    super::stage::close(s);
    close_overlay(s);
    if s.is_room_selected() {
        super::coordination::open_records(s);
    }
    if let Some(session) = s.backend_session.or(s.fixture.then_some(0)) {
        s.search.location = Some(crate::model::SearchLocation {
            scope: crate::composition::Scope::new(session, bot.to_owned(), s.thread.as_deref()),
            entry_id,
            assistant: true,
            card: None,
        });
    }
    if let Some(index) = s
        .messages
        .iter()
        .position(|m| crate::presentation::has_entry(m, entry_id))
    {
        let key = s.message_key_at(index).into_owned();
        s.flash_search_entry(entry_id, tx);
        tx.scroll_center_in_instant("chat-scroll", key);
    }
}

pub(super) fn ask(s: &State, k: &Kit, i: usize, index: usize, what: String) -> El {
    let fallback_key = s.message_key_at(index).into_owned();
    let action_id = s.messages[index]["action"]
        .str_nonempty("id")
        .unwrap_or_default()
        .to_owned();
    let fallback_entry = crate::model::message_entry_id(&s.messages[index]).unwrap_or(0);
    super::list_row::boxed(
        k,
        super::icon_key::keeps_typing(row(), super::quota::PHONE)
            .key(format!("chat-side-waiting-{i}"))
            .role("button")
            .label(what.clone())
            .focusable(true)
            .w_full()
            .min_h(32.)
            .center_y()
            .px(10.)
            .py(4.)
            .child(
                text(what)
                    .font(font(k, 13., 400.))
                    .color(k.c.text_base)
                    .max_lines(2)
                    .truncate()
                    .min_w(0.)
                    .grow(1.),
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                super::stage::close(s);
                close_overlay(s);
                if s.is_room_selected() {
                    super::coordination::open_records(s);
                }
                let resolved = (!action_id.is_empty())
                    .then(|| {
                        s.messages
                            .iter()
                            .position(|m| m["action"]["id"].as_str() == Some(action_id.as_str()))
                    })
                    .flatten();
                let (key, entry_id) = match resolved {
                    Some(idx) => (
                        s.message_key_at(idx).into_owned(),
                        crate::model::message_entry_id(&s.messages[idx]).unwrap_or(fallback_entry),
                    ),
                    None => (fallback_key.clone(), fallback_entry),
                };
                s.flash_search_entry(entry_id, tx);
                tx.scroll_center_in_instant("chat-scroll", key);
            }),
    )
}

/// A shortcut into a loaded reply must not reload the conversation or replace its draft.
fn jump_to_entry(
    s: &mut State,
    tx: &mut rune::Tx,
    hit: &crate::model::SearchHit,
    card: Option<usize>,
) {
    if !s.ready || s.busy || s.selected.as_deref() != Some(hit.bot_id.as_str()) {
        return;
    }
    super::stage::close(s);
    close_overlay(s);
    if s.is_room_selected() {
        super::coordination::open_records(s);
    }
    let target_thread = s.normalize_bot_thread(&hit.bot_id, hit.thread.as_deref());
    if s.thread.as_deref() == target_thread
        && let Some(index) = s
            .messages
            .iter()
            .position(|m| crate::presentation::has_entry(m, hit.entry_id))
    {
        let key = super::timeline::message_search_target(s, index, hit.entry_id, card);
        s.flash_search_entry(hit.entry_id, tx);
        tx.scroll_center_in_instant("chat-scroll", key);
    } else {
        s.follow_entry(hit, card);
        super::conversation::type_next(s, tx);
    }
}

pub(super) fn sync_bookmarks(s: &mut State) -> bool {
    if !s.ready || s.fixture {
        return false;
    }
    let Some(bot_id) = s.selected.as_deref() else {
        return false;
    };
    if selected_bot(s).is_none() {
        return false;
    }
    let path = crate::model::bookmarks_path(bot_id);
    let stamp = (s.chat_view, s.backend_session);
    if s.panel_cache.contains_key(&path) || s.replies.bookmarks_read == Some(stamp) {
        return false;
    }
    s.replies.bookmarks_read = Some(stamp);
    s.panel_cache.insert(path.clone(), Value::Null);
    s.dispatch(Action::ReadPanel(path));
    true
}

fn bookmarks_section(s: &State, k: &Kit) -> Option<El> {
    let bot_id = s.selected.as_deref()?;
    let items = s.cached_bookmarks(bot_id)?;
    let mut seen = HashSet::new();
    let valid: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let id = item["entry_id"].as_i64()?;
            (id > 0 && seen.insert(id)).then_some((id, item))
        })
        .collect();
    if valid.is_empty() {
        return None;
    }
    let (head, open) = section_heading(s, k, "chat-side-bookmarks", "收藏列表", valid.len());
    if !open {
        return Some(group(k, "chat-side-bookmarks", head, None));
    }
    let disabled = !s.ready || s.busy;
    let mut rows = Vec::with_capacity(valid.len());
    for (entry_id, item) in valid {
        let preview_raw = item["preview"].as_str().unwrap_or("").trim();
        let preview = if preview_raw.is_empty() {
            tr("收藏条目")
        } else {
            preview_raw.to_owned()
        };
        let from = item["from"].as_str().unwrap_or("bot").to_owned();
        let thread = s
            .normalize_bot_thread(bot_id, item.str_nonempty("thread"))
            .map(str::to_owned);
        let hit = crate::model::SearchHit {
            entry_id,
            bot_id: bot_id.to_owned(),
            text: preview.clone(),
            from,
            thread,
        };
        let del_bot = bot_id.to_owned();
        let entry_btn = super::list_row::states(
            k,
            super::icon_key::keeps_typing(row(), super::quota::PHONE)
                .key(format!("chat-side-bookmark-{entry_id}"))
                .role("button")
                .label(preview.clone())
                .focusable(true)
                .disabled(disabled)
                .h(28.0)
                .px(6.0)
                .gap(6.0)
                .center_y()
                .grow(1.0)
                .min_w(0.0)
                .radius(crate::theme::radius::MD)
                .child(super::icons::hover_glyph(
                    &icons::BOOKMARK,
                    16.0,
                    1.8,
                    [k.c.text_muted, k.c.text_accent],
                    false,
                ))
                .child(
                    text(preview)
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| jump_to_entry(s, tx, &hit, None)),
            false,
        );
        let remove_btn = icon_button_off(
            format!("chat-side-bookmark-remove-{entry_id}"),
            tr("取消收藏"),
            &icons::X,
            24.0,
            k,
            disabled,
            move |s: &mut State| {
                if s.ready && !s.busy {
                    s.dispatch(Action::ToggleBookmark {
                        bot: del_bot.clone(),
                        entry_id,
                        bookmarked: false,
                    });
                }
            },
        );
        rows.push(
            row()
                .w_full()
                .gap(2.0)
                .center_y()
                .child(entry_btn)
                .child(remove_btn),
        );
    }
    let rows = col().w_full().gap(ROW_GAP).children(rows);
    Some(group(k, "chat-side-bookmarks", head, Some(rows)))
}

fn section_heading(s: &State, k: &Kit, key: &str, title: &str, len: usize) -> (El, bool) {
    let count = text(len.to_string())
        .font(crate::theme::tnum(font(k, 12., 500.)))
        .color(k.c.text_weak);
    fold(s, k, key, tr(title), count, true)
}

/// What the phone's drawer has around the conversations: above them what waits on the person,
/// below them what the open one did and holds.
pub(super) fn drawer_sections(s: &State, k: &Kit) -> [Option<El>; 2] {
    let waiting = waiting_section(s, k).map(|section| col().px(10.0).py(10.0).child(section));
    let held: Vec<_> = [activity(s, k), bookmarks_section(s, k), files_section(s, k)]
        .into_iter()
        .flatten()
        .collect();
    let held = (!held.is_empty()).then(|| col().px(10.0).pb(10.0).gap(SECTION_GAP).children(held));
    [waiting, held]
}

/// What waits on the person, in the card's waiting outline.
fn waiting_section(s: &State, k: &Kit) -> Option<El> {
    let waiting = waiting_entries(s);
    if waiting.is_empty() {
        return None;
    }
    let (head, open) = section_heading(s, k, "chat-side-waiting", "等你处理", waiting.len());
    // The card clips its rows, so the outline goes round it on a frame of its own.
    let awaiting = |card: El| {
        super::action_card::awaiting(k, col().radius(crate::theme::radius::MD).child(card))
    };
    let card = group(k, "chat-side-waiting", head, None);
    if !open {
        return Some(awaiting(card));
    }
    let rows = waiting
        .into_iter()
        .enumerate()
        .map(|(i, (index, what))| ask(s, k, i, index, what))
        .collect();
    Some(awaiting(super::panels::list_rows(k, card, rows)))
}

/// The files of this chat and the documents it links to.
fn files_section(s: &State, k: &Kit) -> Option<El> {
    let (files, documents) = (files(s), documents(s));
    let total = files.len() + documents.len();
    if total == 0 {
        return None;
    }
    let (head, open) = section_heading(s, k, "chat-side-files", "文件", total);
    if !open {
        return Some(group(k, "chat-side-files", head, None));
    }
    let files = files
        .into_iter()
        .map(|item| attachment(s, k, item, "chat-side-file"));
    let documents = documents.into_iter().map(|path| document(k, path));
    let rows = col().w_full().gap(ROW_GAP).children(files.chain(documents));
    Some(group(k, "chat-side-files", head, Some(rows)))
}

/// The pages of the Bot's settings, then what the conversation holds.
fn overview(s: &State, k: &Kit, bot: Option<&Value>) -> El {
    let mut body = col().key("chat-side-body").gap(SECTION_GAP).min_h(0.0);
    let mut has_sections = false;
    // A group's settings are its own card, and whoever only chats with a team Bot has none.
    let settings = bot.filter(|bot| super::bot_details::has_side_settings(bot));
    if let Some((room_id, members)) =
        bot.and_then(|b| Some((b["id"].as_str()?.to_owned(), b["members"].as_array()?)))
    {
        let mut avatars = super::list_row::pressable(k, false)
            .key("chat-side-members")
            .label(tr("成员和名称"))
            .min_h(36.0)
            .gap(5.0)
            .disabled(s.busy || !s.ready)
            .on_press(move |s: &mut State| {
                if s.ready && !s.busy {
                    super::room::open(s, Some(&room_id));
                }
            });
        let mut icons_row = row().gap(5.0).flex_wrap().grow(1.0).min_w(0.0).center_y();
        for id in members {
            if let Some(member) = s.bots.iter().find(|b| b["id"] == *id) {
                icons_row = icons_row.child(
                    crate::art::avatar(s, member, 26., k.dark)
                        .help(member["name"].as_str().unwrap_or("Bot").to_owned()),
                );
            }
        }
        avatars = avatars.child(icons_row).child(
            rune::icon(&icons::CHEVRON_RIGHT, 14.0)
                .color(k.c.text_muted)
                .a11y_hidden(),
        );
        body = body.child(crate::theme::card(k).child(avatars));
    } else if settings.is_none()
        && let Some(picker) = bot.and_then(|b| super::conversation::thread_picker(s, k, b))
    {
        has_sections = true;
        body = body.child(
            crate::theme::card(k)
                .clip_rounded(crate::theme::radius::MD)
                .child(picker),
        );
    }
    if let Some(bot) = settings {
        has_sections = true;
        body = body
            .instant_changes()
            .child(super::bot_details::side_home(s, k, bot));
    } else if let Some(readiness) =
        bot.and_then(|bot| super::bot_details::development_readiness(s, k, bot))
    {
        has_sections = true;
        body = body.instant_changes().child(readiness);
    } else {
        body = body.instant_changes();
    }
    if let Some(waiting) = waiting_section(s, k) {
        has_sections = true;
        body = body.child(waiting);
    }
    if let Some(section) = activity(s, k) {
        has_sections = true;
        body = body.child(section);
    }
    let recent_section = recent::section(s, k).map(|(section, _)| section);
    if recent_section.is_some() {
        has_sections = true;
    }
    body = body
        .on_drawn_layout_tx(|s: &mut State, _, tx| {
            if !(sync_bookmarks(s) | recent::sync(s)) {
                tx.live_only();
            }
        })
        .children(recent_section);
    if let Some(bookmarks) = bookmarks_section(s, k) {
        has_sections = true;
        body = body.child(bookmarks);
    }
    if let Some(files) = files_section(s, k) {
        has_sections = true;
        body = body.child(files);
    }
    if !has_sections {
        body = body.child(super::empty_note(k, "暂无记录").key("chat-side-empty"));
    }
    body
}

/// A section: one card, its heading the first row, so no words stand on the panel's own glass.
fn group(k: &Kit, key: &str, head: El, rows: Option<El>) -> El {
    crate::theme::card(k)
        .key(format!("{key}-section"))
        .min_w(0.0)
        .clip_rounded(crate::theme::radius::MD)
        .child(head)
        .children(rows.map(|rows| rows.px(ROW_INSET).pb(ROW_INSET)))
}

/// A section's heading that folds it away, and whether it is open.
fn fold(s: &State, k: &Kit, key: &str, title: String, extra: El, default_open: bool) -> (El, bool) {
    let words = row()
        .gap(8.0)
        .center_y()
        .child(
            text(title.clone())
                .role("heading")
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_weak)
                .min_w(0.0)
                .grow(1.0)
                .max_lines(1)
                .truncate(),
        )
        .child(extra);
    fold_with(s, k, key, title, words, default_open)
}

/// `fold` with the heading's words drawn by the caller; `label` is what a screen reader says.
fn fold_with(
    s: &State,
    k: &Kit,
    key: &str,
    label: String,
    words: El,
    default_open: bool,
) -> (El, bool) {
    let folded = format!("{key}-folded");
    let open = default_open != s.edits.contains_key(&folded);
    let head = super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key(key.to_owned())
        .role("button")
        .label(label)
        .expanded(open)
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(32.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .child(words.min_w(0.0).grow(1.0))
        .child(disclosure_chevron(k, open))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.toggle_edit_flag(&folded);
            tx.instant();
        });
    (super::list_row::boxed(k, head), open)
}

fn context_category_color(k: &Kit, key: super::conversation::ContextCategoryKey) -> rune::Color {
    use super::conversation::ContextCategoryKey::*;
    let hex = match (key, k.dark) {
        (Messages, false) => "#3B82F6",
        (Messages, true) => "#60A5FA",
        (McpTools, false) => "#EA580C",
        (McpTools, true) => "#FB923C",
        (SystemTools, false) => "#10B981",
        (SystemTools, true) => "#34D399",
        (SystemPrompt, false) => "#F59E0B",
        (SystemPrompt, true) => "#FBBF24",
        (Skills, false) => "#6366F1",
        (Skills, true) => "#818CF8",
        (Memory, false) => "#64748B",
        (Memory, true) => "#94A3B8",
    };
    crate::theme::parse(hex).unwrap_or(k.c.text_accent)
}

fn format_context_pct(tokens: u64, max_tokens: u64) -> String {
    if max_tokens == 0 {
        return String::new();
    }
    let tenths = (u128::from(tokens) * 1000 + u128::from(max_tokens) / 2) / u128::from(max_tokens);
    if tokens > 0 && tenths == 0 {
        "<0.1%".into()
    } else {
        let whole = tenths / 10;
        let frac = tenths % 10;
        format!("{whole}.{frac}%")
    }
}

fn context_stacked_bar(
    k: &Kit,
    meter: &super::conversation::DevContextMeter,
    max_tokens: u64,
    pct: u64,
    fallback_ink: rune::Color,
    show_segments: bool,
) -> El {
    let mut active = meter
        .breakdown
        .iter()
        .filter(|cat| cat.tokens > 0)
        .peekable();
    if !show_segments || active.peek().is_none() {
        return super::parts::progress(k, pct as f32 / 100.0, fallback_ink, tr("上下文"));
    }
    let mut bar = row()
        .key("chat-side-context-bar")
        .role("progressbar")
        .label(tr("上下文"))
        .range_value(pct as f64, 0.0, 100.0)
        .w_full()
        .h(8.0)
        .gap(1.5)
        .radius(crate::theme::radius::PILL)
        .fill(crate::theme::well_fill(k))
        .box_shadow(crate::theme::well_shade(k));
    for cat in active {
        let color = context_category_color(k, cat.key);
        bar = bar.child(
            el().key(format!("chat-side-context-seg-{}", cat.key.id()))
                .grow(cat.tokens as f32)
                .min_w(3.0)
                .h_full()
                .radius(crate::theme::radius::XS)
                .fill(color)
                .a11y_hidden(),
        );
    }
    let free = max_tokens.saturating_sub(meter.used_tokens);
    if free > 0 {
        bar = bar.child(el().grow(free as f32).min_w(0.0).h_full().a11y_hidden());
    }
    bar
}

fn context_totals(k: &Kit, headline: String, amount: Option<String>) -> El {
    row()
        .w_full()
        .flex_wrap()
        .justify_between()
        .gap(8.0)
        .center_y()
        .child(
            text(headline)
                .font(font(k, 15.0, 600.0))
                .color(k.c.text_base)
                .min_w(0.0),
        )
        .children(amount.map(|amount| {
            text(amount)
                .font(crate::theme::tnum(font(k, 13.0, 400.0)))
                .color(k.c.text_weak)
                .max_lines(1)
        }))
}

/// The Context tab, showing multi-segment token usage, per-category breakdown, expandable
/// tool/skill/memory disclosures, and in-place compaction controls.
fn context_body(s: &State, k: &Kit, meter: &super::conversation::DevContextMeter) -> El {
    use super::conversation::{ContextTone, format_context_tokens};
    let ink = match meter.tone() {
        ContextTone::Normal => k.c.text_accent,
        ContextTone::Warning => k.c.warning.fg,
        ContextTone::Danger => crate::theme::danger(k),
    };
    let headline = match meter.pct {
        Some(pct) => genmubot_client_core::i18n::t("已使用 {0}%", &[&pct.to_string()]),
        None => genmubot_client_core::i18n::t("上下文已用 {0}", &[&meter.label()]),
    };
    let amount = s
        .developer
        .then(|| {
            meter.max_tokens.map(|max| {
                format!(
                    "{} / {}",
                    format_context_tokens(meter.used_tokens),
                    format_context_tokens(max)
                )
            })
        })
        .flatten();
    let line = |key: &str, name: String, value: String| {
        row()
            .key(key)
            .gap(8.0)
            .center_y()
            .child(
                text(name)
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_weak)
                    .min_w(0.0)
                    .grow(1.0),
            )
            .child(
                text(value)
                    .font(crate::theme::tnum(font(k, 13.0, 400.0)))
                    .color(k.c.text_base)
                    .max_lines(1)
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            )
    };
    let breakdown_row = |key: String, swatch: El, name: String, tokens: u64, muted: bool| {
        let ink = if muted { k.c.text_weak } else { k.c.text_base };
        row()
            .w_full()
            .min_w(0.)
            .min_h(28.)
            .px(6.)
            .key(key)
            .gap(6.0)
            .center_y()
            .child(swatch)
            .child(
                text(name)
                    .font(font(k, 13.0, 400.0))
                    .color(ink)
                    .min_w(0.0)
                    .grow(1.0)
                    .max_lines(1)
                    .truncate(),
            )
            .child(
                text(format_context_tokens(tokens))
                    .font(crate::theme::tnum(font(k, 13.0, 500.0)))
                    .color(ink)
                    .max_lines(1),
            )
            .children(meter.max_tokens.map(|max| {
                row().min_w(44.0).justify_end().child(
                    text(format_context_pct(tokens, max))
                        .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                        .color(k.c.text_muted)
                        .max_lines(1),
                )
            }))
    };

    let breakdown_section = (s.developer && !meter.breakdown.is_empty()).then(|| {
        let mut list = col().key("chat-side-context-breakdown").w_full().min_w(0.0);
        for cat in &meter.breakdown {
            if cat.tokens == 0 && cat.items.is_empty() {
                continue;
            }
            let swatch = el()
                .size(8.0, 8.0)
                .radius(crate::theme::radius::XS)
                .fill(context_category_color(k, cat.key))
                .a11y_hidden();
            let section_id = cat.key.id();
            let title = tr(cat.key.label_key());
            let head = breakdown_row(
                format!("chat-side-context-cat-{section_id}"),
                swatch,
                title.clone(),
                cat.tokens,
                false,
            );
            if cat.items.is_empty() {
                list = list.child(head.pr(26.));
                continue;
            }
            let toggle_key = format!("chat-side-context-open-{section_id}");
            let open = s.edits.contains_key(&toggle_key);
            list = list.child(
                super::icon_key::keeps_typing(head, super::quota::PHONE)
                    .key(format!("chat-side-context-section-{section_id}"))
                    .role("button")
                    .label(format!(
                        "{title}, {}, {}",
                        cat.items.len(),
                        format_context_tokens(cat.tokens)
                    ))
                    .expanded(open)
                    .focusable(true)
                    .min_h(32.)
                    .radius(crate::theme::radius::MD)
                    .hover(crate::theme::hover_fill(k))
                    .focus_halo(k, crate::theme::radius::MD)
                    .child(disclosure_chevron(k, open))
                    .on_press(move |s: &mut State| {
                        s.toggle_edit_flag(&toggle_key);
                    }),
            );
            if open {
                let mut items_col = col()
                    .key(format!("chat-side-context-items-{section_id}"))
                    .w_full()
                    .min_w(0.0)
                    .pl(20.0)
                    .pr(6.0)
                    .pb(4.0)
                    .gap(4.0);
                for (idx, item) in cat.items.iter().enumerate() {
                    let display_name = genmubot_client_core::i18n::t_server(&item.name);
                    items_col = items_col.child(
                        row()
                            .key(format!("chat-side-context-item-{section_id}-{idx}"))
                            .w_full()
                            .min_w(0.0)
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(display_name)
                                    .font(font(k, 12.0, 400.0))
                                    .color(k.c.text_base)
                                    .min_w(0.0)
                                    .grow(1.0)
                                    .max_lines(1)
                                    .truncate(),
                            )
                            .children(item.shared.then(|| {
                                text(tr("共享"))
                                    .font(font(k, 12.0, 400.0))
                                    .color(k.c.text_muted)
                                    .max_lines(1)
                            }))
                            .child(
                                text(format_context_tokens(item.tokens))
                                    .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                                    .color(k.c.text_muted)
                                    .max_lines(1),
                            ),
                    );
                }
                list = list.child(items_col);
            }
        }
        if let Some(free) = meter.free_tokens {
            let free_swatch = el()
                .size(8.0, 8.0)
                .radius(crate::theme::radius::XS)
                .fill(k.c.text_muted.alpha(0.28))
                .border(0.5, k.c.border_base)
                .a11y_hidden();
            list = list.child(
                breakdown_row(
                    "chat-side-context-cat-free".into(),
                    free_swatch,
                    tr("可用空间"),
                    free,
                    true,
                )
                .pr(26.),
            );
        }
        list
    });

    let summarizing = s.compact_running();
    let can_compact = s
        .selected
        .as_deref()
        .is_some_and(|id| s.can_compact_thread(id))
        && meter.turns > 0;
    let disabled = !summarizing
        && (!can_compact || s.handoff_in_flight.is_some() || s.busy || s.running || !s.ready);
    let disabled_hint = if disabled {
        if s.running || s.busy {
            Some(tr("回复完成后可压缩"))
        } else if meter.turns == 0 {
            Some(tr("新对话暂无可压缩内容"))
        } else if !can_compact {
            Some(tr("当前对话暂不支持压缩"))
        } else if !s.ready {
            Some(tr("后台尚未连接"))
        } else {
            None
        }
    } else {
        None
    };
    let summarize = crate::theme::Button::new(if summarizing {
        tr("正在压缩…")
    } else {
        tr("压缩上下文")
    })
    .control_size(rune_kit::ControlSize::Small)
    .loading(summarizing)
    .disabled(disabled)
    .on_press(|s: &mut State| {
        s.queue_handoff_thread();
    })
    .build(k)
    .key("chat-side-context-handoff");
    let summarize = super::icon_key::keeps_typing(summarize, super::quota::PHONE);

    let remaining_label = meter.free_tokens.and_then(|free| {
        let (label, color) = match meter.tone() {
            ContextTone::Danger => (tr("上下文接近上限"), crate::theme::danger(k)),
            _ if breakdown_section.is_some() => return None,
            tone => (
                genmubot_client_core::i18n::t("剩余可用 {0}", &[&format_context_tokens(free)]),
                if matches!(tone, ContextTone::Warning) {
                    k.c.warning.fg
                } else {
                    k.c.text_weak
                },
            ),
        };
        Some(
            text(label)
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(color)
                .min_w(0.)
                .grow(1.)
                .max_lines(1)
                .truncate(),
        )
    });

    let compacted_note = meter
        .last_compacted_at
        .as_deref()
        .and_then(super::changes::format_relative_time)
        .map(|rel| {
            text(genmubot_client_core::i18n::t("{0} 已压缩", &[&rel]))
                .key("chat-side-context-compacted")
                .grow(1.)
                .min_w(0.)
                .truncate()
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1)
        });

    let (beside, below) = if remaining_label.is_some() {
        (remaining_label, compacted_note)
    } else {
        (compacted_note, None)
    };
    // The key stands with the figure it lowers, on the card's shelf.
    let shelf = super::action_card::shelf(k)
        .key("chat-side-context-footer")
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .children(beside.map(|words| row().child(words)))
                .children(below)
                .children(disabled_hint.map(|hint| {
                    text(hint)
                        .key("chat-side-context-hint")
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .max_lines(2)
                })),
        )
        .child(summarize);

    let used =
        crate::theme::card(k)
            .key("chat-side-context-used-section")
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(8.0)
                    .gap(8.0)
                    .child(context_totals(k, headline, amount))
                    .children(meter.max_tokens.zip(meter.pct).map(|(max, pct)| {
                        context_stacked_bar(k, meter, max, pct, ink, s.developer)
                    }))
                    .children(meter.max_tokens.is_none().then(|| {
                        text(tr("还不知道这个模型的上下文上限，先按对话轮数显示。"))
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                    }))
                    .children(
                        (breakdown_section.is_none() && !meter.breakdown.is_empty()).then(|| {
                            super::text_link(
                                k,
                                "chat-side-context-enable-dev",
                                &tr("开启开发者模式"),
                                |s: &mut State| s.developer = true,
                            )
                            .self_start()
                        }),
                    ),
            )
            .child(crate::theme::hairline(k))
            .child(shelf);
    // What runs paid by the call cost, with the usage page's wording: paid tokens no price is
    // known for are counted apart, never shown as free.
    let unpriced = format_context_tokens(meter.api_unpriced);
    let paid = (meter.api_usd > 0.0 || meter.api_unpriced > 0).then(|| {
        let value = if meter.api_usd > 0.0 {
            super::money::Currency::new(s).amount(meter.api_usd, 2)
        } else {
            genmubot_client_core::i18n::t("{0} Token 未计价", &[&unpriced])
        };
        col()
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .child(line("chat-side-context-api", tr("API 实际花费"), value))
            .children((meter.api_usd > 0.0 && meter.api_unpriced > 0).then(|| {
                text(genmubot_client_core::i18n::t(
                    "另含 {0} 未计价 Token",
                    &[&unpriced],
                ))
                .key("chat-side-context-api-unpriced")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_weak)
            }))
    });
    // The turns are in the headline when no limit is known, and the model is on the composer.
    let spent = (meter.spend_tokens > 0 || paid.is_some()).then(|| {
        crate::theme::card(k)
            .key("chat-side-context-spent-section")
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(8.0)
                    .gap(6.0)
                    .children((meter.spend_tokens > 0).then(|| {
                        line(
                            "chat-side-context-tokens",
                            tr("Token 合计"),
                            format_context_tokens(meter.spend_tokens),
                        )
                    }))
                    .children(paid),
            )
    });
    col()
        .key("chat-side-context")
        .w_full()
        .min_w(0.0)
        .gap(SECTION_GAP)
        .child(used)
        .children(breakdown_section.map(|list| {
            crate::theme::card(k)
                .key("chat-side-context-parts-section")
                .child(list.padding(ROW_INSET))
        }))
        .children(spent)
}

/// The Code tab: each turn that changed something is a card headed by what was asked, its
/// files inside and the keys that undo them on its shelf.
fn changes_body(s: &State, k: &Kit) -> El {
    let mut turns = super::changes::side_turns(s).peekable();
    if turns.peek().is_none() {
        return super::empty_note(k, "本对话还没有代码改动").key("chat-side-changes-empty");
    }
    let mut prompts = std::collections::HashMap::new();
    for m in &s.messages {
        if (m["role"] == "user" || (m["role"] == "system" && m["notice"] != true))
            && !matches!(m["origin"].as_str(), Some("setup" | "compact"))
            && let Some(task) = m.str_nonempty("task_id")
        {
            prompts.entry(task).or_insert(m);
        }
    }
    let mut body = col()
        .key("chat-side-changes")
        .w_full()
        .min_w(0.0)
        .gap(SECTION_GAP);
    for (m, key, latest) in turns {
        let task = m["task_id"].as_str().unwrap_or_default();
        let count = m["file_count"]
            .as_u64()
            .unwrap_or_else(|| m.list("files").len() as u64);
        let heading = if count == 0 {
            tr("本轮结果")
        } else {
            genmubot_client_core::i18n::t("改了 {0} 个文件", &[&count.to_string()])
        };
        let prompt = prompts.get(task).copied();
        let snippet = super::changes::turn_prompt_snippet(prompt);
        let rel_time = super::changes::turn_relative_time(m, prompt);
        let label = match &snippet {
            Some(snippet) => format!("{snippet}, {heading}"),
            None => heading.clone(),
        };
        let (title, count) = match snippet {
            Some(snippet) => (snippet, Some(heading)),
            None => (heading, None),
        };
        let fact = |words: String| {
            text(words)
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_muted)
                .max_lines(1)
        };
        let words = row()
            .py(6.0)
            .gap(8.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(title)
                            .role("heading")
                            .font(font(k, 13.0, 500.0))
                            .color(k.c.text_base)
                            .max_lines(1)
                            .truncate(),
                    )
                    .children((count.is_some() || rel_time.is_some()).then(|| {
                        row()
                            .key(format!("{key}-meta"))
                            .gap(8.0)
                            .children(count.map(fact))
                            .children(rel_time.map(fact))
                    })),
            )
            .child(super::changes::total(k, m));
        let (header, opened) = fold_with(s, k, &key, label, words, latest);
        let (files, keys) = opened.then(|| super::changes::side_list(s, m, k)).unzip();
        body = body.child(
            group(k, &key, header, files).children(keys.flatten().map(|keys| {
                col()
                    .w_full()
                    .child(crate::theme::hairline(k))
                    .child(super::action_card::shelf(k).child(keys))
            })),
        );
    }
    body
}

fn tab_keys(
    k: &Kit,
    typing: bool,
    active: crate::model::ChatSideTab,
    can_context: bool,
    show_dev_tabs: bool,
    can_terminal: bool,
    can_browser: bool,
) -> El {
    use crate::model::ChatSideTab;
    const STRIP: &str = "chat-side-tabs";
    let tab = |tab: ChatSideTab, key: &str, name: &str, glyph: &'static rune::Icon| {
        super::tabs::scope(
            k,
            STRIP,
            key,
            (name, name),
            glyph,
            true,
            active == tab,
            false,
            move |s| open_tab(s, tab),
        )
        // Only the message box keeps the keyboard: a tab's own field leaves with its tab.
        .preserve_focus_on_press(typing)
    };
    super::tabs::choices(k, STRIP, "工作台")
        .mr(BODY_PAD)
        .child(tab(
            ChatSideTab::Overview,
            "chat-side-tab-overview",
            "概览",
            &icons::LAYOUT_DASHBOARD,
        ))
        .children(can_context.then(|| {
            tab(
                ChatSideTab::Context,
                "chat-side-tab-context",
                "上下文",
                &icons::PIE_CHART,
            )
        }))
        .children(show_dev_tabs.then(|| {
            tab(
                ChatSideTab::Changes,
                "chat-side-tab-changes",
                "代码",
                &icons::CODE,
            )
        }))
        .children(can_terminal.then(|| {
            tab(
                ChatSideTab::Terminal,
                "chat-side-tab-terminal",
                "终端",
                &icons::TERMINAL,
            )
        }))
        .children(can_browser.then(|| {
            tab(
                ChatSideTab::Browser,
                "chat-side-tab-browser",
                "浏览器",
                &icons::GLOBE,
            )
        }))
}

/// The height the owner pulled the panel to, inside the `room` the window leaves it; `None`
/// leaves it to the tab: as tall as the overview holds, the whole room for a shell or a page.
pub(super) fn height(s: &State, room: f32) -> Option<f32> {
    (s.chat_side_height > 0.0).then(|| s.chat_side_height.clamp(MIN_HEIGHT.min(room), room))
}

/// Keeps `[width, height]` pulled from `from` by the edges a grip holds: `x` -1 its left edge,
/// `y` 1 its bottom. The panel sits against the window's right, so the left edge pulled left
/// widens it. Only what the grip holds is kept; the other side keeps following its tab.
fn pull(s: &mut State, from: [f32; 2], [x, y]: [i8; 2], [dx, dy]: [f32; 2], room: f32) {
    if x != 0 && dx.abs() > 1.0 {
        let (min_w, max_w) = width_bounds(s);
        let next = (from[0] - dx).clamp(min_w, max_w);
        if is_wide_tab(s) {
            s.chat_side_wide_width = next;
        } else {
            s.chat_side_width = next;
        }
    }
    if y != 0 && dy.abs() > 1.0 {
        s.chat_side_height = (from[1] + dy).clamp(MIN_HEIGHT.min(room), room);
    }
}

/// The left edge, the bottom edge and the corner between them, as a widget's panel has its
/// edges (island_dock/resize.rs): an edge is a ResizeHandle, a 4 × 40 bar lit under the pointer
/// or focus, named and moved by the arrow keys (Shift for 40pt), and pressed twice back to what
/// its tab wants; the corner pulls both with the pointer only.
fn grips(s: &State, k: &Kit, room: f32, zoom: f32) -> [El; 3] {
    let start = [width(s), height(s, room).unwrap_or(s.chat_side_drawn)];
    let grip = |[x, y]: [i8; 2]| {
        let corner = x != 0 && y != 0;
        let handle = el()
            .key(match (x, y) {
                (_, 0) => "chat-side-resize",
                (0, _) => "chat-side-resize-bottom",
                _ => "chat-side-resize-corner",
            })
            .cursor(if corner {
                rune::Cursor::Move
            } else if x != 0 {
                rune::Cursor::ResizeColumn
            } else {
                rune::Cursor::ResizeRow
            })
            .local_only(true)
            .on_drag(move |s: &mut State, drag, tx| {
                let from = match drag.phase {
                    rune::Phase::Down => {
                        s.chat_side_drag = Some((
                            start,
                            [
                                s.chat_side_width,
                                s.chat_side_wide_width,
                                s.chat_side_height,
                            ],
                        ));
                        tx.live_only();
                        return;
                    }
                    rune::Phase::Move => s.chat_side_drag,
                    rune::Phase::Up => s.chat_side_drag.take(),
                };
                let Some((from, saved)) = from else { return };
                // A click or a purely horizontal pull must leave automatic height alone.
                let before = [
                    s.chat_side_width,
                    s.chat_side_wide_width,
                    s.chat_side_height,
                ];
                [
                    s.chat_side_width,
                    s.chat_side_wide_width,
                    s.chat_side_height,
                ] = saved;
                if !drag.cancelled() {
                    pull(s, from, [x, y], [drag.dx / zoom, drag.dy / zoom], room);
                }
                if drag.phase == rune::Phase::Move
                    && before
                        == [
                            s.chat_side_width,
                            s.chat_side_wide_width,
                            s.chat_side_height,
                        ]
                {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            })
            .on_double_press(move |s: &mut State| {
                s.chat_side_drag = None;
                if x != 0 {
                    if is_wide_tab(s) {
                        s.chat_side_wide_width = 0.0;
                    } else {
                        s.chat_side_width = 0.0;
                    }
                }
                if y != 0 {
                    s.chat_side_height = 0.0;
                }
            });
        let handle = match (x, y) {
            (_, 0) => handle.absolute(0.0, 0.0).w(GRIP).h_full(),
            (0, _) => handle.pin(Some(CORNER), None, Some(0.0), Some(0.0)).h(GRIP),
            _ => handle
                .pin(Some(0.0), None, None, Some(0.0))
                .size(CORNER, CORNER),
        };
        if corner {
            return handle.a11y_hidden();
        }
        let (least, value, most) = if x != 0 {
            let (min_w, max_w) = width_bounds(s);
            (min_w, start[0], max_w)
        } else {
            (MIN_HEIGHT.min(room), start[1], room)
        };
        let edge = tr(if x != 0 { "左" } else { "下" });
        handle
            .center()
            .hover_group()
            .range_value(
                f64::from(value),
                f64::from(least.min(value)),
                f64::from(most.max(value)),
            )
            .child(super::parts::resize_bar(k, x != 0, false))
            .role("separator")
            .label(genmubot_client_core::i18n::t(
                "调整{0}{1}边",
                &[&tr("这段对话"), &edge],
            ))
            .focusable(true)
            .focus_halo(k, crate::theme::radius::XS)
            .on_key(move |s: &mut State, event, tx| {
                let step = if event.mods.shift { 40.0 } else { 10.0 };
                let by = match event.key {
                    rune::Key::Left if x != 0 => [-step, 0.0],
                    rune::Key::Right if x != 0 => [step, 0.0],
                    rune::Key::Up if y != 0 => [0.0, -step],
                    rune::Key::Down if y != 0 => [0.0, step],
                    _ => return false,
                };
                pull(s, start, [x, y], by, room);
                tx.instant();
                true
            })
    };
    [grip([-1, 0]), grip([0, 1]), grip([-1, 1])]
}

/// On narrow screens, recent cards follow the conversation choices in the same scroll area.
pub(super) const THREAD_HEADER: f32 = 44.0;

pub(super) fn thread_drawer(s: &State, k: &Kit, list: El) -> El {
    let bot = selected_bot(s);
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let header = row()
        .h(THREAD_HEADER)
        .pl(12.0)
        .pr(6.0)
        .gap(8.0)
        .center_y()
        .children(bot.map(|b| crate::art::avatar(s, b, 24.0, k.dark)))
        .child(
            text(name.to_owned())
                .key("chat-side-title")
                .role("heading")
                .font(font(k, 14.0, 600.0))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(round_icon_button(
            "chat-side-close",
            tr("关闭"),
            &icons::X,
            32.0,
            k,
            super::panels::close,
        ));
    col()
        .key("chat-side")
        .min_h(0.0)
        // A press in the heading or a gap belongs to the drawer, not its backdrop.
        .on_press(|_: &mut State| {})
        .role("group")
        .focusable(false)
        .preserve_focus_on_press(true)
        .child(header)
        .child(list.shrink().min_h(0.0))
}

/// `room` is how tall the window leaves the panel.
pub(super) fn panel(s: &State, k: &Kit, room: f32) -> El {
    use crate::model::ChatSideTab;
    let bot = selected_bot(s);
    let settings = bot.filter(|bot| super::bot_details::has_side_settings(bot));
    let show_dev_tabs = changes_eligible(s, bot);
    let can_terminal = bot.is_some_and(|bot| crate::capabilities::terminal_for_bot(s, bot));
    let can_browser = s.virtual_browser_active();
    let meter = super::conversation::context_meter(s, bot);
    let show_tabs = show_dev_tabs || can_browser || meter.is_some();
    let active_tab = shown_tab(s);
    let title = match active_tab {
        ChatSideTab::Context => tr("上下文"),
        ChatSideTab::Changes => tr("代码"),
        ChatSideTab::Terminal => tr("终端"),
        ChatSideTab::Browser => tr("浏览器"),
        ChatSideTab::Overview => {
            // When tabs are visible, label the Overview tab; otherwise the name stands beside its face.
            if settings.is_some() {
                if show_tabs {
                    tr("概览")
                } else {
                    String::new()
                }
            } else {
                bot.and_then(|bot| bot["name"].as_str())
                    .map_or_else(|| tr("这段对话"), str::to_owned)
            }
        }
    };
    let headed = show_tabs || !title.is_empty();
    let title_el = text(title)
        .key("chat-side-title")
        .role("heading")
        .font(font(k, 13.0, 600.0))
        .color(k.c.text_base)
        .max_lines(1)
        .truncate()
        .min_w(0.0)
        .grow(1.0);
    // The highlighted top-right toggle directly above the panel owns collapsing it on desktop.
    let header = row()
        .instant_changes()
        .min_h(28.0)
        .gap(8.0)
        .center_y()
        .pl(6.0)
        .child(title_el)
        .children(show_tabs.then(|| {
            tab_keys(
                k,
                super::conversation::typing(s, super::quota::PHONE),
                active_tab,
                meter.is_some(),
                show_dev_tabs,
                can_terminal,
                can_browser,
            )
        }));
    let side_w = width(s);
    let room = room.max(0.);
    let zoom = crate::theme::zoom(s);
    let mut inner = col()
        .key("chat-side")
        // Not to Send, where the focus stops next in a window made too narrow for the panel.
        .focus_return("chat-side-toggle")
        .instant_changes()
        .role("complementary")
        .label(tr("这段对话"))
        .w(side_w)
        .min_h(0.0)
        .padding(PANEL_PAD)
        .gap(6.0)
        .children(headed.then_some(header));
    let pulled = height(s, room);
    // A shell or a page takes the room the window has, unless the panel was pulled shorter.
    let fill = |inner: El| match pulled {
        Some(h) => inner.h(h),
        None => inner.h_full().grow(1.0),
    };
    inner = match active_tab {
        ChatSideTab::Terminal => {
            fill(inner).child(super::panels::screen::terminal_body(s, k).instant_changes())
        }
        ChatSideTab::Browser => {
            let scroll = col()
                .key("chat-side-browser-scroll")
                .w_full()
                .min_w(0.0)
                .min_h(0.0)
                .grow(1.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(super::panels::screen::browser_body(s, k).instant_changes());
            fill(inner).child(super::parts::scrollbar(k, scroll))
        }
        ChatSideTab::Changes | ChatSideTab::Context | ChatSideTab::Overview => {
            let body = match (active_tab, meter) {
                (ChatSideTab::Changes, _) => changes_body(s, k).instant_changes(),
                (ChatSideTab::Context, Some(meter)) => context_body(s, k, &meter).instant_changes(),
                _ => overview(s, k, bot),
            };
            // As tall as what it holds, scrolling once that is more than the window has.
            let scroll = col()
                .key("chat-side-scroll")
                // Let the scrollbar use the panel inset, keeping the rows aligned with the tabs.
                .mr(-super::parts::SCROLL_ROOM)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    // One arrival per route. Loading the first change or updating
                    // the context meter must not move the panel a second time.
                    col()
                        .key(format!("chat-side-pane-{active_tab:?}"))
                        .w_full()
                        .transition(rune::Transition::none())
                        .sequence(super::motion::side_arrival(
                            active_tab == ChatSideTab::Overview,
                        ))
                        .child(body.px(BODY_PAD).pb(BODY_PAD)),
                );
            let inner = inner.shrink();
            match pulled {
                Some(h) => inner.h(h),
                None => inner,
            }
            .child(super::parts::scrollbar(k, scroll))
        }
    };
    inner = inner.on_layout(|s: &mut State, [.., h]| s.chat_side_drawn = h);
    if crate::capabilities::chat_side_resizable(s) {
        let typing = super::conversation::typing(s, super::quota::PHONE);
        inner = inner
            .children(grips(s, k, room, zoom).map(|grip| grip.preserve_focus_on_press(typing)));
    }
    crate::theme::surface(inner, s, k, 18)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_panel_gathers_the_chat_s_list_files_documents_and_asks() {
        let mut s = State {
            messages: vec![
                json!({"role":"user","text":"看看","attachments":[{"id":"a","filename":"报价.pdf"}]}),
                json!({"role":"plan","task_id":"t1","steps":[["查","completed",3,[]],["写","completed",5,[]]]}),
                json!({"role":"assistant","text":"写在 [周报](<genmubot-space:mine/周报/第47周.md>) 里，见 [周报](<genmubot-space:mine/周报/第47周.md>)","attachments":[{"id":"b","filename":"图.png"},{"id":"a","filename":"报价.pdf"}]}),
                json!({"role":"approval","action":{"status":"pending","connector":"gmail","request":{"method":"POST","path":"/send"}}}),
                json!({"role":"question","action":{"status":"executed","connector":"question"}}),
                json!({"role":"file","file":{"id":"c","filename":"总结.md"}}),
                json!({"role":"assistant","text":"另见 [季报](<genmubot-space:mine/Quarterly Report (Q3).md>)"}),
            ],
            ..Default::default()
        };
        let names: Vec<_> = files(&s).iter().map(|f| f["id"].clone()).collect();
        assert_eq!(names, [json!("c"), json!("b"), json!("a")]);
        assert_eq!(
            documents(&s),
            ["mine/Quarterly Report (Q3).md", "mine/周报/第47周.md"]
        );
        let tasks = task_rows(&s, &timeline::TimelineIndex::cached(&s));
        assert_eq!(tasks[0]["task_id"], "t1");
        assert_eq!(tasks[0].list("steps").len(), 2);
        // Only what still waits, by what it is.
        let asked = waiting(&s);
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("\u{2003}"));
        s.messages.push(json!({"role":"question","action":{"status":"pending","connector":"question","request":{"body":{"questions":[{"question":"用哪个邮箱发？"}]}}}}));
        assert_eq!(waiting(&s)[0], "用哪个邮箱发？");
        s.messages.push(
            json!({"role":"question","action":{"status":"pending","connector":"question",
            "request":{"body":{"questions":[{"secret":true,"question":"private prompt"}]}}}}),
        );
        s.messages
            .push(json!({"role":"approval","action":{"status":"pending","can_decide":false}}));
        s.messages
            .push(json!({"role":"approval","action":{"status":"pending","expires_at":1}}));
        assert_eq!(waiting(&s).len(), 3);
        assert_eq!(waiting(&s)[0], tr("安全输入"));
        s.messages.push(json!({"role":"assistant","task_id":"grouped","steps":[["Edit","completed",4,["edit"]]]}));
        assert_eq!(
            task_rows(&s, &timeline::TimelineIndex::cached(&s))[0]["task_id"],
            "grouped"
        );
        // A list being worked on comes before the one finished.
        s.thinking = vec![("t2".into(), String::new(), String::new())];
        s.plans.insert(
            "t2".into(),
            vec![("读".into(), "in_progress".into(), 0, vec![])],
        );
        assert_eq!(
            task_rows(&s, &timeline::TimelineIndex::cached(&s))[0]["task_id"],
            "t2"
        );
    }

    #[test]
    fn a_file_named_by_its_checksum_shows_its_start_and_kind() {
        let hash = "ebec4a2b670f955f76ec178ba1b6a0c4d2e19f73.png";
        assert_eq!(short_name(hash), "ebec4a2b…png");
        for name in [
            "image.png",
            "deadbeef.txt",
            "2026-12-23-weekly-server-report.pdf",
        ] {
            assert_eq!(short_name(name), name);
        }
    }

    #[test]
    fn developer_width_and_tabs_respect_mode_and_eligibility() {
        use crate::model::ChatSideTab;
        let mut s = State {
            selected: Some("b1".into()),
            bots: vec![json!({"id":"b1","name":"Coder"})],
            ..State::default()
        };
        // Non-developer mode allows custom right-panel width (clamped) while hiding dev tabs.
        s.chat_side_tab = ChatSideTab::Changes;
        s.chat_side_width = 500.0;
        assert_eq!(width(&s), 500.0);
        assert!(!crate::capabilities::chat_side_dev_tabs(&s));

        // Developer mode uses two-tier default widths when custom widths are 0:
        // compact (280pt) for Overview/Context/Changes and wide (460pt) for Terminal/Browser.
        s.developer = true;
        s.chat_side_width = 0.0;
        s.chat_side_wide_width = 0.0;
        s.chat_side_tab = ChatSideTab::Overview;
        assert_eq!(width(&s), 280.0);
        s.chat_side_tab = ChatSideTab::Context;
        assert_eq!(width(&s), 280.0);
        s.chat_side_tab = ChatSideTab::Changes;
        assert_eq!(width(&s), 280.0);
        s.chat_side_tab = ChatSideTab::Terminal;
        assert_eq!(width(&s), 460.0);

        // Compact and wide custom widths memorize independently and clamp to [280, 640].
        s.chat_side_width = 320.0;
        s.chat_side_wide_width = 540.0;
        s.chat_side_tab = ChatSideTab::Overview;
        assert_eq!(width(&s), 320.0);
        s.chat_side_tab = ChatSideTab::Changes;
        assert_eq!(width(&s), 320.0);
        s.chat_side_tab = ChatSideTab::Terminal;
        assert_eq!(width(&s), 540.0);
        s.chat_side_wide_width = 900.0;
        assert_eq!(width(&s), 640.0);
        s.chat_side_wide_width = 100.0;
        assert_eq!(width(&s), 280.0);
        s.chat_side_width = 900.0;
        s.chat_side_tab = ChatSideTab::Overview;
        assert_eq!(width(&s), 640.0);
        s.chat_side_width = 100.0;
        assert_eq!(width(&s), 280.0);

        // Opening Terminal tab attaches docked bot shell without opening modal screen PAGE.
        open_tab(&mut s, ChatSideTab::Terminal);
        assert!(s.chat_side);
        assert_eq!(s.chat_side_tab, ChatSideTab::Terminal);
        assert_eq!(s.panel, None);
        assert!(super::panels::screen::for_bot(&s));
        assert!(super::panels::screen::terminal_active(&s));

        // Switching tab away from Terminal tears down the docked bot shell.
        open_tab(&mut s, ChatSideTab::Changes);
        assert_eq!(s.chat_side_tab, ChatSideTab::Changes);
        assert!(!super::panels::screen::for_bot(&s));
        assert!(!super::panels::screen::terminal_active(&s));

        // Team bots hide Terminal tab and fall back to Overview without leaving a docked shell.
        open_tab(&mut s, ChatSideTab::Terminal);
        assert!(super::panels::screen::for_bot(&s));
        s.boot = json!({"team": {"company": "c1"}});
        open_tab(&mut s, ChatSideTab::Terminal);
        assert_eq!(s.chat_side_tab, ChatSideTab::Overview);
        assert!(!super::panels::screen::for_bot(&s));
    }

    #[test]
    fn recent_cards_refresh_only_at_the_end_of_a_turn_and_clear_with_the_thread() {
        let mut s = State {
            ready: true,
            backend_session: Some(5),
            selected: Some("b1".into()),
            chat_side: true,
            ..State::default()
        };
        let path = crate::model::recent_cards_path("b1");
        assert!(recent::sync(&mut s));
        assert!(!recent::sync(&mut s));
        s.running = true;
        for revision in 1..=50 {
            s.message_keys_revision = revision;
            assert!(!recent::sync(&mut s));
        }
        s.running = false;
        assert!(recent::sync(&mut s));
        assert!(!recent::sync(&mut s));
        let k = crate::theme::kit(false);
        let page =
            json!({"cards":[{"title":"Checklist","entry_id":1,"ordinal":0,"thread":"review"}]});
        crate::controller::apply_panel(&mut s, path.clone(), Ok(page.clone()));
        assert!(recent::section(&s, &k).is_some());
        s.select_bot("b2".into());
        assert!(recent::section(&s, &k).is_none());
        s.select_bot("b1".into());
        assert!(recent::section(&s, &k).is_none());
        assert!(!recent::sync(&mut s));
        s.chat_loading = false;
        assert!(recent::sync(&mut s));
        crate::controller::apply_panel(&mut s, path.clone(), Ok(page.clone()));
        assert!(crate::controller::apply_thread_closed(
            &mut s,
            5,
            crate::composition::Conversation {
                bot: "b1".into(),
                thread: "review".into()
            }
        ));
        assert!(recent::section(&s, &k).is_none());
        assert!(recent::sync(&mut s));
        crate::controller::apply_panel(&mut s, path.clone(), Ok(page));
        crate::controller::apply_panel(&mut s, path, Err("unavailable".into()));
        assert!(recent::section(&s, &k).is_none());
        assert!(!recent::sync(&mut s));
    }

    #[test]
    fn overview_reads_bookmarks_renders_list_and_follows_search_hit() {
        use rune::{Env, Runtime};

        fn unwrap_action(action: &Action) -> &Action {
            match action {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }
        let s = State {
            ready: true,
            backend_session: Some(5),
            bots: vec![json!({"id": "b1", "name": "助手"})],
            selected: Some("b1".into()),
            chat_side: true,
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                panel(s, &k, 960.0)
            },
            (320.0, 960.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ReadPanel(path) if path == "/bots/b1/bookmarks"
        )));
        assert!(rt.find("chat-side-bookmarks").is_none());

        // Populating cached bookmarks renders the section, remove button, and jump handler.
        rt.update(|s, _| {
            s.actions.clear();
            s.panel_cache.insert(
                crate::model::bookmarks_path("b1"),
                json!({
                    "bookmarks": [{
                        "entry_id": 99,
                        "thread": "t-design",
                        "from": "bot",
                        "preview": "关键决策摘要",
                        "created_at": "2026-12-08T00:00:00Z"
                    }]
                }),
            );
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("chat-side-bookmarks").is_some());
        assert!(rt.find("chat-side-bookmark-99").is_some());
        assert!(rt.find("chat-side-bookmark-remove-99").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == &tr("收藏列表")));
        assert!(texts.iter().any(|t| t == "关键决策摘要"));

        let (rx, ry) = rt.find("chat-side-bookmark-remove-99").unwrap();
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ToggleBookmark {
                bot,
                entry_id: 99,
                bookmarked: false,
            } if bot == "b1"
        )));

        let (bx, by) = rt.find("chat-side-bookmark-99").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert_eq!(rt.state.thread.as_deref(), Some("t-design"));
        let loc = rt
            .state
            .search
            .location
            .as_ref()
            .expect("bookmark click should invoke follow_search_hit");
        assert_eq!(loc.entry_id, 99);
        assert!(loc.assistant);
        assert_eq!(loc.scope.conversation.bot, "b1");
        assert_eq!(loc.scope.conversation.thread, "t-design");

        // Clicking a bookmark closes any open stage page and dismisses overlay/narrow chat_side.
        rt.update(|s, _| {
            s.stage.open = Some(crate::view::stage::MARKET);
            s.chat_side = true;
            crate::view::island_dock::measure(s, 700.0, 720.0, 10.0, false);
        });
        rt.frame(0.0);
        let (bx, by) = rt.find("chat-side-bookmark-99").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert_eq!(rt.state.stage.open, None);
        assert!(!rt.state.chat_side);
    }

    #[test]
    fn sidebar_tabs_slide_on_one_track_and_commit_on_release() {
        use rune::{Env, Runtime};
        let s = State {
            ready: true,
            developer: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "Coder"})],
            selected: Some("b1".into()),
            chat_side: true,
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, cx| {
                crate::view::lens::begin(s, cx.window_key());
                let k = crate::theme::kit(false);
                row()
                    .w_full()
                    .justify_end()
                    .child(panel(s, &k, 800.0))
                    .children(crate::view::lens::glass(s, &k, [0.; 2], 1.))
            },
            (500.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let selection = "selection-chat-side-tabs";
        let start = rt.presented(selection).unwrap().0[0];
        let target = rt.presented("chat-side-tab-changes").unwrap().0[0];
        let (cx, cy) = rt.find("chat-side-tab-changes").unwrap();
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        // Single frame after click: changes content must already be at full opacity (instant).
        rt.frame(0.0);
        assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Changes);
        let (entering, opacity) = rt
            .presented("chat-side-changes-empty")
            .expect("changes empty state rendered on first frame");
        assert_eq!(opacity, 1.0);
        rt.frame(0.05);
        let during = rt.presented(selection).unwrap().0[0];
        assert!(start < during && during < target);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.presented(selection).unwrap().0[0], target);
        assert!(entering[0] > rt.presented("chat-side-changes-empty").unwrap().0[0]);
        // Sliding the same icons back previews the move, committing only on release.
        let (ox, oy) = rt.find("chat-side-tab-overview").unwrap();
        rt.pointer_down(cx, cy);
        rt.frame(0.);
        assert!(rt.presented("tab-lens").is_some());
        rt.pointer_move(ox, oy);
        rt.frame(0.);
        assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Changes);
        rt.pointer_up(ox, oy);
        rt.frame(0.);
        assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Overview);
        assert!(
            !rt.elements()
                .iter()
                .any(|el| el.key.as_deref() == Some("tab-lens"))
        );
    }

    #[test]
    fn large_russian_context_totals_fit_without_cutting_the_count() {
        use rune::{Env, Runtime};
        for width in [252.0, 460.0] {
            let mut rt = Runtime::new(
                State {
                    font_size: 18.0,
                    ..State::default()
                },
                |s, _| {
                    context_totals(
                        &crate::theme::with_system_unscaled(s, false),
                        "Использовано 100%".into(),
                        Some("126k / 200k".into()),
                    )
                },
                (width, 100.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let elements = rt.elements();
            let bounds = |text: &str| {
                elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(text))
                    .unwrap()
                    .rect
            };
            let [x, y, w, h] = bounds("Использовано 100%");
            let [left, top, count, _] = bounds("126k / 200k");
            assert!(left + count <= width + 0.5);
            if width < 300.0 {
                assert!(top >= y + h - 0.5, "narrow: {top} vs {y} + {h}");
            } else {
                assert!(left >= x + w && top < y + h);
            }
        }
    }

    #[test]
    fn context_tab_renders_breakdown_disclosures_title_and_footer_hints() {
        use rune::{Env, Runtime};
        let mut s = State {
            ready: true,
            developer: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "Coder"})],
            selected: Some("b1".into()),
            chat_side: true,
            chat_side_tab: crate::model::ChatSideTab::Context,
            virtual_browser: Some(json!({"active":true})),
            ..State::default()
        };
        let compacted_at = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
        s.panel_cache.insert(
            crate::view::dev_context_path("b1", None),
            json!({
                "context": {
                    "used_tokens": 126_400,
                    "max_tokens": 200_000,
                    "free_tokens": 73_600,
                    "turns": 16,
                    "model": "claude-opus-5-5",
                    "continuation": true,
                    "last_compacted_at": compacted_at,
                    "breakdown": [
                        {"key": "messages", "tokens": 100_000},
                        {"key": "mcp_tools", "tokens": 9_400, "items": [{"name": "GitHub", "tokens": 9_400}]},
                        {"key": "system_tools", "tokens": 6_800, "items": [{"name": "island_save", "tokens": 6_800}]},
                        {"key": "system_prompt", "tokens": 5_200, "items": [{"name": "AGENTS.md", "tokens": 5_200}]},
                        {"key": "skills", "tokens": 2_500, "items": [{"name": "code-review", "tokens": 2_500, "shared": true}]},
                        {"key": "memory", "tokens": 2_500, "items": [
                            {"name": "MEMORY.md", "tokens": 1_650},
                            {"name": "共享记忆", "tokens": 850}
                        ]}
                    ]
                }
            }),
        );
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                panel(s, &k, 900.0)
            },
            (320.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let title_el = rt
            .elements()
            .into_iter()
            .find(|e| e.path.ends_with("chat-side-title"))
            .expect("chat-side-title rendered");
        assert_eq!(title_el.text.as_deref(), Some(tr("上下文").as_str()));
        let [left, _, width, _] = rt.presented("chat-side-tabs").unwrap().0;
        assert!(title_el.rect[0] + title_el.rect[2] <= left);
        assert!(rt.find("chat-side-tab-browser").is_some());
        assert!(rt.find("chat-side-tab-terminal").is_some());
        assert!(rt.find("chat-side-tab-changes").is_some());
        assert_eq!(width, 162.0, "five tabs on the compact track");

        // Multi-segment bar, breakdown rows, and compacted note render.
        assert!(rt.find("chat-side-context-bar").is_some());
        assert!(rt.find("chat-side-context-seg-messages").is_some());
        assert!(rt.find("chat-side-context-seg-mcp-tools").is_some());
        assert!(rt.find("chat-side-context-cat-free").is_some());
        assert!(rt.find("chat-side-context-compacted").is_some());
        assert!(rt.find("chat-side-context-items-memory").is_none());

        // Clicking the memory disclosure expands its items, clicking again collapses.
        let (mx, my) = rt.find("chat-side-context-section-memory").unwrap();
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(0.0);
        assert!(rt.find("chat-side-context-items-memory").is_some());
        assert!(rt.find("chat-side-context-item-memory-0").is_some());

        let (mx, my) = rt.find("chat-side-context-section-memory").unwrap();
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(0.0);
        assert!(rt.find("chat-side-context-items-memory").is_none());

        // While Bot is running, footer explains why compaction is temporarily disabled.
        assert!(rt.find("chat-side-context-hint").is_none());
        rt.update(|s, _| s.running = true);
        rt.frame(0.0);
        assert!(rt.find("chat-side-context-hint").is_some());
    }

    #[test]
    fn context_tab_shows_the_conversation_total_and_paid_spend() {
        use genmubot_client_core::i18n::t;
        use rune::{Env, Runtime};
        let s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "Coder"})],
            selected: Some("b1".into()),
            chat_side: true,
            chat_side_tab: crate::model::ChatSideTab::Context,
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                panel(s, &k, 900.0)
            },
            (320.0, 900.0),
            Env::new(false, 1.0),
        );
        let usd = crate::view::money::Currency::new(&rt.state).amount(1.5, 2);
        // The conversation's context, with this total; `None` is an older server's, with none.
        let mut show = |spend: Option<Value>| {
            rt.update(|s, _| {
                let mut context = json!({"used_tokens": 12_000, "max_tokens": 200_000, "turns": 3});
                if let Some(spend) = spend {
                    context["spend"] = spend;
                }
                s.panel_cache.insert(
                    crate::view::dev_context_path("b1", None),
                    json!({ "context": context }),
                );
            });
            rt.frame(0.0);
            let texts = |key: &str| -> Vec<String> {
                rt.elements()
                    .into_iter()
                    .filter(|e| {
                        !e.exiting
                            && (e.path.contains(&format!("/{key}/")) || e.path.ends_with(key))
                    })
                    .filter_map(|e| e.text)
                    .collect()
            };
            (
                texts("chat-side-context-tokens"),
                texts("chat-side-context-api"),
                texts("chat-side-context-api-unpriced"),
            )
        };
        let total = |api_usd: f64, api_unpriced: u64| {
            Some(json!({"tokens": 1_234_567, "api_usd": api_usd, "api_unpriced": api_unpriced}))
        };

        let (tokens, api, note) = show(total(0.0, 0));
        assert!(tokens.contains(&"1.2M".to_owned()), "{tokens:?}");
        assert!(
            api.is_empty() && note.is_empty(),
            "a subscription's tokens alone"
        );

        let (_, api, note) = show(total(1.5, 0));
        assert!(api.contains(&usd), "{api:?}");
        assert!(note.is_empty());

        let (_, api, note) = show(total(1.5, 12_000));
        assert!(api.contains(&usd), "{api:?}");
        assert_eq!(note, [t("另含 {0} 未计价 Token", &["12k"])]);

        // Paid tokens with no price are never shown as free.
        let (_, api, note) = show(total(0.0, 1_100));
        assert!(api.contains(&t("{0} Token 未计价", &["1.1k"])), "{api:?}");
        assert!(note.is_empty());

        let (tokens, api, note) = show(None);
        assert!(tokens.is_empty() && api.is_empty() && note.is_empty());
    }

    #[test]
    fn bookmarks_include_rooms_and_do_not_loop_on_failed_reads_until_view_changes() {
        let mut room_state = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "room-1", "name": "Ops Room", "members": ["b1", "b2"]})],
            selected: Some("room-1".into()),
            chat_side: true,
            ..State::default()
        };
        assert!(sync_bookmarks(&mut room_state));
        assert!(!sync_bookmarks(&mut room_state));
        assert!(!recent::sync(&mut room_state));
        assert_eq!(room_state.actions.len(), 1);
        let path = crate::model::bookmarks_path("room-1");
        crate::controller::apply_panel(
            &mut room_state,
            path,
            Ok(json!({"bookmarks":[{"entry_id":42,"preview":"Follow up"}]})),
        );
        assert!(bookmarks_section(&room_state, &crate::theme::kit(false)).is_some());

        let mut bot_state = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "Coder"})],
            selected: Some("b1".into()),
            chat_side: true,
            ..State::default()
        };
        let path = crate::model::bookmarks_path("b1");
        assert!(sync_bookmarks(&mut bot_state));
        assert_eq!(bot_state.actions.len(), 1);
        bot_state.actions.clear();

        // A failed bookmark read removes the null placeholder without triggering a per-frame loop.
        crate::controller::apply_panel(&mut bot_state, path, Err("unavailable".into()));
        assert!(!sync_bookmarks(&mut bot_state));
        assert!(bot_state.actions.is_empty());

        // Invalidating shortcuts or switching chat views allows a fresh read.
        bot_state.invalidate_chat_shortcuts("b1");
        assert!(sync_bookmarks(&mut bot_state));
    }

    #[test]
    fn opening_the_panel_asks_again_only_for_bookmarks_that_failed_to_load() {
        let mut s = State {
            ready: true,
            bots: vec![json!({"id": "b1", "name": "Coder"})],
            selected: Some("b1".into()),
            ..State::default()
        };
        let path = crate::model::bookmarks_path("b1");
        let reopen = |s: &mut State| {
            close(s);
            s.actions.clear();
            open(s);
            let asked = |action: &&Action| matches!(action, Action::ReadPanel(p) if *p == path);
            s.actions.iter().filter(asked).count()
        };
        assert_eq!(reopen(&mut s), 1);
        assert_eq!(reopen(&mut s), 0, "on its way");
        crate::controller::apply_panel(&mut s, path.clone(), Err("unavailable".into()));
        assert_eq!(reopen(&mut s), 1, "failed");
        let list = json!({"bookmarks": []});
        crate::controller::apply_panel(&mut s, path.clone(), Ok(list));
        assert_eq!(reopen(&mut s), 0, "loaded");
    }

    #[test]
    fn private_team_thread_shortcuts_scroll_in_place_and_preserve_draft() {
        use rune::{Env, Runtime};
        let mut s = State {
            ready: true,
            backend_session: Some(2),
            boot: json!({"team": {"company": "c1", "me": "alice"}}),
            bots: vec![json!({"id": "b1", "name": "TeamBot", "team": {"role": "member"}})],
            selected: Some("b1".into()),
            private_thread: Some("u-alice-b1".into()),
            thread: None,
            chat_side: true,
            composer: rune::TextEdit::new("unsent private draft"),
            messages: vec![json!({"id": "77", "entry": 77, "role": "assistant", "text": "Answer"})],
            ..State::default()
        };
        s.sync_message_keys();
        s.panel_cache.insert(
            crate::model::bookmarks_path("b1"),
            json!({
                "bookmarks": [{
                    "entry_id": 77,
                    "thread": "u-alice-b1",
                    "from": "bot",
                    "preview": "Private decision"
                }]
            }),
        );
        s.panel_cache.insert(
            crate::model::recent_cards_path("b1"),
            json!({
                "cards": [{
                    "entry_id": 77,
                    "ordinal": 0,
                    "thread": "u-alice-b1",
                    "title": "Private card"
                }]
            }),
        );
        let k = crate::theme::kit(false);
        // While already in the default private thread (`s.thread == None`), cards from `u-alice-b1`
        // should not add a redundant source subtitle row.
        let (_, compact_h) = recent::section(&s, &k).expect("recent cards rendered");
        assert_eq!(compact_h, 32. + 4. + 32.);

        // When viewing `:shared`, the card resolves the normalized `(None, None)` choice title.
        s.thread = Some(crate::composition::SHARED_CHAT_THREAD.into());
        let (_, with_source_h) = recent::section(&s, &k).expect("recent cards with source");
        assert_eq!(with_source_h, 32. + 4. + 40.);
        s.thread = None;

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                panel(s, &k, 900.0)
            },
            (320.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (bx, by) = rt.find("chat-side-bookmark-77").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert_eq!(rt.state.thread, None);
        assert!(rt.state.search.location.is_none());
        assert!(!rt.state.chat_loading);
        assert_eq!(rt.state.search.highlight.map(|(entry, _)| entry), Some(77));
        assert_eq!(rt.state.composer.text, "unsent private draft");
    }

    #[test]
    fn width_clamps_on_zoomed_desktop_and_dev_context_recovers_after_error() {
        let mut s = State {
            ready: true,
            developer: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "Coder"})],
            selected: Some("b1".into()),
            chat_side: true,
            chat_side_width: 640.0,
            ..State::default()
        };
        // Logical width 600pt (e.g. 780px physical width at 130% UI zoom) keeps the left resize
        // edge inside the window.
        super::island_dock::measure(&s, 600.0, 720.0, 10.0, false);
        assert_eq!(width(&s), 538.0); // 32pt rail, 20pt gutter and 10pt grip.
        s.islands
            .push(json!({"id":"git","name":"GitHub","kind":"github"}));
        super::island_dock::measure(&s, 600.0, 720.0, 10.0, false);
        assert_eq!(width(&s), 522.0); // Same clearance with a 48pt rail.
        super::island_dock::measure(&s, 1440.0, 900.0, 10.0, false);
        assert_eq!(width(&s), 640.0);

        let ctx_path = crate::view::dev_context_path("b1", None);
        assert!(super::conversation::sync_dev_context(&mut s));
        s.actions.clear();
        crate::controller::apply_panel(&mut s, ctx_path.clone(), Err("transient".into()));
        assert!(!s.panel_cache.contains_key(&ctx_path));
        assert!(!super::conversation::sync_dev_context(&mut s));
        assert!(s.actions.is_empty());

        // Explicitly opening the Context tab clears the failed read stamp so it retries.
        open_tab(&mut s, crate::model::ChatSideTab::Context);
        assert!(super::conversation::sync_dev_context(&mut s));
    }
}
