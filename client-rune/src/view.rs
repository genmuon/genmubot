//! Rune paints the workbench and owns its input; embedded content is a separate boundary.
use std::borrow::Cow;

use rune::{Color, Cx, El, GrowthSpec, ScrollSpec, col, el, row, text};
use rune_kit::{Kit, Markdown, TextInput};
use serde_json::Value;

use crate::model::{Action, JsonExt, State};
use crate::theme::{FocusHalo, font, line, tr};

pub mod action_card;
pub mod badge;
pub mod bot_avatar;
pub mod bot_details;
pub(crate) mod bot_exchange;
pub mod bot_intro;
pub mod bot_menu;
mod card_window;
mod cat_actions;
pub(crate) mod changes;
pub(crate) mod popout;
pub(crate) use changes::{github_ci_read, github_preview_answered};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use popout::file_dialog;
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(unused_imports))]
pub(crate) use popout::main_focused;
pub(crate) mod chat_drop;
mod chat_side;
pub(crate) use chat_side::remember as remember_chat_side;
pub mod checkbox;
pub mod choice_group;
mod code_block;
pub mod composer_attachments;
pub(crate) mod composer_drag_scroll;
pub mod confirm_dialog;
pub(crate) mod connector_widget;
pub mod content;
pub(crate) mod context_menu;
pub(crate) mod conversation;
pub(crate) mod coordination;
pub mod copy_field;
pub(crate) mod diff;
pub(crate) mod emoji_picker;
pub mod field;
pub mod icon_key;
pub mod icons;
pub mod island_dock;
pub mod list_row;
pub(crate) mod local_chats;
pub mod mail;
pub(crate) mod markdown;
pub mod market;
pub mod menu;
pub mod money;
pub(crate) mod motion;
pub mod notice;
pub(crate) mod old_data;
pub mod panels;
pub mod parts;
mod progress;
pub(crate) mod quick_action;
pub mod quota;
mod readable;
mod reader;
mod report;
pub mod repositories;
pub(crate) mod rich_links;
pub(crate) mod room;
mod run_steps;
pub(crate) mod selection_bar;
pub mod sidebar;
pub(crate) mod source_card;
pub mod space;
pub mod stage;
pub(crate) mod steps;
pub mod vault;
pub(crate) use sidebar::ENTRIES as OWNER_ENTRIES;
pub(crate) mod lens;
pub use lens::nav_choice;
pub mod tabs;
pub(crate) mod timeline;
mod update;
#[cfg(test)]
pub(crate) use update::parse_releases;
#[cfg(all(test, updates))]
pub(crate) use update::release_lead_end;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) use update::tasks_running;
pub(crate) use update::{Release, release_history, startup};
pub mod widget;
pub(crate) mod working;
use conversation::chat;
pub(crate) use conversation::{
    CLOSE_THREAD_PANEL, dev_context_path, sync_dev_context, sync_side_reads,
};
pub(crate) fn sync_composer_mentions(s: &mut State) {
    conversation::mentions::sync(s);
}
use sidebar::{owner_bar, sidebar, tab_bar};
pub(crate) use timeline::message_search_target;

pub use composer_attachments::{FilePicker, OffloadJob};
pub use motion::MotionState;

// The window buttons sit in the window's own top strip, above the panes and the chat.
const TRAFFIC_LIGHT_CENTER: f32 = 18.0;
pub(crate) const TRAFFIC_LIGHT_TOP: f32 = TRAFFIC_LIGHT_CENTER - rune::Chrome::TRAFFIC_LIGHT * 0.5;
const TRAFFIC_LIGHT_BOTTOM: f32 = TRAFFIC_LIGHT_TOP + rune::Chrome::TRAFFIC_LIGHT;

/// The toolbar's height in the window's corner: its keys and vertical padding.
const CORNER_HEIGHT: f32 = 32.0;
/// Its margin from the window's right edge, the side panel's own.
const CORNER_RIGHT: f32 = 10.0;
/// Minimum space for chat next to another control.
const MIN_CHAT_WIDTH: f32 = 420.0;

/// The toolbar's top in the window's top-right corner, in the canvas's points: level with a
/// Mac's traffic lights, and under Windows' caption keys, where the side panel
/// starts too.
fn corner_top(caption: f32, zoom: f32) -> f32 {
    if caption > 0.0 {
        (caption + 2.0) / zoom
    } else {
        (TRAFFIC_LIGHT_CENTER / zoom - CORNER_HEIGHT * 0.5).max(0.0)
    }
}

/// The chat's side panel's top: level with the panels on the left, and under a Windows window's
/// own buttons, which sit over the top-right corner at their own size whatever the zoom.
fn side_top(dock_top: f32, caption: f32, zoom: f32) -> f32 {
    dock_top.max((caption + 2.0) / zoom)
}

/// Keep the sheet's close button below the unscaled Windows caption. A full-height
/// sheet gives up space at the top, while a smaller dialog keeps its height.
fn sheet_below_caption(
    [left, top, w, h]: [f32; 4],
    bottom: f32,
    caption: f32,
    zoom: f32,
) -> [f32; 4] {
    if caption == 0.0 {
        return [left, top, w, h];
    }
    let top = side_top(top, caption, zoom);
    [left, top, w, h.min((bottom - top).max(0.0))]
}

/// Floats a drag preview beside the pointer, using Rune's measured bounds to stay in view.
fn drag_preview(s: &State, k: &Kit, key: &str, [x, y]: [f32; 2], face: El) -> [El; 2] {
    let anchor = format!("{key}-pointer");
    let touch = island_dock::narrow(s) && s.chat_carry.is_some();
    let (side, align, offset) = if touch {
        (rune::Side::Top, rune::Align::Center, 0.0)
    } else {
        (rune::Side::Bottom, rune::Align::Start, 10.0)
    };
    [
        el().key(anchor.clone())
            .size(0.0, 0.0)
            .absolute(x + offset, y)
            .a11y_hidden(),
        chat_drop::preview(
            s,
            crate::theme::raise(k, face.key(key).shadow(8.0, 20.0, Color::BLACK.alpha(0.18)))
                .anchored(anchor, side, align, 12.0)
                .raise()
                .a11y_hidden(),
        ),
    ]
}

pub fn poll_motion(state: &mut State, time: f64, tx: &mut rune::Tx) -> bool {
    motion::poll(state, time, tx)
        | island_dock::glance::poll(state, tx)
        | conversation::poll_task_time(state, tx)
        | composer_drag_scroll::poll(state, time, tx)
}

pub fn poll_file_picker(s: &mut State, tx: &mut rune::Tx) -> bool {
    composer_attachments::poll(s, tx)
        | content::image_region::poll(s, tx)
        | source_card::poll(s, tx)
}

pub fn poll_copied(s: &mut State) -> bool {
    copy_field::poll(s)
}

// Keep three quarters of a viewport on each side. Refill near the edge,
// so continuous scrolling can translate the mounted rows between commits.
pub fn virtual_column() -> El {
    col()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.75, 0.15)
}

/// Virtualized vertical column for uniform-height rows inside a scroll viewport.
/// Defaults to full width (`w_full()`); callers may chain `.key(...)`, `.gap(...)`,
/// `.virtual_rows_version(...)`, or `.on_visible_rows(...)`.
pub fn virtual_rows(
    count: usize,
    estimated_row_height: f32,
    key: impl for<'a> Fn(&'a State, usize) -> Cow<'a, str> + 'static,
    build: impl Fn(&State, usize) -> El + 'static,
) -> El {
    virtual_column()
        .w_full()
        .virtual_rows(count, estimated_row_height, key, build)
}

pub(in crate::view) fn str_cache_key(text: &str) -> (u64, usize) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    (h.finish(), text.len())
}

pub(in crate::view) type StrCache<V> = BoundedCache<(u64, usize), (std::sync::Arc<str>, V)>;

pub(in crate::view) struct BoundedCache<K, V> {
    entries: std::collections::HashMap<K, (V, usize)>,
    order: std::collections::VecDeque<K>,
    pub(in crate::view) total_bytes: usize,
    cap: usize,
    max_bytes: usize,
}

impl<K, V> BoundedCache<K, V> {
    pub(in crate::view) fn new(cap: usize, max_bytes: usize) -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
            total_bytes: 0,
            cap,
            max_bytes,
        }
    }

    pub(in crate::view) fn with_cap(cap: usize) -> Self {
        Self::new(cap, usize::MAX)
    }

    pub(in crate::view) fn clear(&mut self) {
        self.entries = Default::default();
        self.order = Default::default();
        self.total_bytes = 0;
    }

    #[cfg(test)]
    pub(in crate::view) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(in crate::view) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values().map(|(v, _)| v)
    }

    pub(in crate::view) fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: std::borrow::Borrow<Q> + Eq + std::hash::Hash,
        Q: Eq + std::hash::Hash + ?Sized,
    {
        self.entries.get(key).map(|(v, _)| v)
    }

    pub(in crate::view) fn insert(&mut self, key: K, value: V, bytes: usize)
    where
        K: Clone + Eq + std::hash::Hash,
    {
        if bytes > self.max_bytes {
            return;
        }
        if let Some((_, old_bytes)) = self.entries.insert(key.clone(), (value, bytes)) {
            self.total_bytes = self.total_bytes.saturating_sub(old_bytes) + bytes;
        } else {
            self.order.push_back(key);
            self.total_bytes += bytes;
        }
        while self.entries.len() > self.cap || self.total_bytes > self.max_bytes {
            let Some(evict) = self.order.pop_front() else {
                break;
            };
            if let Some((_, old_bytes)) = self.entries.remove(&evict) {
                self.total_bytes = self.total_bytes.saturating_sub(old_bytes);
            }
        }
    }
}

impl<V: Clone> BoundedCache<(u64, usize), (std::sync::Arc<str>, V)> {
    pub(in crate::view) fn get_or_insert_str(
        &mut self,
        src: &str,
        extra_bytes: impl FnOnce(&V) -> usize,
        build: impl FnOnce((u64, usize)) -> V,
    ) -> V {
        let key = str_cache_key(src);
        if let Some((cached, out)) = self.get(&key)
            && cached.as_ref() == src
        {
            return out.clone();
        }
        let out = build(key);
        let bytes = src.len().saturating_add(extra_bytes(&out));
        self.insert(key, (std::sync::Arc::from(src), out.clone()), bytes);
        out
    }
}

pub(crate) fn clear_render_caches() {
    crate::theme::clear_cache();
    markdown::clear_cache();
    widget::clear_cache();
    diff::clear_cache();
    code_block::clear_cache();
    lens::clear_cache();
    connector_widget::notion::clear_cache();
    connector_widget::pull::clear_cache();
    mail::clear_cache();
    space::page::clear_cache();
    space::grid::clear_cache();
    timeline::clear_cache();
}

fn primary_command_char(event: &rune::KeyEvent) -> Option<char> {
    if event.mods.alt {
        return None;
    }
    match &event.key {
        rune::Key::Command(c) => Some(c.to_ascii_lowercase()),
        rune::Key::Text(t) => {
            #[cfg(target_os = "macos")]
            let primary = event.mods.cmd && !event.mods.ctrl && !event.mods.alt;
            #[cfg(not(target_os = "macos"))]
            let primary = event.mods.ctrl && !event.mods.cmd && !event.mods.alt;
            if !primary {
                return None;
            }
            let mut chars = t.chars();
            let c = chars.next();
            c.filter(|_| chars.next().is_none())
                .map(|c| c.to_ascii_lowercase())
        }
        _ => None,
    }
    .filter(|c| !event.mods.shift || matches!(c, '+' | '='))
}

/// Share the appearance slider with detached windows, without routing chat shortcuts to them.
fn zoom_key(s: &mut State, event: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    use crate::model::{UI_SIZE, UI_SIZE_MAX, UI_SIZE_MIN, UI_SIZE_STEP};
    let next = match primary_command_char(event) {
        Some('+' | '=') => s.ui_size + UI_SIZE_STEP,
        Some('-') => s.ui_size - UI_SIZE_STEP,
        Some('0') => UI_SIZE,
        _ => return false,
    };
    if cfg!(any(target_os = "ios", target_os = "android"))
        || !s.ready
        || s.startup_update
        || s.fatal.is_some()
        || s.onboarding.active()
        || s.snapshot_preview
        || s.ui_size_held.is_some()
        || s.chat_side_drag.is_some()
        || s.composer_drag_height.is_some()
        || island_dock::covers_content(s)
        || has_modal_overlay(s)
        || has_active_preedit(s)
    {
        return false;
    }
    s.ui_size = next.clamp(UI_SIZE_MIN, UI_SIZE_MAX);
    tx.instant();
    true
}

fn has_active_preedit(s: &State) -> bool {
    s.composer.preedit().is_some()
        || s.search.input.preedit().is_some()
        || s.search.find.input.preedit().is_some()
        || s.queue_editor
            .as_ref()
            .is_some_and(|edit| edit.text.preedit().is_some())
        || s.thread_tools
            .as_ref()
            .and_then(|tools| tools.rename.as_ref())
            .is_some_and(|edit| edit.preedit().is_some())
        || s.edits.values().any(|edit| edit.preedit().is_some())
        || s.pages.values().any(|page| {
            page.edit.preedit().is_some()
                || page.block.preedit().is_some()
                || page
                    .ask
                    .as_ref()
                    .is_some_and(|ask| ask.edit.preedit().is_some())
                || page.notes.edit.preedit().is_some()
        })
        || s.bot_details.name.preedit().is_some()
        || s.bot_details.avatar.preedit().is_some()
        || s.bot_details.avatar_look.has_active_preedit()
        || s.bot_menu.group_name.preedit().is_some()
        || s.local_chats.has_active_preedit()
        || s.repositories.has_active_preedit()
        || s.connector_widgets.has_active_preedit()
        || s.grid.has_active_preedit()
        || s.room.has_active_preedit()
        || s.collaboration_filter
            .as_ref()
            .is_some_and(|edit| edit.preedit().is_some())
        || s.new_bot_look.has_active_preedit()
        || s.screen.has_active_preedit()
        || s.routines.form.as_ref().is_some_and(|form| {
            form.name.preedit().is_some()
                || form.time.preedit().is_some()
                || form.date.preedit().is_some()
                || form.watch_path.preedit().is_some()
                || form.custom_cron.preedit().is_some()
                || form.prompt.preedit().is_some()
        })
        || s.mail
            .all_uis()
            .any(crate::mail_operations::MailUi::has_active_preedit)
        || s.mail.drafts.values().any(|draft| {
            draft.to.preedit().is_some()
                || draft.cc.preedit().is_some()
                || draft.subject.preedit().is_some()
                || draft.text.preedit().is_some()
        })
        || s.mail.boxes.values().any(|mb| {
            mb.search.preedit().is_some()
                || mb.name.preedit().is_some()
                || mb.signature.preedit().is_some()
        })
        || s.space.has_active_preedit()
        || s.island_dock.has_active_preedit()
        || s.onboarding.has_active_preedit()
}

fn has_modal_overlay(s: &State) -> bool {
    s.mail.confirming()
        || space::confirming_delete(s)
        || content::pending_link(s).is_some()
        || s.context_menu.is_some()
        || context_menu::is_standard_open(s)
        || s.message_menu.is_some()
        || s.emoji_picker.is_some()
        || s.pick_kind.is_some()
        || s.bot_details.confirm.is_some()
        || s.routines.confirm_delete.is_some()
        || update::news_visible(s)
}

pub(crate) fn has_blocking_overlay(s: &State) -> bool {
    s.stage.open.is_some() || has_modal_overlay(s)
}

/// Keys nothing on screen took: global chat shortcuts and Escape closing floating cards.
pub fn window_key(s: &mut State, event: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    s.composer_drag_scroll.note_key_or_edit();
    if event.key == rune::Key::Command('a') {
        s.selection_keys.0 = true;
        return false;
    }
    if zoom_key(s, event, tx) {
        return true;
    }
    if has_active_preedit(s) {
        return false;
    }
    if !s.startup_update && s.fatal.is_none() && !s.onboarding.active() && !s.snapshot_preview {
        let command_char = primary_command_char(event);
        match command_char {
            Some(',') => {
                if s.panel.as_deref().is_some_and(panels::is_settings_page) {
                    panels::close(s);
                    return true;
                }
                if s.panel.is_none() && !has_modal_overlay(s) {
                    open_panel(s, "settings", Some("/settings"));
                    return true;
                }
            }
            Some('k') => {
                if s.panel.as_deref() == Some("search") {
                    panels::close(s);
                    return true;
                }
                if s.panel.is_none() && !has_modal_overlay(s) {
                    s.open_search();
                    return true;
                }
            }
            Some('f') if s.panel.is_none() && !has_blocking_overlay(s) => {
                if conversation::find::open(s) {
                    return true;
                }
            }
            Some('n') if s.panel.is_none() && !has_blocking_overlay(s) && s.ready => {
                if conversation::start_new_thread_shortcut(s) {
                    return true;
                }
            }
            Some(key @ ('[' | ']' | '1'..='9'))
                if s.panel.is_none() && !has_blocking_overlay(s) =>
            {
                let chat = s.draft_key();
                let switched = match key {
                    '[' => conversation::cycle_thread(s, -1),
                    ']' => conversation::cycle_thread(s, 1),
                    digit => conversation::switch_visible_bot(s, (digit as u8 - b'1') as usize),
                };
                // The field being typed in went away with its chat.
                let typing = tx.text_focused()
                    && ["chat-surface", "chat-side"]
                        .iter()
                        .any(|at| tx.focus_within(at));
                s.composer.focused |= typing && !quota::PHONE && s.draft_key() != chat;
                if switched {
                    return true;
                }
            }
            _ => {}
        }
    }
    if event.key != rune::Key::Escape {
        return false;
    }
    // Beside a card in its own window, what lies over the chat still closes.
    if s.popouts.top().is_some()
        && tx.window_key().is_none_or(|key| key == "main")
        && !has_modal_overlay(s)
        && conversation::close_over_chat(s)
    {
        return true;
    }
    if s.popouts
        .top()
        .is_some_and(|w| Some(w.key()) != tx.window_key())
    {
        return !popout::covers_main(s) && island_dock::glance::escape(s);
    }
    if panels::appearance::has_open_colour_card(s) {
        panels::appearance::close_colour_card(s);
        return true;
    }
    if s.selection.take().is_some() {
        return true;
    }
    if context_menu::standard_open_in(s, tx.window_key().filter(|key| *key != "main")) {
        context_menu::dismiss_standard(s);
        return true;
    }
    if update::close_news(s) {
        return true;
    }
    if s.usage.budget_editing {
        if !s.usage.budget_busy {
            s.usage.budget_editing = false;
            s.usage.budget_error = None;
        }
        return true;
    }
    if s.panel.is_none()
        && s.stage.open.is_none()
        && (conversation::find::close(s)
            || island_dock::glance::escape(s)
            || space::escape_selection(s))
    {
        return true;
    }
    // A card over the workbench with nothing over it.
    if s.panel.is_none() && stage::shows(s, stage::MARKET) {
        if !market::sheet::step_back(s) {
            stage::close(s);
        }
        return true;
    }
    if s.panel.is_none() && stage::shows(s, stage::COMPANY) {
        if s.hooks
            .navigation()
            .company_stage()
            .and_then(|c| c.management_page(s))
            .is_none()
            || !panels::step_back(s)
        {
            stage::close(s);
        }
        return true;
    }
    s.panel.is_none() && s.stage.open.is_none() && chat_side::escape_overlay(s)
}

pub fn open_link(s: &mut State, url: &str) {
    open_link_from(s, url, None)
}

const COMPANY_LINK: &str = "genmubot-company:";
const COMPANY_LINK_NOTICE: &str = "company-link-notice";

/// A container's short hostname can change on every restart. Keep the host ID
/// for routing, never as the default label or as the initial value of a rename.
pub fn usable_server_name(raw: &str) -> Option<&str> {
    let name = raw.trim();
    let container = matches!(name.len(), 12 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit());
    (!container && !matches!(name, "" | "这台 Mac" | "主服务器")).then_some(name)
}

pub fn server_display_name(raw: &str) -> String {
    usable_server_name(raw).map_or_else(|| tr("主服务器"), str::to_owned)
}

pub(crate) fn primary_computer(s: &State, path: &str) -> String {
    let machine = s
        .computers(path)
        .and_then(<[_]>::first)
        .and_then(|c| c.str_nonempty("name"));
    primary_label(s, machine)
}

fn primary_label(s: &State, machine: Option<&str>) -> String {
    if let Some(team) = s.team() {
        let (me, status, owned) = active_company_records(s);
        // A server can be replaced while the previous directory is still on screen.
        let name = owned
            .filter(|t| {
                team["server_host_id"]
                    .as_str()
                    .is_none_or(|id| t["host"]["id"] == id)
            })
            .and_then(|t| t["host"]["name"].as_str())
            .or_else(|| team["server_name"].as_str())
            .or_else(|| me.and_then(|m| m["server_name"].as_str()))
            .or_else(|| status.and_then(|m| m["server_name"].as_str()))
            .or(machine);
        return server_display_name(name.unwrap_or_default());
    }
    match machine {
        None | Some("这台 Mac" | "主服务器") => tr("当前工作台"),
        Some(name) => server_display_name(name),
    }
}

/// A computer's name as its select and list write it: an offline one says so.
fn computer_name(name: &str, online: bool) -> String {
    if online {
        name.to_owned()
    } else {
        format!("{name}\u{2003}{}", tr("离线"))
    }
}

pub fn active_company(s: &State) -> Option<&str> {
    s.team()?.str_nonempty("company")
}

fn active_company_records(s: &State) -> (Option<&Value>, Option<&Value>, Option<&Value>) {
    let Some(id) = active_company(s) else {
        return (None, None, None);
    };
    let me = s
        .hooks
        .policy()
        .company_me_path
        .and_then(|path| s.panel_cache.get(path))
        .filter(|me| me["company"] == id);
    let status = s
        .hooks
        .policy()
        .team_status_path
        .and_then(|path| s.panel_cache.get(path))
        .filter(|status| status["company"] == id);
    let directory = s.panel_cache.get(panels::OWNED_TEAMS);
    let owned = directory
        .and_then(|directory| directory["teams"].as_array())
        .and_then(|teams| teams.iter().find(|team| team["id"] == id));
    (me, status, owned)
}

pub fn active_company_name(s: &State) -> Option<&str> {
    let (me, status, owned) = active_company_records(s);
    let directory_name = owned
        .and_then(|team| team["name"].as_str())
        .filter(|name| !name.trim().is_empty());
    me.and_then(|me| me["team_name"].as_str())
        .or_else(|| status.and_then(|status| status["team_name"].as_str()))
        .or(directory_name)
}

pub fn company_link(s: &State, path: &str) -> Option<String> {
    Some(format!("{COMPANY_LINK}team/{}/{path}", active_company(s)?))
}

pub fn append_company_link(words: &mut String, s: &State, path: &str) {
    if let Some(link) = company_link(s, path) {
        words.push_str(&format!("\n<{link}>"));
    }
}

fn open_company_record(s: &mut State, path: &str) {
    if !s.with_hooks(|h, s| {
        h.navigation()
            .company_stage()
            .is_some_and(|c| c.open_record(s, path))
    }) {
        company_link_notice(s, tr("无法打开这条公司单据链接。"));
    }
}

fn company_link_notice(s: &mut State, words: String) {
    s.edits
        .insert(COMPANY_LINK_NOTICE.into(), rune::TextEdit::new(words));
}

fn open_company_link(s: &mut State, path: &str) {
    s.edits.remove(COMPANY_LINK_NOTICE);
    let Some((team, record)) = path
        .strip_prefix("team/")
        .and_then(|path| path.split_once('/'))
        .filter(|(team, _)| {
            team.len() == 11
                && team.as_bytes()[..3].iter().all(u8::is_ascii_lowercase)
                && team.as_bytes()[3..].iter().all(u8::is_ascii_digit)
        })
    else {
        company_link_notice(s, tr("无法打开这条公司单据链接。"));
        return;
    };
    if active_company(s) == Some(team) {
        open_company_record(s, record);
    } else {
        company_link_notice(
            s,
            genmubot_client_core::i18n::t(
                "这条单据链接属于团队 {0}。请切换到该团队后重新打开。",
                &[team],
            ),
        );
    }
}

/// `from`: the Bot whose words hold the link, else the chat's.
fn open_link_from(s: &mut State, url: &str, from: Option<&str>) {
    if let Some(path) = url.strip_prefix("genmubot-space:") {
        space::go_to(s, path);
    } else if let Some(path) = url.strip_prefix(COMPANY_LINK) {
        open_company_link(s, path);
    } else if !connector_widget::pull::open_link(s, url) && !content::open_bot_file(s, url, from) {
        s.dispatch(Action::OpenUrl(url.to_owned()));
    }
}

fn track_window_pointer(s: &mut State, point: rune::PointerEvent, tx: &mut rune::Tx) {
    s.selection_keys = (false, None);
    let down_known = crate::desktop::primary_pointer_down_known();
    crate::art::pointer(
        s,
        Some([point.window_x, point.window_y]),
        down_known.unwrap_or(false),
    );
    composer_drag_scroll::pointer_move(s, [point.window_x, point.window_y], down_known);
    tx.wake_after(std::time::Duration::ZERO);
    tx.live_only();
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    lens::begin(s, cx.window_key());
    panels::begin_reply_models();
    #[cfg(all(target_os = "macos", not(test)))]
    crate::desktop::follow_theme(&s.theme_mode);
    crate::theme::observe(s, cx);
    let k = crate::theme::with_system(s, cx.system_dark());
    let _ask_cat = notice::scope_ask_cat(sidebar::can_ask_cat(s));
    #[cfg(windows)]
    use crate::desktop::windows_chrome;
    #[cfg(windows)]
    let caption_height = if !s.fixture && !cfg!(test) {
        windows_chrome::HEIGHT
    } else {
        0.0
    };
    #[cfg(not(windows))]
    let caption_height = 0.0;
    // Before any screen returns: the startup Bots count a frame here, or each redraw makes new ones.
    let zoom = crate::theme::zoom(s);
    let size @ (width, height) = cx.window_size();
    let measured = cx.layout_size("window");
    let physical = measured.unwrap_or([width, height]);
    #[cfg(not(any(target_os = "android", target_os = "ios", target_os = "macos", windows)))]
    if let Some(size) = measured.filter(|_| !s.fixture) {
        crate::desktop::window_size::observe(size);
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let ([canvas_left, canvas_top], physical) = crate::hooks::default_hooks()
        .mobile()
        .safe_viewport(physical);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let [canvas_left, canvas_top] = [0.0, 0.0];
    crate::art::observe(s, cx.is_reduced_motion(), physical);
    crate::art::sharpness(s, cx.env().scale * zoom);
    // The mandatory check owns the window. Never mount setup or a saved workspace behind it.
    let entry = if s.startup_update {
        Some(startup(s, &k, cx.is_reduced_motion(), size))
    } else if let Some(message) = &s.fatal {
        let card_width = (width - 32.0).clamp(0.0, 456.0);
        let card = col()
            .w(card_width)
            .padding(28.0)
            .gap(12.0)
            .child(
                text(tr("需要更新"))
                    .font(font(&k, 20.0, 600.0))
                    .color(k.c.text_base),
            )
            .child(
                text(message.clone())
                    .font(font(&k, 15.0, 400.0).lh(line(&k, 22.0)))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
            );
        return col()
            .key("window")
            .role("alert")
            .label(tr("需要更新"))
            .w_full()
            .h_full()
            .fill(k.c.page)
            .child(crate::theme::aurora(s, &k, width, height))
            .child(crate::theme::page_probe(s).key("page"))
            .child(
                col()
                    .w_full()
                    .h_full()
                    .center()
                    .padding(16.0)
                    .child(crate::theme::surface(card, s, &k, 15)),
            );
    } else {
        crate::onboarding::view(s, &k, cx.is_reduced_motion(), size)
    };
    if let Some(mut view) = entry {
        s.motion.workbench_mount.set(None);
        let notice_width = (width - 24.0).clamp(0.0, 520.0);
        if !s.startup_update
            && let Some(notice) = update::notice(s, &k, notice_width, cx.is_reduced_motion())
        {
            view = view.pb(96.0).child(notice.pin(
                Some((width - notice_width) * 0.5),
                None,
                None,
                Some(12.0),
            ));
        }
        // Keyed like every other screen, so the window's size is measured here too.
        let window = el()
            .key("window")
            .role("window")
            .label("Genmubot")
            .w_full()
            .h_full()
            .child(view.pt(caption_height))
            .children(lens::glass(s, &k, [0., 0.], 1.));
        #[cfg(windows)]
        let window = if caption_height > 0.0 {
            window.child(windows_chrome::controls(s, &k))
        } else {
            window
        };
        return window.children(context_menu::text_layer(
            s,
            &k,
            [width, height],
            1.0,
            [0.0, 0.0],
            None,
        ));
    }
    let width = physical[0] / zoom;
    let height = physical[1] / zoom;
    motion::observe(s, width, cx.is_reduced_motion());
    // CSS media queries use the viewport, independently of Appearance's page zoom.
    let narrow = physical[0] <= 760.0;
    let titlebar_inset = if cfg!(target_os = "macos") {
        cx.titlebar_inset()
    } else {
        0.0
    };
    // Desktop titlebar switcher: right of macOS traffic lights, left of Windows minimize (mounted
    // inside `windows_chrome::buttons`), or top-left titlebar strip on Linux desktop. Mobile and
    // narrow non-desktop layouts mount the switcher inside the Bot list header instead.
    let titlebar_switcher = if cfg!(target_os = "macos")
        || (!narrow && !cfg!(any(windows, target_os = "ios", target_os = "android")))
    {
        s.hooks.navigation().team_switcher_trigger(s, &k, false)
    } else {
        None
    };
    let chrome_clearance = if titlebar_inset > 0.0 {
        (TRAFFIC_LIGHT_BOTTOM + 8.0) / zoom
    } else if narrow && caption_height > 0.0 {
        // A narrow window centres the chat header under the Windows account switcher.
        side_top(0.0, caption_height, zoom)
    } else if titlebar_switcher.is_some() {
        34.0 / zoom
    } else {
        0.0
    };
    let narrow_title_inset = if narrow { chrome_clearance } else { 0.0 };
    let narrow_shelf_top = (narrow_title_inset + 8.0).max(chrome_clearance);
    island_dock::measure(
        s,
        width,
        height,
        (10.0 + narrow_title_inset).max(chrome_clearance),
        narrow,
    );
    let on_bots_tab = narrow && s.selected.is_none() && island_dock::on_bots_tab(s);
    if !island_dock::is_shown(s, island_dock::BOT) {
        motion::clear_pins(s);
    }
    let dock_box = island_dock::geometry(s);
    let collaboration_page = coordination::workspace_visible(s);
    let dock_width = if narrow { 0.0 } else { island_dock::width(s) };
    let dock_left = if dock_width > 0.0 {
        dock_box.left
    } else {
        10.0
    };
    let sidebar_width = if dock_width > 0.0 {
        dock_left + dock_width
    } else {
        0.0
    };
    let stage_alone =
        narrow && stage::available(s) && s.stage.open.is_some() && !s.popouts.has_stage();
    let list_only = narrow && s.selected.is_none() && s.panel.is_none() && !stage_alone;
    let mut body = row()
        .key("workbench")
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        // At 760px and narrower the bot list runs edge to edge.
        .pl(if list_only { 0.0 } else { dock_left })
        .pr(if list_only { 0.0 } else { 10.0 })
        .pt(if list_only { 0.0 } else { 10.0 })
        .pb(10.0)
        // For any other field than the message box, whose own lists close first.
        .on_key_preview(|s: &mut State, event, tx| {
            event.key == rune::Key::Escape
                && tx.text_focused()
                && !s.composer.focused
                && !has_active_preedit(s)
                && !has_modal_overlay(s)
                && conversation::close_over_chat(s)
        });
    let widget_top = narrow_shelf_top + 36.0;
    let phone_size = [
        if list_only {
            width
        } else {
            (width - 20.0).max(0.0)
        },
        height - widget_top - island_dock::TAB_FLOOR,
    ];
    if let Some(panels) = island_dock::panels(s, &k, narrow, phone_size).filter(|_| !stage_alone) {
        let (top, bottom) = if narrow {
            // Off the Bot list, the widget bookmarks run along the top.
            let top = if on_bots_tab {
                narrow_title_inset
            } else {
                widget_top
            };
            (top, island_dock::TAB_FLOOR)
        } else {
            (dock_box.top - 10.0, dock_box.bottom)
        };
        body = body.child(
            panels
                .w(if list_only {
                    width
                } else if narrow {
                    (width - 20.0).max(0.0)
                } else {
                    dock_width
                })
                .pt(top)
                .pb((bottom - 10.0).max(0.0)),
        );
    }
    if stage_alone {
        body = body.children(stage::page(s, &k, true).map(|stage| {
            stage
                .w((width - 20.0).max(0.0))
                .h_full()
                .pt(narrow_title_inset)
                .pb((island_dock::TAB_FLOOR - 10.0).max(0.0))
        }));
    }
    let mut side_over = None;
    let mut corner = None;
    if (!narrow || s.selected.is_some()) && !stage_alone {
        let mut chat_top = if !narrow || s.selected.is_some() && dock_width == 0.0 {
            (chrome_clearance - 10.0).max(0.0)
        } else {
            0.0
        };
        // The toolbar in the window's top-right corner: the chat and its side panel start
        // under it.
        let mut clear = 0.0_f32;
        let (top, right) = (corner_top(caption_height, zoom), CORNER_RIGHT);
        let room = width - sidebar_width - right - 20.0;
        // Beside the chat while that leaves it as wide as the panes on the left do, over its
        // right edge in less.
        let side_open = !narrow && !collaboration_page && s.chat_side && s.selected.is_some();
        let side_w = chat_side::width(s);
        if !narrow && let Some(tools) = conversation::corner_tools(s, &k, width * zoom, room) {
            clear = top + CORNER_HEIGHT + 4.0;
            chat_top = chat_top.max(clear - 10.0);
            corner = Some(tools.pin(None, Some(top), Some(right), None));
        }
        let side = side_open && chat_side::fits_beside_chat(width, sidebar_width, side_w);
        // Under the toolbar when it is in the corner; the panel's height is what is left.
        let side_top = side_top(dock_box.top, caption_height, zoom).max(clear);
        let side_room = height - side_top - 10.0;
        let taken = sidebar_width + if side { side_w + 10.0 } else { 0.0 };
        body = body.child(
            chat(s, &k, narrow, width, height, width - taken)
                .pt(chat_top)
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0),
        );
        // The panel has one place in the window, docked or not, so its edge can be pulled across
        // the limit without being taken away. Docked, the row only keeps its room free.
        if side {
            body = body.child(el().instant_changes().w(side_w).a11y_hidden());
        }
        if side_open {
            side_over = Some(
                col()
                    .instant_changes()
                    .absolute(width - side_w - 10.0, side_top)
                    .h(side_room)
                    .child(chat_side::panel(s, &k, side_room)),
            );
        }
    }
    let mut window = col()
        .key("workbench-canvas")
        .absolute(canvas_left, canvas_top)
        .size(width, height)
        .origin(0.0, 0.0)
        .scale(zoom)
        .min_w(0.0)
        // A press on a bookmark leaves the keyboard in the field that is typed into. Escape
        // closes what it opened before that field hears the key and drops the words.
        .on_key_preview(|s: &mut State, event, _| {
            event.key == rune::Key::Escape && island_dock::glance::let_go(s)
        });
    // A phone's backdrop runs under the system bars too; see the end of this function.
    if caption_height == 0.0 && !cfg!(any(target_os = "android", target_os = "ios")) {
        window = crate::theme::desktop_canvas(window, s, &k, [width, height]);
    }
    if caption_height == 0.0 {
        window = window.child(
            row()
                .key("titlebar")
                .absolute(0.0, 0.0)
                .w_full()
                .h(34.0_f32.max(chrome_clearance * zoom) / zoom)
                .window_drag(),
        );
    }
    window = window.child(body).children(side_over).children(corner);
    if let Some(trigger) = titlebar_switcher {
        let left = if titlebar_inset > 0.0 {
            86.0 / zoom
        } else {
            12.0
        };
        let top = if titlebar_inset > 0.0 {
            (TRAFFIC_LIGHT_CENTER / zoom - 12.0).max(2.0)
        } else {
            (34.0 / zoom - 24.0).max(0.0) * 0.5
        };
        window = window.child(trigger.absolute(left, top));
    }
    window = window.children(island_dock::glance::double_click(
        s,
        [canvas_left, canvas_top],
        zoom,
    ));
    if !narrow {
        let rail_right = dock_left + dock_width + island_dock::rail_width(s);
        // Bookmark captions can extend over the adjacent Company or Market card.
        if !s.popouts.has_stage()
            && let Some(card) = stage::card(s, &k, [width, height], zoom, rail_right)
        {
            // Leave the dock and its drag targets available beside this floating card.
            window = window
                .child(crate::theme::shade(
                    el().key("stage-shade")
                        .absolute(rail_right, 0.0)
                        .size((width - rail_right).max(0.0), height)
                        .a11y_hidden(),
                    s,
                    &k,
                ))
                .child(card.transition(motion::dialog_fade(s)));
        }
        let shelf_top = if dock_width == 0.0 {
            (dock_box.top + 12.0).max(chrome_clearance)
        } else {
            dock_box.top + 12.0
        };
        window = window.child(
            s.motion.track_anchor(
                island_dock::shelf(s, &k, false, height - shelf_top - dock_box.bottom - 12.0)
                    .absolute(dock_left + dock_width, shelf_top),
                "island-shelf",
            ),
        );
        if dock_width > 0.0 && physical[0] > 900.0 {
            window = window.children(island_dock::grips(s, &k));
        }
        window = window.children(island_dock::drop_indicator(s, &k));
    }
    window = window.children(island_dock::glance::overlay(s, &k));
    window = window.children(widget::overlays(s, &k));
    let drop_target = chat_drop::phone_target(s, &k);
    let showing_target = drop_target.is_some();
    window = window.children(drop_target);
    let preview_width = (width - 16.0 / zoom).clamp(0.0, 220.0);
    let owns_carry = s.carry_window.as_deref().unwrap_or("main") == "main";
    if owns_carry {
        window = window.children(widget::carried(s, &k, preview_width).into_iter().flatten());
    }
    if owns_carry && (s.bot_carried.is_none() || !island_dock::detached(s, island_dock::BOT)) {
        window = window.children(mail::drag_chip(s, &k, preview_width).into_iter().flatten());
    }
    if !narrow && s.island_dock.collapsed {
        window = window.child(
            owner_bar(s, &k)
                .pin(Some(10.0), None, None, Some(10.0))
                .w(island_dock::OWNER_WIDTH),
        );
    } else if narrow && s.selected.is_none() {
        if !showing_target {
            window = window.child(tab_bar(s, &k, width - 20.0).pin(
                Some(10.0),
                None,
                Some(10.0),
                Some(8.0),
            ));
        }
        if s.panel.is_none() && !on_bots_tab && !stage_alone {
            window = window.child(
                island_dock::shelf(s, &k, true, 36.0)
                    .transition(motion::page_enter(10.0, 0.0))
                    .absolute(12.0, narrow_shelf_top)
                    .w((width - 24.0).max(0.0)),
            );
        }
    }
    if update::unhidden(s) && s.selected.is_none() {
        let left = if narrow { 10.0 } else { sidebar_width + 10.0 };
        let available = (width - left - 10.0).max(0.0);
        let notice_width = available.min(520.0);
        if let Some(notice) = update::notice(s, &k, notice_width, cx.is_reduced_motion()) {
            window = window.child(notice.pin(
                Some(left + (available - notice_width) * 0.5),
                None,
                None,
                Some(112.0),
            ));
        }
    }
    if s.panel.is_none()
        && let Some(menu) = timeline::approvals::editor_menu(s, &k)
    {
        window = window.children(menu);
    }
    let layer = if popout::owns_menu(s, None) {
        menu_layer(
            s,
            &k,
            [width, height],
            zoom,
            [canvas_left, canvas_top],
            cx,
            narrow,
        )
    } else {
        None
    };
    if let Some(panel) = popout::sheet_panel(s).filter(|_| !s.popouts.has_panel()) {
        let (w, h, left, top) = sheet_rect(s, &k, panel, [width, height], narrow);
        // A dialog on a desktop goes where it is dragged, keeping 48pt of it in the window; a
        // CardWindow has its own rules (`view/card_window.rs`).
        let card = (!narrow)
            .then(|| card_window::frame(s, panel, [width, height], zoom))
            .flatten();
        let bounds = sheet_below_caption(
            card.unwrap_or([left, top, w, h]),
            if card.is_some() {
                height - card_window::MARGIN
            } else {
                height
            },
            caption_height,
            zoom,
        );
        let [left, top, w, h] = bounds;
        let card = card.map(|_| bounds);
        let pinned = matches!(panel, "content" | mail::CARD | space::CARD);
        let movable = !narrow && card.is_none();
        let centred = [left, top];
        let [left, top] = if movable {
            moved(
                s.panel_moves.get(moves_with(panel)).copied(),
                centred,
                [w, width, height],
            )
        } else {
            centred
        };
        let reduced = cx.is_reduced_motion();
        window = window.child(panels::modal_shade(
            s,
            &k,
            Some("modal-shade"),
            [width, height],
        ));
        window = window.child(crate::theme::page_probe(s));
        let sheet_motion = if narrow && panels::is_settings_page(panel) && !reduced {
            // A full phone sheet covers another list. Keep both sets of text from blending.
            motion::overlay_transition(rune::Transition::offset(0.0, 14.0), false, reduced)
        } else if pinned {
            // Native WebView and PDF previews keep their final host rectangle.
            motion::dialog_fade(s)
        } else {
            motion::anchored_overlay(
                s,
                panel,
                [left, top, w, h],
                reduced,
                [canvas_left, canvas_top],
            )
        };
        let surface = sheet_body(s, &k, panel, w, physical[0], narrow);
        let sheet = match card {
            Some(rect) => card_window::drag(surface, panel, rect, [width, height], zoom),
            None => drag_sheet(surface, movable, panel, zoom, centred, [w, width, height]),
        };
        // Read only while the bar shows: a drag moves the boxes every frame.
        let boxes: Vec<[f32; 4]> = match s.selection {
            Some(_) => cx
                .selection_rects()
                .into_iter()
                .map(|[x, y, w, h]| [x - canvas_left, y - canvas_top, w, h])
                .collect(),
            None => Vec::new(),
        };
        let (sheet, origin) = match card {
            // The card and the grips just outside its rim are one modal: a press on a grip
            // resizes it rather than closing it. They enter together.
            Some(rect) => (
                card_window::hold(sheet, s, &k, panel, rect, [width, height], zoom),
                [rect[0] - card_window::OUT, rect[1] - card_window::OUT],
            ),
            None => (
                el().absolute(left, top).size(w, h).child(sheet.size(w, h)),
                [left, top],
            ),
        };
        let sheet = sheet
            .children(selection_bar::layer_in(
                s,
                &k,
                [width, height],
                &boxes,
                origin,
            ))
            // A modal owns both selection events and the pointer the characters follow.
            .on_pointer_move_local(track_window_pointer)
            .on_selection_change(|s: &mut State, change, _| selection_bar::heard(s, change))
            .transition(sheet_motion);
        // With reduced motion, the default child fades would still reveal the list underneath.
        let sheet = if reduced && panels::is_settings_page(panel) {
            sheet.instant_entrances()
        } else {
            sheet
        };
        // A press beside the remote screen is one that missed it, not a wish to leave.
        window = window.child(
            sheet
                .on_key(|s: &mut State, event, _| {
                    event.key == rune::Key::Escape && has_active_preedit(s)
                })
                .modal(panel != panels::screen::PAGE, dismiss_sheet),
        );
    } else if s.popouts.shades_main()
        && (update::news_visible(s) || !cx.window_focused() && !s.popouts.main_in_front)
    {
        window = window.child(panels::modal_shade(
            s,
            &k,
            Some("popout-shade"),
            [width, height],
        ));
    }
    if !s.popouts.has_stage() && !s.popouts.has_panel() {
        window = sheet_layers(
            window,
            s,
            &k,
            [width, height],
            layer,
            cx.is_reduced_motion(),
        );
    } else {
        window = window.children(layer);
        window = window.children(popout::widget_questions(
            s,
            &k,
            None,
            [width, height],
            cx.is_reduced_motion(),
        ));
    }
    if let Some(notice) = s.edits.get(COMPANY_LINK_NOTICE) {
        window = window.child(
            parts::toast(&k, COMPANY_LINK_NOTICE, &notice.text, |s| {
                s.edits.remove(COMPANY_LINK_NOTICE);
            })
            .pin(Some(16.0), Some(16.0), None, Some(60.0)),
        );
    }
    window = window.children(icon_key::name_layer(s, &k, [width, height], None));
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        window = window.children(composer_attachments::kind_layer(
            s,
            &k,
            [width, height],
            cx.is_reduced_motion(),
        ));
    }
    // When a modal sheet is open, the floating selection bar rides inside that modal so Rune's
    // modal hit-isolation keeps its buttons clickable without dismissing the sheet.
    if s.panel.is_none() && s.popouts.top().is_none() {
        let boxes: Vec<[f32; 4]> = match s.selection {
            Some(_) => cx
                .selection_rects()
                .into_iter()
                .map(|[x, y, w, h]| [x - canvas_left, y - canvas_top, w, h])
                .collect(),
            None => Vec::new(),
        };
        window = window.children(selection_bar::layer(s, &k, [width, height], &boxes));
    }
    if let Some(arrival) = crate::art::cat_arrival(s, width, height) {
        window = window.child(arrival);
    }
    if let Some(result) = crate::onboarding::completion(s, &k) {
        let top = if narrow {
            narrow_shelf_top + 80.0
        } else {
            80.0
        };
        window = window.child(
            el().pin(Some(sidebar_width), Some(top), Some(0.0), None)
                .center()
                .child(result),
        );
    }
    window = window.children(lens::glass(s, &k, [canvas_left, canvas_top], zoom));
    window = window.children(context_menu::text_layer(
        s,
        &k,
        [width, height],
        zoom,
        [canvas_left, canvas_top],
        None,
    ));
    let frame = el()
        .key("window")
        .role("window")
        .label("Genmubot")
        .w_full()
        .h_full()
        .clip_rounded(0.0)
        .fill(k.c.page)
        .on_pointer_move_local(track_window_pointer)
        .on_hover_change(|s: &mut State, inside, tx| {
            if !inside {
                crate::art::pointer(s, None, false);
                tx.wake_after(std::time::Duration::ZERO);
            }
            tx.live_only();
        })
        .on_selection_change(|s: &mut State, change, tx| {
            selection_bar::heard(s, change);
            composer_drag_scroll::selection_change(s, change, tx);
        })
        .on_window_focus(|s: &mut State, focused, _| {
            if !focused {
                s.selection = None;
                composer_drag_scroll::reset(s);
                popout::dismiss_window_menu(s, None);
            }
        });
    let frame = sidebar::guard_decisions(s, cx, frame);
    // Like the chat viewport, mount the whole workspace on every layout pass
    // of its first commit. Later panels and menus keep their own entrances.
    let commit = rune::commit_generation();
    let frame = if s.motion.workbench_mount.get().is_none_or(|at| at == commit) {
        s.motion.workbench_mount.set(Some(commit));
        frame.instant_entrances()
    } else {
        frame
    };
    #[cfg(windows)]
    if caption_height > 0.0 {
        return frame
            .child(
                crate::theme::aurora(s, &k, width, physical[1] / zoom)
                    .origin(0.0, 0.0)
                    .scale(zoom),
            )
            .child(crate::theme::page_probe(s).key("page"))
            .child(windows_chrome::drag())
            .child(window)
            .child(windows_chrome::buttons(s, &k));
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let [full_width, full_height] = cx.layout_size("window").unwrap_or(physical);
        return frame
            .child(
                crate::theme::aurora(s, &k, full_width / zoom, full_height / zoom)
                    .origin(0.0, 0.0)
                    .scale(zoom),
            )
            .child(crate::theme::page_probe(s).key("page"))
            .child(window);
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    frame.child(window)
}

/// Button.css `secondary` at md: the one button, drawn by `theme::Button`.
fn button(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    button_off(key, caption, k, false, action)
}

/// `button` that may be unavailable: dimmed, out of the focus order, and its press does nothing.
fn button_off(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    off: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(caption)
        .disabled(off)
        .on_press(action)
        .build_wrapped(k)
        .key(key)
}

/// `button_off` at the second size (`Button::compact`): a key on a line of words or capsules.
fn compact_off(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    off: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(caption)
        .compact()
        .disabled(off)
        .on_press(action)
        .build_wrapped(k)
        .key(key)
}

/// `button` for a Cancel or Skip beside the action it backs out of: the Ghost key
/// `confirm_dialog` gives its Cancel, so it never reads as a second primary.
fn ghost(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    ghost_off(key, caption, k, false, action)
}

/// `ghost` that may be unavailable, as `button_off` is.
fn ghost_off(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    off: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(caption)
        .variant(rune_kit::ButtonVariant::Ghost)
        .disabled(off)
        .on_press(action)
        .build_wrapped(k)
        .key(key)
}

/// EmptyState: a well waiting to be filled, its mark on a raised key over a serif title.
/// `small` is data-size="sm".
/// A choice key's mark: Solar's check when chosen, an empty ring otherwise (no text glyphs).
fn check_mark(k: &Kit, checked: bool) -> El {
    if checked {
        rune::icon(&icons::CHECK, 16.0)
            .color(k.c.text_accent)
            .a11y_hidden()
    } else {
        el().size(14.0, 14.0)
            .radius(crate::theme::radius::PILL)
            .border(1.5, k.c.text_faint)
            .a11y_hidden()
    }
}

pub fn empty_state(s: &State, k: &Kit, glyph: &'static rune::Icon, title: &str, small: bool) -> El {
    let (py, px) = if small { (8.0, 10.0) } else { (16.0, 12.0) };
    col()
        .w_full()
        .gap(6.0)
        .pt(py)
        .pb(py)
        .px(px)
        .items_center()
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::well_fill(k))
        .box_shadow(crate::theme::well_shade(k))
        .child(
            crate::theme::raise_on(k, el(), crate::theme::face_fill(k))
                .size(32.0, 32.0)
                .radius(crate::theme::radius::MD)
                .center()
                .child(rune::icon(glyph, 24.0).color(k.c.icon_base))
                .a11y_hidden(),
        )
        .child(
            text(title.to_owned())
                .font(crate::theme::title_font(s, k).lh(crate::theme::line(k, 23.8)))
                .color(k.c.text_base)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere()
                .align(rune::Align::Center),
        )
}

/// EmptyState size="sm" holding only a line of text: every list with nothing in it says so here.
pub fn empty_note(k: &Kit, line: &str) -> El {
    row()
        // Its own element: unkeyed, a card it replaces (or that replaces it) turns into it, and
        // the raised shadow runs into this sunken one as a dark block.
        .key(format!("empty-note-{line}"))
        .w_full()
        .py(8.0)
        .px(10.0)
        .center()
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::well_fill(k))
        .box_shadow(crate::theme::well_shade(k))
        .child(
            text(tr(line))
                .font(crate::theme::font(k, 13.0, 400.0).lh(crate::theme::line(k, 18.2)))
                .color(k.c.text_muted)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere()
                .align(rune::Align::Center),
        )
}

/// What every read shows until it answers: lines where its rows will be, and nothing moving.
pub fn loading(k: &Kit) -> El {
    col()
        .key("reading")
        .role("status")
        .label(tr("正在读取"))
        .w_full()
        .padding(10.0)
        .gap(14.0)
        .children([0.62, 0.86, 0.45].map(|share| {
            row()
                .w_full()
                .child(
                    el().h(10.0)
                        .grow(share)
                        .radius(crate::theme::radius::XS)
                        .fill(crate::theme::well_fill(k)),
                )
                .child(el().grow(1.0 - share))
        }))
}

/// Muted 13pt body line, wrapping anywhere.
pub fn muted(line: impl Into<String>, k: &Kit) -> El {
    text(line.into())
        .font(font(k, 13.0, 400.0))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

/// Muted 13pt selectable line that shrinks inside flex rows.
pub fn muted_selectable(line: impl Into<String>, k: &Kit) -> El {
    text(line.into())
        .font(font(k, 13.0, 400.0))
        .color(k.c.text_muted)
        .min_w(0.0)
        .wrap_anywhere()
        .selectable(true)
}

/// Shared loading placeholder that keeps a stable slot key and hides itself when an error is shown.
pub fn reading(s: &State, k: &Kit) -> El {
    // An anonymous loading label can otherwise become the first data card at the same slot.
    // The card grows immediately while its face is still transparent over its painted shadow.
    if s.error.is_some() {
        return el().key("company-reading");
    }
    loading(k).key("company-reading")
}

/// A paragraph of body copy: 13pt in the base ink, wrapping anywhere.
pub fn copy(value: impl rune::el::IntoTextStr, k: &Kit) -> El {
    text(value)
        .font(crate::theme::font(k, 13.0, 400.0).lh(crate::theme::line(k, 20.0)))
        .color(k.c.text_base)
        .wrap_anywhere()
}

/// A slider (see `parts::Slider`). `set` gets the stepped value as the key moves.
#[allow(clippy::too_many_arguments)]
fn slider(
    k: &Kit,
    key: &str,
    label: &str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    width: f32,
    value_text: &str,
    set: impl Fn(&mut State, f32) + Clone + 'static,
) -> El {
    let (min, max) = range.into_inner();
    parts::Slider {
        key: key.to_owned(),
        label: label.to_owned(),
        value,
        min,
        max,
        step,
        width,
        value_text: value_text.to_owned(),
        ticks: None,
        disabled: false,
    }
    .build(k, set, |_: &mut State, _| {})
}

/// Horizontal insets, glyph, gap and the visible label of one navigation row.
/// The column supplies its own padding and any trailing badge.
pub fn nav_row_width(k: &Kit, title: &str) -> f32 {
    let face = font(k, 13.0, 500.0);
    rune::text::measure(title, &[], face, None).0.ceil() + 2.0 * 8.0 + 15.0 + 8.0
}

/// Both settings sidebars add 8 pt on each side. Bound the width to leave room for the form.
fn nav_width(k: &Kit, minimum: f32, titles: impl Iterator<Item = &'static str>) -> f32 {
    titles
        .map(|title| nav_row_width(k, &tr(title)) + 16.0)
        .fold(minimum, f32::max)
        .min(220.0)
}

/// A dialog's side navigation row: the current one `theme::chosen`, its icon the Bold Duotone
/// drawing, which every other row takes under the pointer (`icons::hover_glyph`).
pub fn nav_row(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    title: &str,
    glyph: &'static rune::Icon,
    current: bool,
    height: f32,
) -> El {
    // The chosen row's words take the accent, as a chosen tab's do.
    let ink = if current {
        k.c.text_accent
    } else {
        k.c.text_base
    };
    let glyph_ink = if current { ink } else { k.c.icon_base };
    let over = icons::action_hover_ink(k, ink);
    let over = if over == ink { k.c.text_weak } else { over };
    let symbol = icons::hover_glyph(glyph, 15.0, 1.8, [glyph_ink, over], current).instant_changes();
    let entry = row()
        .key(key)
        .label(title)
        .focusable(true)
        .w_full()
        .h(height)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .hover_group()
        .hover(crate::theme::hover_fill(k));
    let entry = crate::theme::focus_ring(k, entry, crate::theme::radius::MD);
    let entry = entry
        .child(if current {
            symbol.group_color(over)
        } else {
            symbol
        })
        .child(
            text(title.to_owned())
                .font(crate::theme::font(k, 13.0, 500.0))
                .color(ink)
                .truncate()
                .help_when_truncated(title.to_owned()),
        );
    // A nested navigation column has its own highlight and drag targets.
    let scope = lens::nav_scope(entry.key_ref().unwrap_or("navigation"));
    if lens::column_lifted(scope) {
        entry.hover(rune::Color::TRANSPARENT)
    } else if current {
        let face = motion::selection(
            crate::theme::chosen(k, rune::el()),
            &format!("nav-{scope}"),
            crate::theme::radius::MD,
        );
        entry
            .paint_order(-1)
            .hover(rune::Color::TRANSPARENT)
            .child(face)
    } else {
        entry
    }
}

fn calendar_locale(language: &str) -> chrono::Locale {
    genmubot_client_core::i18n::locale_for(language)
        .replace('-', "_")
        .parse()
        .unwrap_or(chrono::Locale::en_US)
}

/// A day in a chat heading (with year) or a compact mail row (without it).
fn written_day(date: chrono::NaiveDate, language: &str, with_year: bool) -> String {
    let (full, short) = match language {
        "zh" | "zh-Hant" | "ja" => ("%Y年%-m月%-d日", "%-m月%-d日"),
        "ko" => ("%Y년 %-m월 %-d일", "%-m월 %-d일"),
        "en" => ("%B %-d, %Y", "%b %-d"),
        "de" => ("%-d. %B %Y", "%-d. %b"),
        "es" | "pt" => ("%-d de %B de %Y", "%-d %b"),
        _ => ("%-d %B %Y", "%-d %b"),
    };
    date.format_localized(
        if with_year { full } else { short },
        calendar_locale(language),
    )
    .to_string()
}

/// A numeric calendar day, in the order used by the selected language.
pub fn day(s: &State, date: chrono::NaiveDate) -> String {
    match s.language.as_str() {
        "en" => date.format("%-m/%-d/%Y").to_string(),
        "zh" | "zh-Hant" | "ja" => date.format("%Y/%-m/%-d").to_string(),
        language => date
            .format_localized("%x", calendar_locale(language))
            .to_string(),
    }
}

/// A select: the same 32pt well as a text field, its value on the left and a chevron at the end.
pub fn select_field(
    k: &Kit,
    key: &str,
    label: &str,
    value: &str,
    open: bool,
    disabled: bool,
    toggle: impl Fn(&mut State) + 'static,
) -> El {
    select_trigger(
        k,
        row()
            .key(key)
            .label(label)
            .a11y_value(value.to_owned())
            .w_full(),
        text(value.to_owned())
            .font(crate::theme::font(k, 13.0, 400.0))
            .color(k.c.text_base)
            .truncate(),
        open,
        disabled,
        toggle,
    )
}

pub(crate) fn select_trigger(
    k: &Kit,
    field: El,
    value: El,
    open: bool,
    disabled: bool,
    toggle: impl Fn(&mut State) + 'static,
) -> El {
    let field = crate::theme::well_state(
        k,
        field
            .role("combobox")
            .expanded(open)
            .focusable(!disabled)
            .disabled(disabled)
            .focus_halo(k, crate::theme::radius::MD)
            .h(32.0)
            .pr(8.0)
            .gap(6.0)
            .center_y(),
        crate::theme::Field::new(open).disabled(disabled),
    )
    .pl(10.0)
    .child(value.grow(1.0).min_w(0.0))
    .child(menu_chevron(open, 14.0).key("chevron").color(k.c.icon_base))
    .on_press(toggle);
    if disabled { field.opacity(0.45) } else { field }
}

fn menu_chevron(open: bool, size: f32) -> El {
    rune::icon(&icons::CHEVRON_DOWN, size)
        .animated_changes()
        .transition(rune::Transition::none())
        .rotate(if open { std::f32::consts::PI } else { 0.0 })
        .rotate_motion(motion::CONTROL_SPRING)
        .a11y_hidden()
}

pub const SELECT_OPEN: &str = "select-sm-open";

/// An open select's list on the menu surface (Menu.tsx), hung under `{key}-trigger`: a scrim that
/// closes it, then the menu. `current` is ticked; picking one closes it and calls `choose`.
#[allow(clippy::too_many_arguments)]
pub fn select_menu(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    options: &[String],
    current: Option<usize>,
    min_width: f32,
    choose: impl Fn(&mut State, usize, &mut rune::Tx) + Clone + 'static,
) -> [El; 2] {
    const MAX_WIDTH: f32 = 368.0;
    let list = options
        .iter()
        .enumerate()
        .fold(menu::Menu::new(MAX_WIDTH), |list, (i, option)| {
            let choose = choose.clone();
            list.item_tx(format!("option{i}"), option.clone(), move |s, tx| {
                s.edits.remove(SELECT_OPEN);
                choose(s, i, tx);
            })
            .checked(current == Some(i))
        });
    hung_menu(s, k, key, label, list, min_width.min(MAX_WIDTH))
}

/// Whether the list hung under `{key}-trigger` is open: one is at a time.
pub fn select_open(s: &State, key: &str) -> bool {
    s.edits
        .get(SELECT_OPEN)
        .is_some_and(|edit| edit.text == key)
}

/// Opens the list under `{key}-trigger`, or closes it when it is the open one.
pub fn toggle_select(s: &mut State, key: &str) {
    if select_open(s, key) {
        s.edits.remove(SELECT_OPEN);
    } else {
        let mut open = rune::TextEdit::new(key);
        // Opened over a half-typed message, which takes the keyboard back when the list closes.
        open.focused = conversation::typing(s, quota::PHONE);
        s.edits.insert(SELECT_OPEN.into(), open);
    }
}

/// Give selects about seven rows. Fit to the drawn field even during a panel transition.
fn fit_select(list: El, anchor: &str, height: f32) -> El {
    list.h(height.min(240.0))
        .anchored_fit(anchor, rune::Side::Bottom, rune::Align::Start, 4.0)
}

/// Any `list` hung as [`select_menu`] hangs its own, for a list whose rows carry more than a
/// name. Its items close it themselves (`toggle_select`).
pub(crate) fn hung_menu(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    list: menu::Menu<State>,
    min_width: f32,
) -> [El; 2] {
    let close = |s: &mut State| {
        s.edits.remove(SELECT_OPEN);
    };
    let [w, h] = list.size(k);
    let scrolled = parts::bare_scrollbar(
        k,
        col()
            .w_full()
            .h_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list.build(k)),
    );
    let anchor = format!("{key}-trigger");
    let surface = crate::theme::surface(
        clip_inside(scrolled, [crate::theme::corner(s, 10); 4]),
        s,
        k,
        10,
    )
    .key(format!("{key}-content"))
    .role("menu")
    .label(label.to_owned())
    // Menu::size already caps long names. A wider field can still set its own minimum.
    .w(w.max(min_width));
    let mut list = fit_select(surface, &anchor, h).modal(true, close);
    let in_card = s.popouts.width.get().is_some();
    if in_card || !s.edits.get(SELECT_OPEN).is_some_and(|open| open.focused) {
        list = list.focus_return(anchor);
    }
    [rune_kit::scrim(format!("{key}-scrim"), close), list]
}

/// Select size="sm": a 32pt key whose width defaults to its longest choice.
/// With `layer` it only mounts the open menu there (the trigger stays in the page).
#[allow(clippy::too_many_arguments)]
pub fn select_sm(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    options: Vec<String>,
    current: usize,
    disabled: bool,
    choose: impl Fn(&mut State, usize) + Clone + 'static,
    layer: Option<&mut Vec<El>>,
) -> El {
    let open = s
        .edits
        .get(SELECT_OPEN)
        .is_some_and(|edit| edit.text == key);
    let shown = options.get(current).cloned().unwrap_or_default();
    let face = crate::theme::font(k, 13.0, 400.0);
    let widest = options
        .iter()
        .map(|option| rune::text::measure(option, &[], face, None).0)
        .fold(0.0, f32::max);
    // A native select is never narrower than 112pt.
    let width = (widest + 38.0).ceil().max(112.0);
    let mine = key.to_owned();
    let toggle = move |s: &mut State| {
        if s.edits
            .get(SELECT_OPEN)
            .is_some_and(|edit| edit.text == mine)
        {
            s.edits.remove(SELECT_OPEN);
        } else {
            s.edits
                .insert(SELECT_OPEN.into(), rune::TextEdit::new(&mine));
        }
    };
    if let Some(layer) = layer {
        if open && !disabled {
            layer.extend(select_menu(
                s,
                k,
                key,
                label,
                &options,
                Some(current),
                width.max(132.0),
                move |s, index, _| choose(s, index),
            ));
        }
        return el();
    }
    select_trigger(
        k,
        row()
            .key(format!("{key}-trigger"))
            .label(label)
            .a11y_value(shown.clone())
            .w(width),
        text(shown)
            .key("value")
            .font(face)
            .color(k.c.text_base)
            .truncate(),
        open,
        disabled,
        toggle,
    )
}

/// TextLink with words only.
pub fn text_link(k: &Kit, key: &str, label: &str, press: impl Fn(&mut State) + 'static) -> El {
    tinted_link(k, key, label, k.c.text_accent, press)
}

/// TextLink in any tone (tone="danger" is the danger ink).
fn tinted_link(
    k: &Kit,
    key: &str,
    label: &str,
    ink: Color,
    press: impl Fn(&mut State) + 'static,
) -> El {
    link_capsule(k, key, label, ink, None).on_press(press)
}

/// TextLink, before its action: a 24pt capsule of `ink` words over a 7% wash of it, 12% under
/// the pointer, with the keyboard's focus ring. Every text link in the app is this one.
fn link_capsule(
    k: &Kit,
    key: &str,
    label: &str,
    ink: Color,
    glyph: Option<&'static rune::Icon>,
) -> El {
    let link = icon_key::keeps_typing(row(), quota::PHONE)
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(24.0)
        .px(10.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .focus_halo(k, crate::theme::radius::PILL)
        .fill(ink.alpha(0.07))
        .hover(ink.alpha(0.12));
    let words = text(label.to_owned())
        .font(crate::theme::font(k, 12.0, 500.0))
        .color(ink);
    match glyph {
        Some(glyph) => link
            .shrink()
            .gap(2.0)
            .child(rune::icon(glyph, 14.0).color(ink))
            .child(words.truncate_middle().help_when_truncated(label)),
        None => link.child(words.max_lines(1)),
    }
}

/// Disclosure.css: the chevron (stroke 2.4) turns a quarter round as the body opens.
pub fn disclosure_chevron(k: &Kit, open: bool) -> El {
    rune::icon(icons::stroked(&icons::CHEVRON_RIGHT, 2.4), 14.0)
        .color(k.c.icon_base)
        .animated_changes()
        .transition(rune::Transition::none())
        .rotate(if open {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        })
        .rotate_motion(motion::CONTROL_SPRING)
        .a11y_hidden()
}

/// Disclosure.css: a 28pt summary, the title then a chevron that turns down when open.
fn disclosure_head(k: &Kit, key: impl rune::memo::IntoMemoKey, title: String, open: bool) -> El {
    row()
        .key(key)
        .role("button")
        .label(title.clone())
        .expanded(open)
        .focusable(true)
        .w_full()
        .min_h(28.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::MD)
        .child(
            text(title)
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(disclosure_chevron(k, open))
}

/// Disclosure.css: one raised block; the 28pt bar keeps its place (the summary, a caption
/// `meta`, the chevron) and the content opens in a well under it.
pub fn disclosure(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    summary: El,
    meta: Option<String>,
    open: bool,
    toggle: impl Fn(&mut State) + 'static,
    content: impl FnOnce() -> El,
) -> El {
    let mut bar = row()
        .key(key)
        .role("button")
        .expanded(open)
        .focusable(true)
        .w_full()
        .min_h(28.0)
        .pl(10.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .hover(crate::theme::hover_fill(k))
        .corners(if open {
            [crate::theme::radius::MD, crate::theme::radius::MD, 0.0, 0.0]
        } else {
            [crate::theme::radius::MD; 4]
        })
        .focus_ring(1.5, -1.5, k.c.border_focus)
        .child(summary.grow(1.0).min_w(0.0));
    if let Some(meta) = meta {
        bar = bar.child(
            text(meta)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }
    bar = bar.child(disclosure_chevron(k, open)).on_press(toggle);
    let mut block = col().w_full().child(bar);
    if open {
        block = block.child(crate::theme::hairline(k)).child(
            col()
                .w_full()
                .gap(8.0)
                .py(8.0)
                .px(10.0)
                .fill(crate::theme::well_fill(k))
                .transition(motion::page_enter(0.0, -5.0))
                .child(content()),
        );
    }
    crate::theme::card(k).child(block.clip_rounded(crate::theme::radius::MD))
}

/// Disclosure quiet: a 24pt caption with its chevron turning down when open.
pub fn quiet_disclosure(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    title: String,
    open: bool,
) -> El {
    icon_key::keeps_typing(row(), quota::PHONE)
        .key(key)
        .role("button")
        .label(title.clone())
        .expanded(open)
        .focusable(true)
        .min_w(0.0)
        .shrink()
        .min_h(24.0)
        .px(6.0)
        .py(2.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::SM)
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::SM)
        .child(
            text(title)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_weak)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere(),
        )
        .child(disclosure_chevron(k, open))
}

/// A title and, on the same line, what tells it apart: `words` in the caption type, against
/// the far end.
pub(crate) fn titled(k: &Kit, title: El, words: &str, ink: Color) -> El {
    let aside = text(words)
        .font(font(k, 12.0, 400.0))
        .color(ink)
        .max_lines(1);
    titled_with(k, title, words, aside)
}

/// [`titled`] with an `aside` drawn by the caller, which says `words`. A long one is cut
/// before the title is, down to a few words.
pub(crate) fn titled_with(k: &Kit, title: El, words: &str, aside: El) -> El {
    const LEAST: f32 = 88.0;
    let (wide, _) = rune::text::measure(words, &[], font(k, 12.0, 400.0), None);
    row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(title.shrink().min_w(0.0))
        .child(
            row()
                .grow(1.0)
                .shrink_by(1000.0)
                .min_w(wide.ceil().min(LEAST))
                .center_y()
                .justify_end()
                .child(aside.shrink().min_w(0.0)),
        )
}

/// [`titled`] for an `aside` that is read whole, such as a time or a reason: without room for
/// both on one line it goes under the title, and neither is squeezed.
pub(crate) fn titled_or_under(title: El, aside: El) -> El {
    row()
        .grow(1.0)
        .min_w(0.0)
        .gaps(0.0, 8.0)
        .center_y()
        .justify_between()
        .flex_wrap()
        .child(title.shrink().min_w(0.0))
        .child(aside.shrink().min_w(0.0))
}

/// ListRow: a leading glyph, a title with a muted subtitle beside it, and something at the end.
fn list_row(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    lead: El,
    title: &str,
    ink: Color,
    subtitle: Option<String>,
    trailing: Option<El>,
) -> El {
    row_lines(k, key, lead, title, ink, subtitle, trailing, false)
}

/// ListRow where the page sets line-height 1.6 (Bot settings).
fn list_row_loose(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    lead: El,
    title: &str,
    ink: Color,
    subtitle: Option<String>,
    trailing: Option<El>,
) -> El {
    row_lines(k, key, lead, title, ink, subtitle, trailing, true)
}

#[allow(clippy::too_many_arguments)]
fn row_lines(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    lead: El,
    title: &str,
    ink: Color,
    subtitle: Option<String>,
    trailing: Option<El>,
    file: bool,
) -> El {
    let leading = if file { 1.6 } else { 1.4 };
    let title = text(title.to_owned())
        .font(font(k, 13.0, 500.0).lh(crate::theme::line(k, 13.0 * leading)))
        .color(ink);
    // A file's name is cut in the middle: its end says what it is.
    let title = if file {
        title.truncate_middle()
    } else {
        title.max_lines(1)
    };
    let words = match subtitle {
        Some(subtitle) => titled(k, title, &subtitle, k.c.text_muted),
        None => title.grow(1.0).min_w(0.0),
    };
    let mut line = row()
        .key(key)
        .w_full()
        .min_h(44.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(lead)
        .child(words);
    if let Some(trailing) = trailing {
        line = line.child(trailing);
    }
    line
}

/// List divided: rows with a hairline between them, on no surface of their own.
pub(crate) fn divided(k: &Kit, rows: Vec<El>) -> El {
    panels::list_rows(k, col().w_full().role("list"), rows)
}

/// A single card for a set of fields or records, with dividers only between rows.
fn grouped(k: &Kit, rows: Vec<El>) -> El {
    if rows.is_empty() {
        return col();
    }
    crate::theme::card(k)
        .px(10.0)
        .py(4.0)
        .child(divided(k, rows))
}

/// The same preferred content size drives inline sheets and independent desktop windows.
fn sheet_rect(
    s: &State,
    k: &Kit,
    panel: &str,
    [width, height]: [f32; 2],
    narrow: bool,
) -> (f32, f32, f32, f32) {
    let bot_delete = panel == "bot-menu" && s.bot_menu.deleting;
    if panel == "emoji-picker" {
        let w = 480.0_f32.min(width - 24.0);
        let h = 390.0_f32.min(height - 24.0);
        (w, h, (width - w) * 0.5, (height - h) * 0.5)
    } else if panel == "room" {
        let w = 400.0_f32.min(width - 24.0);
        let h = 436.0_f32.min(height - 24.0);
        (w, h, (width - w) * 0.5, (height - h) * 0.5)
    } else if bot_delete {
        let w = 400.0_f32.min(width - 24.0);
        let h = bot_menu::delete_height(s, k, w).min(height - 24.0);
        (w, h, (width - w) * 0.5, (height - h) * 0.5)
    } else if panel == conversation::CLOSE_THREAD_PANEL {
        // ConfirmDialog is Dialog sm: 400 wide.
        let w = 400.0_f32.min(width - 16.0);
        let h = (confirm_dialog::height(
            s,
            k,
            &tr(conversation::CLOSE_THREAD_TITLE),
            &conversation::close_thread_details(s),
            w,
        ) + s
            .error
            .as_deref()
            .map_or(0.0, |error| confirm_dialog::error_height(k, error, w)))
        .min(height - 16.0);
        (w, h, (width - w) * 0.5, (height - h) * 0.5)
    } else if panel == "message-tools" {
        let deleting = s.message_menu.as_ref().is_some_and(|m| m.confirm_delete);
        let w = (if deleting { 400.0_f32 } else { 330.0 }).min(width - 16.0);
        let h = if deleting {
            confirm_dialog::height(
                s,
                k,
                &tr(timeline::DELETE_TITLE),
                &tr(timeline::DELETE_DETAILS),
                w,
            )
        } else {
            170.0_f32
        }
        .min(height - 16.0);
        (w, h, (width - w) * 0.5, (height - h) * 0.5)
    } else if panel == "search" {
        let w = 480.0_f32.min(width - 16.0);
        // The scrim is padded 16pt; the search sheet drops 8% of the height more.
        let top = if narrow { 8.0 } else { 16.0 + height * 0.08 };
        let h = panels::search_height(s, k, w).min(height - top - 16.0);
        (w, h, (width - w) * 0.5, top)
    } else {
        // Settings, a letter, a file and a remote screen are CardWindows: sized below.
        let w = if narrow {
            width
        } else if panel == "new-bot" {
            bot_avatar::SHEET_W.min(width - 40.0)
        } else if panel == "usage" {
            panels::usage::sheet(s).min(width - 40.0)
        } else {
            760.0_f32.min(width - 40.0)
        };
        let h = if narrow {
            // A dialog on a phone: a sheet risen from the bottom, 8pt under the top.
            height - 8.0
        } else if panel == "usage" {
            760.0_f32.min(height - 32.0)
        } else if panel == panels::routines::PAGE {
            680.0_f32.min(height - 48.0)
        } else if panel == "new-bot" {
            panels::new_bot_height(s, k, w)
                .min(760.0)
                .min(height - 32.0)
        } else if s.hooks.navigation().account_pay_open(s) {
            // The ways to pay and the pay page under them: room for the page to fit whole.
            760.0_f32.min(height - 64.0)
        } else {
            560.0_f32.min(height - 64.0)
        };
        (
            w,
            h,
            (width - w) * 0.5,
            if narrow { 8.0 } else { (height - h) * 0.5 },
        )
    }
}

/// Build a single copy of the actual panel, with its existing data, actions and accessibility.
fn sheet_title(s: &State, panel: &str) -> String {
    let bot_delete = panel == "bot-menu" && s.bot_menu.deleting;
    if bot_delete {
        bot_menu::delete_title(s)
    } else if panel == "content"
        && let Some(source) = &s.source_preview
    {
        source.title()
    } else {
        tr(if panel == "content" {
            "附件预览"
        } else if panel == mail::CARD {
            "邮件"
        } else if panel == connector_widget::pull::CARD {
            "PR"
        } else if panel == bot_exchange::CARD {
            "对话"
        } else if panel == connector_widget::notion::CARD {
            "Notion"
        } else if panel == connector_widget::calendar::CARD {
            "Google 日历"
        } else if panel == space::CARD {
            "资料空间"
        } else if panel == "search" {
            "搜索"
        } else if panel == "room" {
            room::title(s)
        } else if panel == "emoji-picker" {
            "Emoji 头像选择器"
        } else if panel == conversation::CLOSE_THREAD_PANEL {
            conversation::CLOSE_THREAD_TITLE
        } else if panel == "message-tools" {
            "消息操作"
        } else if panel == "usage" {
            "用量"
        } else if panel == panels::routines::PAGE {
            "定时任务"
        } else if panel == panels::screen::PAGE {
            "远程屏幕"
        } else if panel == conversation::READINESS_PANEL {
            "检查开发环境"
        } else if panel == conversation::COMPUTER_GRANTS_PANEL {
            conversation::COMPUTER_GRANTS_TITLE
        } else if panel == "bot-settings" {
            "Bot 设置"
        } else {
            "设置"
        })
    }
}

fn sheet_body(s: &State, k: &Kit, panel: &str, w: f32, viewport: f32, narrow: bool) -> El {
    let bot_delete = panel == "bot-menu" && s.bot_menu.deleting;
    let pinned = matches!(panel, "content" | mail::CARD | space::CARD);
    let mut sheet = if panel == "content" {
        content::panel(s, k)
    } else if panel == space::CARD {
        space::card(s, k)
    } else if panel == mail::CARD {
        mail::card(s, k, w)
    } else if panel == connector_widget::pull::CARD {
        connector_widget::pull::card(s, k)
    } else if panel == bot_exchange::CARD {
        bot_exchange::card(s, k)
    } else if panel == connector_widget::notion::CARD {
        connector_widget::notion::card(s, k)
    } else if panel == connector_widget::calendar::CARD {
        connector_widget::calendar::card(s, k)
    } else {
        panels::panel(s, k, viewport)
    };
    if panels::is_settings_page(panel)
        && let Some(notice) = update::content(s, k, (w - 24.0).max(0.0))
    {
        sheet = col()
            .w_full()
            .h_full()
            .child(sheet.grow(1.0).min_h(0.0))
            .child(notice.mx(12.0).mb(8.0));
    }
    let corner = if narrow
        && !matches!(
            panel,
            "content"
                | "search"
                | "message-tools"
                | "room"
                | "emoji-picker"
                | "bot-menu"
                | conversation::CLOSE_THREAD_PANEL
        ) {
        let r = crate::theme::glass_radius(s);
        [r, r, 0.0, 0.0]
    } else {
        [crate::theme::corner(s, 5); 4]
    };
    let surface = crate::theme::surface(clip_inside(readable::readable(sheet), corner), s, k, 5);
    let sheet = surface
        .corners(corner)
        .key(if bot_delete {
            "workbench-menu"
        } else if panel == "search" {
            "search-modal"
        } else if panel == "emoji-picker" {
            "emoji-modal"
        } else {
            "settings-modal"
        })
        .role(if panel == conversation::CLOSE_THREAD_PANEL || bot_delete {
            "alertdialog"
        } else {
            "dialog"
        })
        .label(sheet_title(s, panel));
    let sheet = if matches!(
        panel,
        conversation::READINESS_PANEL | conversation::COMPUTER_GRANTS_PANEL
    ) {
        sheet.focus_return(conversation::MORE_MENU)
    } else {
        sheet
    };
    if pinned || panel == connector_widget::pull::CARD || panel == connector_widget::notion::CARD {
        context_menu::on_card(sheet, panel)
    } else {
        sheet
    }
}

/// Dismiss one layer, whether invoked by the modal or by the system Back key.
pub fn dismiss_sheet(s: &mut State) {
    if panels::step_back(s) {
        return;
    }
    if s.panel.as_deref() == Some("content") {
        content::close(s);
    } else if s.panel.as_deref() == Some(connector_widget::calendar::CARD) {
        connector_widget::calendar::close(s);
    } else if s.panel.as_deref() == Some("bot-menu") && s.bot_menu.deleting {
        bot_menu::cancel_delete(s);
    } else {
        panels::close(s);
    }
}

fn sheet_layers(
    mut window: El,
    s: &State,
    k: &Kit,
    [width, height]: [f32; 2],
    layer: Option<El>,
    reduced: bool,
) -> El {
    window = window.children(update::news_layer(s, k, [width, height], reduced));
    window = window.children(layer);
    if s.panel.as_deref() != Some("emoji-picker")
        && !popout::card_apart(s)
        && let Some(popup) = island_dock::popup(s, k, width, height)
    {
        window = window.child(popup);
    }
    window = window.children(space::layer(s, k, [width, height]));
    window = window.children(connector_widget::notion::layer(s, k, [width, height]));
    window = window.children(panels::overlays(s, k, [width, height]));
    if !popout::card_apart(s) || mail::widget_question(s).is_none() {
        window = window.children(mail::confirm_layer(s, k, [width, height], reduced));
    }
    window = window.children(content::link_layer(s, k, [width, height], reduced));
    window
}

fn full_key(s: &State, k: &Kit) -> El {
    let (label, glyph) = if s.card_full {
        ("还原", &icons::MINIMIZE2)
    } else {
        ("放大", &icons::MAXIMIZE2)
    };
    icon_button("card-full", tr(label), glyph, 28.0, k, |s| {
        s.card_full = !s.card_full
    })
}

pub fn icon_button(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static rune::Icon,
    size: f32,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    icon_key::icon_key(
        key,
        label,
        glyph,
        size,
        k,
        icon_key::Look::default(),
        action,
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn icon_button_corner(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static rune::Icon,
    size: f32,
    corner: f32,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    icon_key::icon_key_corner(
        key,
        label,
        glyph,
        size,
        corner,
        k,
        icon_key::Look::default(),
        action,
    )
}

fn round_icon_button(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static rune::Icon,
    size: f32,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    icon_key::round_icon_key(
        key,
        label,
        glyph,
        size,
        k,
        icon_key::Look::default(),
        action,
    )
}

fn round_icon_button_tx(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static rune::Icon,
    size: f32,
    k: &Kit,
    action: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    icon_key::round_icon_key_tx(
        key,
        label,
        glyph,
        size,
        k,
        icon_key::Look::default(),
        action,
    )
}

/// An IconButton that may be disabled: dimmed, with no hover and no press.
pub fn icon_button_off(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static rune::Icon,
    size: f32,
    k: &Kit,
    disabled: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let look = icon_key::Look::default().disabled(disabled);
    icon_key::icon_key(key, label, glyph, size, k, look, action)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn icon_button_off_corner(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static rune::Icon,
    size: f32,
    corner: f32,
    k: &Kit,
    disabled: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let look = icon_key::Look::default().disabled(disabled);
    icon_key::icon_key_corner(key, label, glyph, size, corner, k, look, action)
}

/// Use the same menu priority on focus loss, outside press and Escape.
fn close_team_menu(s: &mut State) -> bool {
    s.with_hooks(|h, s| {
        let nav = h.navigation();
        crate::hooks::ExtensionMenuKind::ALL
            .into_iter()
            .any(|kind| {
                nav.extension_active_menu(s, kind).is_some_and(|_| {
                    nav.extension_close_menu(s, kind);
                    true
                })
            })
    })
}

/// Menu.tsx: a dismiss layer over the whole window, the menu (and a submenu) on it. A menu taller
/// than the room it hangs in scrolls inside; on a phone, one opened at a point (a right-click or
/// a long press) is an action sheet along the bottom edge, its submenu a sheet over it.
fn menu_layer(
    s: &State,
    k: &Kit,
    view: [f32; 2],
    zoom: f32,
    origin: [f32; 2],
    cx: &rune::Cx<State>,
    narrow: bool,
) -> Option<El> {
    let reduced = cx.is_reduced_motion();
    // An open menu holds the keyboard, so only the first view of it can tell.
    let typing = popout::owns_menu(s, None)
        && (s.menu_over_draft.take() || conversation::typing(s, quota::PHONE));
    let nav = s.hooks.navigation();
    let ext_menu = crate::hooks::ExtensionMenuKind::ALL
        .into_iter()
        .find_map(|kind| Some((kind, nav.extension_active_menu(s, kind)?)));
    let panel = ext_menu.map(|(_, name)| name).or(s.panel.as_deref())?;
    let thread_drawer = panel == conversation::THREAD_MENU && (narrow || !s.chat_side);
    let thread_select = panel == conversation::THREAD_MENU && !thread_drawer;
    let (list, anchor, label) = match panel {
        menu if ext_menu.is_some_and(|(_, active)| active == menu) => {
            let (kind, _) = ext_menu?;
            let (list, label) = nav.extension_menu(s, k, kind, menu)?;
            (list, nav.extension_menu_trigger(s, kind, menu), label)
        }
        "bot-add" => (sidebar::add_menu(s), Some("new-bot".to_owned()), "新建"),
        sidebar::OWNER_MENU => (
            sidebar::owner_menu(s, k),
            Some("settings-entry".to_owned()),
            "我",
        ),
        "composer-tools" => (
            panels::tools_menu(s),
            Some("composer".to_owned()),
            "消息选项",
        ),
        repositories::PICKER => (
            repositories::picker(s, k),
            Some("composer".to_owned()),
            "GitHub 仓库",
        ),
        "bot-menu" => (
            bot_menu::menu(s, k)?,
            s.menu_at
                .is_none()
                .then(|| format!("bot-{}", s.bot_menu.bot.as_deref().unwrap_or(""))),
            "Bot 菜单",
        ),
        "message-tools" => (
            timeline::tools_menu(s, k)?,
            timeline::tools_anchor(s),
            if s.message_menu.as_ref().is_some_and(|m| m.reactions_only) {
                "贴表情"
            } else {
                "更多操作"
            },
        ),
        "composer-model" => (
            panels::model_menu(s, k, view[1]),
            panels::model_anchor(s),
            "模型选项",
        ),
        bot_details::APPROVAL_MENU => (
            bot_details::composer_approval_menu(s, k)?,
            Some(panel.to_owned()),
            "批准方式",
        ),
        conversation::THREAD_MENU => (
            conversation::thread_menu(s, k, narrow)?,
            Some(
                if thread_drawer {
                    "chat-side-toggle"
                } else {
                    panel
                }
                .to_owned(),
            ),
            "切换对话",
        ),
        conversation::MORE_MENU => (
            conversation::more_menu(s, view[0] * zoom, narrow)?,
            Some(panel.to_owned()),
            "更多操作",
        ),
        conversation::SEND_MENU => (
            conversation::send_menu(s),
            s.menu_at
                .is_none()
                .then(|| conversation::SEND_MODE.to_owned()),
            "发送选项",
        ),
        context_menu::PANEL => (context_menu::menu(s, k)?, None, "菜单"),
        island_dock::MENU => (
            island_dock::bookmark_menu(s)?,
            (s.menu_at.is_none() && (!narrow || island_dock::menu_widget(s).is_some()))
                .then(|| island_dock::menu_trigger(s))
                .flatten(),
            "挂件菜单",
        ),
        space::MENU => (space::item_menu(s)?, space::menu_anchor(s, panel), "菜单"),
        space::ADD => (space::add_menu(s), space::menu_anchor(s, panel), "新建"),
        space::BATCH_MOVE => (
            space::batch_move_menu(s)?,
            space::menu_anchor(s, panel),
            "移动到…",
        ),
        space::CRUMBS => (
            space::crumbs_menu(s),
            space::menu_anchor(s, panel),
            "上一级",
        ),
        mail::FOLDERS_MENU => (
            mail::folders_menu(s, k)?,
            mail::folders_anchor(s),
            "其他文件夹",
        ),
        connector_widget::MENU | connector_widget::TEAM_MENU => (
            connector_widget::menu(s, k)?,
            connector_widget::menu_anchor(s),
            "选择仓库",
        ),
        connector_widget::pull::BOT_MENU => (
            connector_widget::pull::bot_menu(s)?,
            connector_widget::pull::bot_menu_anchor(s),
            "交给 Bot 处理",
        ),
        _ => return None,
    };
    // The control that opened it takes focus back when it closes, or the message being typed.
    s.menu_over_draft.set(typing);
    let trigger = match panel {
        "composer-tools" | repositories::PICKER => Some("composer-plus".to_owned()),
        conversation::SEND_MENU => Some(
            if s.composer.text.trim().is_empty()
                && s.selected_attachments().is_empty()
                && s.selected_repositories().is_empty()
                && !s.attachment_busy()
                && s.may_stop()
            {
                "stop".to_owned()
            } else {
                anchor.clone().unwrap_or_else(|| "send".to_owned())
            },
        ),
        "bot-menu" => s.bot_menu.bot.as_ref().map(|id| format!("bot-{id}")),
        island_dock::MENU => island_dock::menu_trigger(s),
        _ => anchor.clone(),
    };
    let sheet = narrow
        && (matches!(
            panel,
            bot_details::APPROVAL_MENU
                | conversation::THREAD_MENU
                | conversation::MORE_MENU
                | repositories::PICKER
        ) || anchor.is_none()
            || popout::menu_pane(s).is_some_and(|id| !island_dock::is_shown(s, id)));
    let list = list.sheet(sheet);
    let size = list.size(k);
    let sections = if thread_drawer && s.thread_tools.is_none() {
        chat_side::drawer_sections(s, k)
    } else {
        [None, None]
    };
    let with_sections = sections.iter().any(Option::is_some);
    let scrolled = |list: menu::Menu, [above, below]: [Option<El>; 2]| {
        let viewport = col().w_full().min_h(0.0);
        let viewport = if above.is_some() || below.is_some() {
            viewport.shrink()
        } else {
            viewport.h_full()
        };
        parts::bare_scrollbar(
            k,
            viewport
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .children(above)
                .child(list.build(k))
                .children(below),
        )
    };
    let content = scrolled(list, sections);
    let sheet_motion = || {
        motion::overlay_transition(
            rune::Transition::offset(0.0, 24.0).combined(rune::Transition::opacity()),
            true,
            reduced,
        )
    };
    let close: fn(&mut State) = |s| {
        if !close_team_menu(s) {
            panels::close(s);
        }
    };
    let content = if thread_drawer {
        chat_side::thread_drawer(s, k, content)
    } else {
        content
    };
    let corners = [crate::theme::corner(s, 10); 4];
    let content = if with_sections {
        col()
            .min_h(0.0)
            .child(content.w_full().shrink().clip_corners(corners))
    } else {
        clip_inside(content, corners)
    };
    let mut surface = crate::theme::surface(content, s, k, 10)
        .key("workbench-menu")
        .role("menu")
        .label(tr(label))
        .w(size[0]);
    // Resolve the button in the window and frame that draw it, including a moving or
    // scrolling panel. Only a true pointer menu has window coordinates to convert.
    let named = anchor.as_deref().filter(|_| !thread_drawer && !sheet);
    surface = if thread_drawer {
        let w = chat_side::WIDTH.min((view[0] - 16.0).max(0.0));
        let top = anchor
            .as_deref()
            .and_then(|key| cx.window_layout(key))
            .map_or(8.0, |[_, y, _, h]| y + h + 6.0);
        let room = (view[1] - top - 8.0).max(0.0);
        let drawer = surface.absolute(view[0] - w - 8.0, top).w(w);
        let drawer = if with_sections {
            drawer.max_h(room)
        } else {
            drawer.h((size[1] + chat_side::THREAD_HEADER).min(room))
        };
        drawer.transition(motion::overlay_transition(
            rune::Transition::offset(24.0, 0.0).combined(rune::Transition::opacity()),
            true,
            reduced,
        ))
    } else if sheet {
        let [x, y, w, h] = menu::sheet_frame(size, view);
        surface.absolute(x, y).size(w, h).transition(sheet_motion())
    } else if let Some(key) = named {
        let end = key.starts_with("island-more-")
            || matches!(key, "new-bot" | space::ADD | space::BATCH_MOVE)
            || ext_menu.is_some_and(|(kind, _)| {
                kind != crate::hooks::ExtensionMenuKind::TeamSwitcher || cfg!(windows)
            })
            || matches!(
                panel,
                "composer-model" | bot_details::APPROVAL_MENU | conversation::MORE_MENU
            );
        let align = if end {
            rune::Align::End
        } else {
            rune::Align::Start
        };
        // The avatar label retracts when the menu opens. Anchor to the
        // fixed rail so the menu neither follows it nor covers the next keys.
        let (key, preferred) =
            if panel == sidebar::OWNER_MENU && !narrow && !s.island_dock.collapsed {
                ("owner-bar", rune::Side::Right)
            } else {
                (key, rune::Side::Bottom)
            };
        let (side, edge) = cx
            .anchor_placement("workbench-menu")
            .unwrap_or((preferred, align));
        let surface = surface.transition(motion::menu_transition(
            [
                if side == rune::Side::Left || edge == rune::Align::End {
                    1.
                } else {
                    0.
                },
                if side == rune::Side::Top { 1. } else { 0. },
            ],
            reduced,
        ));
        if thread_select {
            fit_select(surface.w(chat_side::thread_picker_width(s)), key, size[1])
        } else {
            surface.h(size[1]).anchored_fit(key, preferred, align, 6.0)
        }
    } else {
        let [x, y] = s.menu_at?;
        let point = [(x - origin[0]) / zoom, (y - origin[1]) / zoom];
        let [x, y, w, h] = menu::pointer_frame(point, size, view);
        surface
            .absolute(x, y)
            .size(w, h)
            .transition(motion::menu_transition(
                [
                    ((point[0] - x) / w.max(1.)).clamp(0., 1.),
                    if y < point[1] { 1. } else { 0. },
                ],
                reduced,
            ))
    };
    if let Some(trigger) = trigger.filter(|_| !typing) {
        surface = surface.focus_return(trigger);
    }
    if panel == conversation::THREAD_MENU
        && s.thread_tools
            .as_ref()
            .is_some_and(|tools| tools.rename.is_none())
    {
        surface = surface.on_key(|s: &mut State, event, _| {
            if matches!(event.key, rune::Key::Left | rune::Key::Escape) {
                s.thread_tools = None;
                return true;
            }
            false
        });
    }
    if panel == "bot-menu" {
        // SubMenu: → on its row opens it.
        surface = surface.on_key(|s: &mut State, event, tx| {
            if event.key != rune::Key::Right || s.bot_menu.moving {
                return false;
            }
            tx.focused()
                .is_some_and(|focused| bot_menu::open_focused(s, focused))
        });
    }
    let mut layer = el()
        .key("menu-layer")
        .absolute(0.0, 0.0)
        .size(view[0], view[1])
        .on_press(close)
        .on_key(|s: &mut State, event, _| event.key == rune::Key::Escape && has_active_preedit(s))
        .modal(true, close)
        .child(surface);
    if let Some(key) = named {
        let (width, height) = cx.window_size();
        layer = layer.size(width, height).anchored_backdrop(key);
    }
    if panel == "bot-menu"
        && let Some(groups) = bot_menu::submenu(s, k)
    {
        let groups = groups.sheet(sheet);
        let sub = groups.size(k);
        let (key, title) = bot_menu::aside_row(s);
        let submenu = crate::theme::surface(
            clip_inside(
                scrolled(groups, [None, None]),
                [crate::theme::corner(s, 12); 4],
            ),
            s,
            k,
            12,
        )
        .key("workbench-submenu")
        .role("menu")
        .label(tr(title));
        let submenu = if sheet {
            let [x, y, w, h] = menu::sheet_frame(sub, view);
            submenu.absolute(x, y).size(w, h)
        } else {
            // On a narrow widget neither side may fit. Open vertically so the
            // group field and its action remain usable at their natural width.
            let side = if view[0] >= size[0] + 2. * (sub[0] + 10.) {
                rune::Side::Right
            } else {
                rune::Side::Bottom
            };
            submenu
                .size(sub[0], sub[1])
                .anchored_fit(key, side, rune::Align::Start, 2.0)
        };
        layer = layer.child(
            submenu
                // ← closes only the submenu.
                .on_key(|s: &mut State, event, _| {
                    if event.key != rune::Key::Left {
                        return false;
                    }
                    s.bot_menu.moving = false;
                    s.bot_menu.confirm_delete_group = None;
                    true
                }),
        );
    }
    Some(layer)
}

/// A floating sheet's content, clipped to the glass's corners from inside it, so the clip
/// leaves the glass's own drop shadow (Glass.css) whole.
pub(crate) fn clip_inside(content: El, corners: [f32; 4]) -> El {
    col()
        .w_full()
        .h_full()
        .child(content.w_full().h_full().clip_corners(corners))
}

fn open_panel(s: &mut State, panel: &str, path: Option<&str>) {
    if panels::is_settings_page(panel) {
        panels::open(s, panel, path);
        if panel == "settings" {
            s.edits.remove("settings-mobile-reading");
            s.with_hooks(|h, s| h.navigation().on_surface_opened(s, "mobile-settings"));
        }
        if panel == "providers" && s.panel.as_deref() == Some("providers") && s.moves_bots() {
            // Opened on the primary's CLIs, with a tab for each of the owner's other computers.
            panels::providers::clear_node_edits(s);
            s.providers_computer = None;
            s.providers_computers_checked = Some(std::time::Instant::now());
            s.dispatch(Action::ReadPanel("/computers".into()));
        }
        return;
    }
    bot_intro::dismiss(s);
    s.mail.cancel_assistant();
    s.edits.remove(sidebar::SIGN_OUT_CONFIRM);
    s.with_hooks(|h, s| {
        if h.navigation().account_plan_page(s) && s.panel.as_deref() != Some(panel) {
            h.session().account_reset(s);
        }
        if s.panel.as_deref() == Some(panels::OWNED_TEAMS_PAGE) && panel != panels::OWNED_TEAMS_PAGE
        {
            h.navigation().team_cards_put_away(s);
        }
    });
    popout::show(s, panel);
    if let Some(path) = path {
        s.dispatch(Action::ReadPanel(path.to_owned()));
    }
}

#[cfg(test)]
#[path = "scale_tests.rs"]
mod scale_tests;
#[cfg(test)]
#[path = "ui_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
mod chat_ui_bug_tests;
#[cfg(test)]
#[path = "perf_ime_stress_tests.rs"]
mod perf_ime_stress_tests;

/// The sheet's place once moved: its centred place plus where it was dragged, held so 48pt of
/// it stays in the window and its top never leaves it.
fn moved(by: Option<[f32; 2]>, [left, top]: [f32; 2], [w, width, height]: [f32; 3]) -> [f32; 2] {
    let [dx, dy] = by.unwrap_or_default();
    [
        (left + dx).clamp(48.0 - w, (width - 48.0).max(48.0 - w)),
        (top + dy).clamp(0.0, (height - 48.0).max(0.0)),
    ]
}

/// Which sheet's place a panel shares: the settings pages are one window, so switching page
/// keeps it where it was dragged.
fn moves_with(panel: &str) -> &str {
    if panels::is_settings_page(panel) {
        "settings"
    } else {
        panel
    }
}

/// Dragging a sheet by any part that is not a control of its own moves it: a press on a key,
/// field or list still goes to that one.
fn drag_sheet(
    sheet: El,
    movable: bool,
    panel: &str,
    zoom: f32,
    centred: [f32; 2],
    frame: [f32; 3],
) -> El {
    if !movable {
        return sheet;
    }
    let panel = moves_with(panel).to_owned();
    readable::words_before_drag(sheet).on_drag(move |s: &mut State, drag, tx| match drag.phase {
        rune::Phase::Down => {
            s.panel_grab = s.panel_moves.get(&panel).copied().unwrap_or_default();
        }
        rune::Phase::Up if drag.cancelled() => {
            s.panel_moves.insert(panel.clone(), s.panel_grab);
        }
        _ => {
            let [gx, gy] = s.panel_grab;
            let to = [gx + drag.dx / zoom, gy + drag.dy / zoom];
            let [left, top] = moved(Some(to), centred, frame);
            s.panel_moves
                .insert(panel.clone(), [left - centred[0], top - centred[1]]);
            tx.instant();
        }
    })
}
