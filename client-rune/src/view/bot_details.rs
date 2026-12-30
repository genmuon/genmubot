//! Native BotDetails and MemoryNotes, each within its own resource scope.
use super::copy;
use crate::{
    bot_operations::{
        Access, BotAction, BotError, BotResult, Channel, ChannelAction, Effect, Intent, Resource,
    },
    model::{Action, JsonExt, State},
    theme::{font, tr},
};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{ControlSize, Kit, TextInput};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

#[path = "bot_details/access.rs"]
mod access;
pub(in crate::view) use access::{
    change_connector, computer_ready, connector_grant, lacks_permission,
};
pub(super) use access::{
    composer_approval, composer_approval_menu, development_readiness, has_team_computer_grants,
    request_development_readiness, team_computer_grants,
};
#[path = "bot_details/background.rs"]
pub(crate) mod background;
#[path = "bot_details/channels.rs"]
mod channels;
#[path = "bot_details/library.rs"]
mod library;
#[path = "bot_details/notes.rs"]
mod notes;
#[path = "bot_details/preview.rs"]
pub(crate) mod preview;
#[path = "bot_details/routines.rs"]
pub(in crate::view) mod routines;

const ACCESS_REFRESH: Duration = Duration::from_secs(3);
pub(super) const APPROVAL_MENU: &str = "composer-approval";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Profile,
    Access,
    Channels,
    Memory,
    Library,
    Routines,
}
#[derive(Clone)]
pub enum Confirmation {
    DeleteBot {
        files: bool,
    },
    FullAccess,
    DisconnectChannel(Channel),
    DeleteRoutine(String, String),
    /// Runs on: the desktop picked (None is the primary), the name it is shown by, and whether
    /// the Bot's folder goes along.
    MoveComputer(Option<String>, String, bool),
}
pub struct DetailsState {
    pub bot: Option<String>,
    pub tab: Option<Tab>,
    narrow_open: bool,
    pub name: TextEdit,
    pub renaming: bool,
    rename_pending: Option<(String, String)>,
    pub avatar: TextEdit,
    pub avatar_editing: bool,
    pub(super) avatar_look: super::bot_avatar::Look,
    avatar_origin: Value,
    pub confirm: Option<Confirmation>,
    pub reading: HashSet<String>,
    pub errors: HashMap<String, String>,
    pub next_poll: Option<Instant>,
    pub(crate) repos_open: bool,
    pub(crate) resources_open: HashSet<&'static str>,
    grants_collapsed: bool,
    connectors_expanded: bool,
    open_tool_grant: Option<(String, String)>,
    backgrounds: background::Cache,
    library: library::LibraryState,
    channels: channels::ChannelState,
}
impl Default for DetailsState {
    fn default() -> Self {
        Self {
            bot: None,
            tab: Some(Tab::Profile),
            narrow_open: false,
            name: TextEdit::new(""),
            renaming: false,
            rename_pending: None,
            avatar: TextEdit::new(""),
            avatar_editing: false,
            avatar_look: Default::default(),
            avatar_origin: Value::Null,
            confirm: None,
            reading: HashSet::new(),
            errors: HashMap::new(),
            next_poll: None,
            repos_open: false,
            resources_open: Default::default(),
            grants_collapsed: false,
            connectors_expanded: false,
            open_tool_grant: None,
            backgrounds: Default::default(),
            library: Default::default(),
            channels: Default::default(),
        }
    }
}

/// Reads the Bot into the settings' own state; false when it has none to show.
fn load(s: &mut State, bot: &str) -> bool {
    let Some(found) = s
        .bots
        .iter()
        .find(|item| item["id"].as_str() == Some(bot))
        .cloned()
    else {
        s.error = Some(tr("找不到这个 Bot，请刷新后再试。"));
        return false;
    };
    if !has_side_settings(&found) {
        return false;
    }
    s.bot_details.bot = Some(bot.into());
    s.bot_details.name = TextEdit::new(found["name"].as_str().unwrap_or(""));
    reset_page(s);
    // A scene has no backend to read it again.
    if !s.fixture {
        channels::forget(s, bot);
    }
    true
}
/// Opens the Bot's settings dialog: a two-column settings card on desktop, and a single-column
/// page sheet on narrow phone viewports.
pub fn open(s: &mut State, bot: &str, width: f32) {
    if !load(s, bot) {
        return;
    }
    let narrow = width <= 760.0 || super::island_dock::narrow(s);
    s.bot_details.narrow_open = narrow;
    super::bot_intro::dismiss(s);
    super::popout::show(s, "bot-settings");
    let special = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == Some(bot))
        .is_some_and(|b| !b["special"].is_null());
    if special || !narrow {
        select_tab(s, Tab::Profile);
    } else {
        s.bot_details.tab = None;
    }
}
pub(super) fn rename(s: &mut State, bot: &str) {
    let width = super::island_dock::window_width(s);
    let width = if width > 0.0 { width } else { 1180.0 };
    open(s, bot, width);
    if s.bot_details.bot.as_deref() == Some(bot) && s.panel.as_deref() == Some("bot-settings") {
        select_tab(s, Tab::Profile);
        let name = s.bot_details.name.text.clone();
        start_rename(s, &name);
    }
}
fn selected_side_bot(s: &State) -> Option<&Value> {
    let id = s.selected.as_deref()?;
    s.bots
        .iter()
        .find(|bot| bot["id"].as_str() == Some(id) && has_side_settings(bot))
}

/// Bind the side panel to the current chat after selection or a Bot list update.
pub(crate) fn sync_side_bot(s: &mut State) -> bool {
    if s.panel.as_deref() == Some("bot-settings") {
        let demoted = s
            .bot_details
            .bot
            .as_deref()
            .and_then(|id| s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)))
            .is_some_and(|bot| !has_side_settings(bot));
        if demoted {
            s.panel = None;
            reset_page(s);
            return true;
        }
        return false;
    }
    if !s.chat_side || super::island_dock::narrow(s) {
        return false;
    }
    let target = selected_side_bot(s).and_then(|bot| bot["id"].as_str());
    if target == s.bot_details.bot.as_deref() {
        return false;
    }
    if let Some(bot) = target.map(str::to_owned) {
        return load(s, &bot);
    }
    s.bot_details.bot = None;
    s.bot_details.name = TextEdit::new("");
    reset_page(s);
    true
}

fn side_target(s: &State) -> Option<&Value> {
    if super::chat_side::on_overview(s)
        && !super::island_dock::narrow(s)
        && s.bot_details.bot == s.selected
    {
        selected_side_bot(s)
    } else {
        None
    }
}
/// The settings are on screen: a phone's sheet, or beside the Bot's chat with nothing over it.
pub(super) fn showing(s: &State) -> bool {
    match s.panel.as_deref() {
        Some("bot-settings") => true,
        None => side_target(s).is_some(),
        _ => false,
    }
}
fn reset_access_view(s: &mut State) {
    if s.edits.get(crate::view::SELECT_OPEN).is_some_and(|edit| {
        edit.text.starts_with("bot-") || edit.text.starts_with("team-approval-")
    }) {
        s.edits.remove(crate::view::SELECT_OPEN);
    }
    s.bot_details.grants_collapsed = false;
    s.bot_details.connectors_expanded = false;
    s.bot_details.resources_open.clear();
    s.edits.retain(|key, _| !key.starts_with("bot-link-edit-"));
}
/// Leaves a page: what it asked and its half-made connections go with it.
fn leave(s: &mut State) {
    s.bot_details.confirm = None;
    s.bot_details.open_tool_grant = None;
    s.bot_details.repos_open = false;
    s.edits.remove(AVATAR_HOVER);
    preview::close(s);
    reset_access_view(s);
    channels::reset(s);
}
pub(super) fn go_back(s: &mut State, tx: &mut Tx) {
    back(s);
    tx.scroll_to_instant("bot-details-body", 0.0, 0.0);
    tx.instant();
}

pub(super) fn step_back_panel(s: &mut State) -> bool {
    if s.bot_details.avatar_editing {
        if s.bot_details.avatar_look.asking() {
            s.bot_details.avatar_look.dismiss_asking();
            return true;
        }
        if !locked(s) {
            s.bot_details.avatar_editing = false;
            super::bot_avatar::clear_custom_flags(s);
        }
        return true;
    }
    if s.bot_details.confirm.is_some() {
        if !locked(s) {
            s.bot_details.confirm = None;
        }
        return true;
    }
    if s.edits.remove(crate::view::SELECT_OPEN).is_some() {
        return true;
    }
    if s.bot_details.renaming {
        s.bot_details.renaming = false;
        s.bot_details.rename_pending = None;
        return true;
    }
    let mobile = is_mobile(s, 0.0);
    if mobile
        && s.bot_details.tab.is_some()
        && s.bot_details
            .bot
            .as_deref()
            .and_then(|id| s.bots.iter().find(|b| b["id"].as_str() == Some(id)))
            .is_some_and(|b| b["special"].is_null())
    {
        back(s);
        return true;
    }
    false
}

pub(super) fn close_panel(s: &mut State) {
    super::notice::repair::clear(s, super::notice::repair::Page::Access);
    s.bot_details.renaming = false;
    s.bot_details.rename_pending = None;
    s.bot_details.avatar_editing = false;
    super::bot_avatar::clear_custom_flags(s);
    back(s);
}

/// Back to the list of pages on narrow viewports.
pub(super) fn back(s: &mut State) {
    s.bot_details.tab = None;
    leave(s);
}
fn reset_page(s: &mut State) {
    back(s);
    s.bot_details.renaming = false;
    s.bot_details.rename_pending = None;
    s.bot_details.avatar_editing = false;
    super::bot_avatar::clear_custom_flags(s);
    s.bot_details.next_poll = None;
    s.bot_details.library = Default::default();
}

/// The name or the face is being changed beside the chat, not in the settings card.
pub(super) fn edits_on_overview(s: &State) -> bool {
    (s.bot_details.renaming || s.bot_details.avatar_editing)
        && s.panel.as_deref() != Some("bot-settings")
        && s.bot_details.bot == s.selected
}

pub(super) fn leave_overview(s: &mut State) {
    if !super::island_dock::narrow(s)
        && s.panel.as_deref() != Some("bot-settings")
        && s.bot_details.bot == s.selected
    {
        s.bot_details.avatar_editing = false;
        super::bot_avatar::clear_custom_flags(s);
        s.bot_details.renaming = false;
        s.bot_details.rename_pending = None;
        leave(s);
    }
}

pub(super) fn side_closed(s: &mut State) {
    leave_overview(s);
}

fn enter(s: &mut State, bot: &str, tab: Tab) {
    if s.bot_details.bot.as_deref() == Some(bot) || load(s, bot) {
        select_tab(s, tab);
    }
}
pub(super) fn take_library_preview(s: &mut State) -> bool {
    library::take_preview(s)
}
pub fn operations_locked(s: &State) -> bool {
    fn mutation(action: &Action) -> bool {
        match action {
            Action::Scoped { action, .. } => mutation(action),
            other => other.is_mutation(),
        }
    }
    !s.ready || s.busy || s.actions.iter().any(mutation)
}
fn locked(s: &State) -> bool {
    operations_locked(s)
        || s.bot_details
            .bot
            .as_deref()
            .is_some_and(|bot| s.computer_move_pending(bot))
}
fn confirm_error_path(bot: &str, confirmation: &Confirmation) -> Option<String> {
    match confirmation {
        Confirmation::DeleteBot { .. }
        | Confirmation::FullAccess
        | Confirmation::MoveComputer(..) => Some(Resource::Bot(bot.to_owned()).path()),
        Confirmation::DisconnectChannel(channel) => Some(
            Resource::Channel {
                bot: bot.to_owned(),
                channel: *channel,
            }
            .path(),
        ),
        Confirmation::DeleteRoutine(..) => None,
    }
}

pub(super) fn start_confirm(s: &mut State, confirmation: Confirmation) {
    if let Some(bot) = s.bot_details.bot.as_deref()
        && let Some(path) = confirm_error_path(bot, &confirmation)
    {
        s.bot_details.errors.remove(&path);
    }
    s.bot_details.confirm = Some(confirmation);
}

fn start_delete(s: &mut State) {
    start_confirm(s, Confirmation::DeleteBot { files: false });
}

fn queue(s: &mut State, action: BotAction) {
    if action.is_mutation()
        && (locked(s)
            || action
                .target_bot()
                .is_some_and(|bot| s.computer_move_pending(bot)))
    {
        return;
    }
    if action.is_mutation() {
        s.error = None;
    }
    if let Some(resource) = resource_for(&action) {
        s.bot_details.errors.remove(&resource.path());
    }
    s.dispatch(Action::BotOperation(action));
}
fn request(s: &mut State, action: BotAction, resource: Resource) {
    if !s.ready && !s.fixture {
        return;
    }
    if s.bot_details.reading.insert(resource.path()) {
        queue(s, action);
    }
}
pub(super) fn read_routines(s: &mut State, bot: &str) {
    if !s.ready && !s.fixture {
        return;
    }
    let path = Resource::Routines(bot.into()).path();
    if s.bot_details.reading.insert(path.clone()) {
        s.bot_details.errors.remove(&path);
        s.dispatch(Action::ReadPanel(path));
    }
}
pub(crate) fn select_tab(s: &mut State, tab: Tab) {
    if s.bot_details.tab != Some(tab) {
        channels::reset(s);
    }
    s.bot_details.tab = Some(tab);
    s.bot_details.avatar_editing = false;
    super::bot_avatar::clear_custom_flags(s);
    s.bot_details.renaming = false;
    s.bot_details.rename_pending = None;
    preview::close(s);
    s.bot_details.confirm = None;
    s.bot_details.next_poll = None;
    s.bot_details.repos_open = false;
    reset_access_view(s);
    s.bot_details.open_tool_grant = None;
    if tab == Tab::Memory {
        s.edits.remove(super::market::sheet::BOT_SKILL_SEARCH);
    }
    read_tab(s, tab);
}

/// Reads what a page shows and leaves what is being typed on it, as when the connection returns.
pub(crate) fn read_tab(s: &mut State, tab: Tab) {
    let Some(bot) = s.bot_details.bot.clone() else {
        return;
    };
    let found = s
        .bots
        .iter()
        .find(|item| item["id"].as_str() == Some(&bot))
        .cloned()
        .unwrap_or(Value::Null);
    match tab {
        Tab::Access => {
            if found["team"]["role"] == "admin" {
                super::panels::refresh_team_scope(s);
            }
            if let Some(path) = crate::model::team_connectors_for(&found) {
                s.bot_details.errors.remove(&path);
                s.dispatch(Action::ReadPanel(path));
            }
            if crate::capabilities::ssh_deployment_for_bot(&found)
                && let Some(path) = crate::model::team_deployment_for(&found)
            {
                s.bot_details.errors.remove(&path);
                s.dispatch(Action::ReadPanel(path));
            }
            if found.get("members").is_none() {
                request(
                    s,
                    BotAction::ReadMailboxes { bot: bot.clone() },
                    Resource::Mailboxes(bot.clone()),
                );
                request(
                    s,
                    BotAction::ReadProcesses { bot: bot.clone() },
                    Resource::Processes(bot.clone()),
                );
            }
            read_access_computers(s, &bot);
            s.bot_details.next_poll = Some(Instant::now() + ACCESS_REFRESH);
        }
        Tab::Channels => {
            if channels::supported(&found) {
                channels::read(s, &bot);
                s.bot_details.next_poll = Some(Instant::now() + ACCESS_REFRESH);
            }
        }
        Tab::Routines => read_routines(s, &bot),
        Tab::Library => library::read(s, &bot),
        Tab::Memory => {
            let path = super::market::sheet::bot_skills_path(&bot);
            s.bot_details.errors.remove(&path);
            s.dispatch(Action::ReadPanel(path));
        }
        Tab::Profile => {}
    }
}
pub(super) fn label(tab: Tab) -> &'static str {
    match tab {
        Tab::Profile => "资料",
        Tab::Access => "权限和连接",
        Tab::Channels => "消息通道",
        Tab::Memory => "人格和记忆",
        Tab::Library => "资料空间",
        Tab::Routines => "定时任务",
    }
}
fn tab_slug(tab: Tab) -> &'static str {
    match tab {
        Tab::Profile => "bot-profile",
        Tab::Access => "bot-access",
        Tab::Channels => "bot-channels",
        Tab::Memory => "bot-memory",
        Tab::Library => "bot-library",
        Tab::Routines => "bot-routines",
    }
}
fn muted(value: impl rune::el::IntoTextStr, k: &Kit) -> El {
    copy(value, k).color(k.c.text_muted)
}
/// `.ui-card`: the raised block a section sits on, 10pt in.
fn card(k: &Kit) -> El {
    crate::theme::card(k).min_w(0.0).gap(8.0).padding(10.0)
}
/// A `.settings-row` in a divided card: 32pt, its raw (already-formatted) title on the left.
/// An empty title leaves the row to the caller's own title.
fn line_raw(title: &str, k: &Kit) -> El {
    let line = row()
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .py(2.0)
        .gaps(4.0, 8.0)
        .center_y();
    if title.is_empty() {
        return line;
    }
    let face = font(k, 13.0, 500.0).lh(crate::theme::line(k, 18.2));
    // Without room for the name and the field, the field goes under the name.
    let least = rune::text::measure(title, &[], face, None).0.ceil() + 1.0;
    line.justify_end().flex_wrap().child(
        text(title.to_owned())
            .font(face)
            .color(k.c.text_base)
            .wrap_anywhere()
            .min_w(0.0)
            .grow(1.0)
            .flex_basis(least.min(super::field::label_width(k))),
    )
}
/// A `.settings-row` in a divided card: 32pt, its translated title on the left.
/// An empty title leaves the row to the caller's own title.
fn line(title: &str, k: &Kit) -> El {
    if title.is_empty() {
        return line_raw("", k);
    }
    line_raw(&tr(title), k)
}
/// A card of rows with hairlines between them.
fn rows(k: &Kit, items: Vec<El>) -> El {
    super::panels::list(k, items).min_w(0.0)
}
fn button(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(caption.into())
        .control_size(ControlSize::Small)
        .disabled(disabled)
        .on_press(press)
        .build(k)
        .key(key)
}
/// A failed read as a notice of its own; inside a card use `field::field_error`.
fn error(s: &State, path: &str, k: &Kit) -> Option<El> {
    s.bot_details
        .errors
        .get(path)
        .map(|error| super::notice::danger(k, error))
}

/// The categories shown in the Bot settings navigator.
fn settings_pages() -> [(Tab, &'static str, &'static rune::Icon); 6] {
    use super::{
        icons::{BOOKMARK, SEND},
        panels::icons as glyphs,
    };
    [
        (Tab::Profile, "bot-tab-profile", &glyphs::BOT),
        (Tab::Access, "bot-tab-access", &glyphs::SHIELD_CHECK),
        (Tab::Channels, "bot-tab-channels", &SEND),
        (Tab::Memory, "bot-tab-memory", &BOOKMARK),
        (Tab::Library, "bot-tab-library", &glyphs::FOLDER),
        (Tab::Routines, "bot-tab-routines", &glyphs::CALENDAR_CLOCK),
    ]
}

pub(super) fn navigation(k: &Kit, bot: &Value, open: Option<Tab>, mobile: bool) -> El {
    let special = !bot["special"].is_null();
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let row_h = if mobile { 40.0 } else { 32.0 };
    let mut list = col().w_full().gap(1.0).role("list");
    for (tab, key, glyph) in settings_pages() {
        if special && tab != Tab::Profile {
            continue;
        }
        if tab == Tab::Channels && !channels::supported(bot) {
            continue;
        }
        let title = tr(label(tab));
        let target = id.clone();
        let entry = super::nav_row(k, key, &title, glyph, open == Some(tab) && !mobile, row_h)
            .role("button");
        list = list.child(super::nav_choice(entry, move |s, tx| {
            enter(s, &target, tab);
            tx.scroll_to_instant("bot-details-body", 0.0, 0.0);
            if mobile {
                tx.instant();
            }
        }));
    }
    list
}

fn page_error(s: &State) -> Option<&str> {
    s.error.as_deref().filter(|error| {
        !s.bot_details
            .errors
            .values()
            .any(|shown| shown.as_str() == *error)
    })
}

/// What a page holds, under whatever went wrong with the Bot itself.
fn body(s: &State, k: &Kit, bot: &Value, tab: Tab) -> El {
    let id = bot["id"].as_str().unwrap_or("");
    let mut content = col()
        .key("bot-details-body")
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .gap(16.0);
    // Beside the chat, the bar above its box says so already.
    if !s.ready && s.panel.is_some() {
        content = content.child(
            card(k)
                .key("bot-details-offline")
                .child(muted(tr("后台尚未连接。"), k)),
        );
    }
    if let Some(error) = page_error(s) {
        content = content.child(super::notice::danger(k, error).key("bot-details-error"));
    }
    if let Some(error) = error(s, &format!("/bots/{id}"), k) {
        content = content.child(error.key("bot-details-load-error"));
    }
    content.child(match tab {
        Tab::Profile => profile(s, k, bot),
        Tab::Access => super::notice::repair::with_bar(
            s,
            k,
            super::notice::repair::Page::Access,
            access::view(s, k, bot),
        ),
        Tab::Channels => {
            if channels::supported(bot) {
                channels::section(s, k, bot)
            } else {
                card(k).child(muted(tr("不开放"), k))
            }
        }
        Tab::Memory => notes::view(s, k, bot),
        Tab::Routines => routines::view(s, k, bot),
        Tab::Library => library::view(s, k, bot),
    })
}

fn is_mobile(s: &State, width: f32) -> bool {
    if super::island_dock::narrow(s) {
        return true;
    }
    if s.popouts.width.get().is_some() {
        return false;
    }
    if width > 0.0 {
        return width <= 760.0;
    }
    let window_w = super::island_dock::window_width(s);
    if window_w > 0.0 {
        window_w <= 760.0
    } else {
        s.bot_details.narrow_open
    }
}

fn effective_tab(s: &State, bot: &Value, mobile: bool) -> Option<Tab> {
    if !bot["special"].is_null() {
        return Some(Tab::Profile);
    }
    match s.bot_details.tab {
        Some(Tab::Channels) if !channels::supported(bot) => Some(Tab::Access),
        Some(tab) => Some(tab),
        None if mobile => None,
        None => Some(Tab::Profile),
    }
}

pub(super) fn showing_profile(s: &State, bot: &Value) -> bool {
    effective_tab(s, bot, is_mobile(s, 0.0)) == Some(Tab::Profile)
}

/// The settings page, or what it asks or edits in its place.
fn confirming(s: &State, k: &Kit, bot: &Value, page: El) -> El {
    let question = confirm(s, k, bot, 400.0)
        .map(|(dialog, _)| {
            super::panels::question(s, k, "bot-question", dialog, (400.0, false), |s| {
                // ConfirmDialog is locked while its action is in flight.
                if !locked(s) {
                    s.bot_details.confirm = None
                }
            })
        })
        .or_else(|| avatar_dialog(s, k).map(|dialog| dialog.in_place(s, k)));
    super::panels::asking(page, question)
}

/// Help still supports shared-memory receipts and provider recovery without a Bot profile.
pub(super) fn can_manage_chat(bot: &Value) -> bool {
    !crate::model::chat_only(bot) && !bot["members"].is_array()
}

pub(super) fn has_side_settings(bot: &Value) -> bool {
    bot["special"] != "cat" && can_manage_chat(bot)
}

/// Whether the open Bot settings dialog already renders `s.error`, suppressing the duplicate chat toast.
pub(super) fn shows_page_error(s: &State, narrow: bool) -> bool {
    s.panel.as_deref() == Some("bot-settings")
        && s.bot_details
            .bot
            .as_deref()
            .and_then(|id| s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)))
            .is_some_and(|bot| {
                !crate::model::chat_only(bot) && effective_tab(s, bot, narrow).is_some()
            })
        && page_error(s).is_some()
}

fn nav_identity(s: &State, k: &Kit, bot: &Value) -> El {
    use crate::theme::radius;
    let disabled = locked(s);
    let changeable = !disabled && bot["special"].is_null();
    let name = bot["name"].as_str().unwrap_or("Bot").to_owned();
    let mut face = el()
        .key("bot-nav-avatar")
        .size(32.0, 32.0)
        .child(crate::art::avatar(s, bot, 32.0, k.dark));
    if changeable {
        let target = bot.clone();
        face = crate::theme::focus_ring(
            k,
            face.role("button")
                .label(tr("更改 Bot 头像"))
                .help(tr("更改 Bot 头像"))
                .focusable(true)
                .on_press(move |s: &mut State| edit_avatar(s, &target)),
            radius::PILL,
        );
    }
    let mut meta = col().min_w(0.0).grow(1.0).gap(3.0).child(
        text(name)
            .font(font(k, 14.0, 600.0))
            .color(k.c.text_base)
            .min_w(0.0)
            .wrap_anywhere()
            .max_lines(2),
    );
    if bot["main"] == true {
        meta = meta.child(muted(tr("主 Bot"), k).self_start());
    }
    row()
        .w_full()
        .px(8.0)
        .pt(2.0)
        .pb(8.0)
        .gap(10.0)
        .center_y()
        .child(face)
        .child(meta)
}

pub fn panel(s: &State, k: &Kit) -> El {
    let w = super::island_dock::window_width(s);
    let width = if w > 0.0 {
        w
    } else if s.bot_details.narrow_open {
        390.0
    } else {
        820.0
    };
    panel_with_width(s, k, width)
}

/// Two-column Bot settings card on desktop, single-column sheet on narrow viewports.
pub(super) fn panel_with_width(s: &State, k: &Kit, width: f32) -> El {
    let Some(id) = s.bot_details.bot.as_deref() else {
        return card(k).child(copy(tr("请选择 Bot"), k));
    };
    let Some(bot) = s.work_bots().find(|bot| bot["id"].as_str() == Some(id)) else {
        return card(k).child(copy(tr("这个 Bot 已不在列表中。"), k));
    };
    if crate::model::chat_only(bot) {
        return card(k).child(copy(tr("仅管理员可修改"), k));
    }
    let mobile = is_mobile(s, width);
    let tab = effective_tab(s, bot, mobile);
    let close_btn = super::icon_button(
        "bot-details-close",
        tr("关闭 Bot 设置"),
        &super::icons::X,
        28.0,
        k,
        super::panels::close,
    );
    if mobile {
        let root = col()
            .key("bot-details")
            .w_full()
            .h_full()
            .min_w(0.0)
            .min_h(0.0);
        let mut header = row()
            .key("bot-details-header")
            .w_full()
            .min_h(52.0)
            .pl(if tab.is_some() && bot["special"].is_null() {
                8.0
            } else {
                20.0
            })
            .pr(8.0)
            .pt(10.0)
            .gap(8.0)
            .center_y();
        if tab.is_some() && bot["special"].is_null() {
            header = header.child(
                super::icon_button(
                    "bot-details-back",
                    tr("返回"),
                    &super::icons::ARROW_LEFT,
                    28.0,
                    k,
                    |_| {},
                )
                .on_press(go_back),
            );
        }
        header = header
            .child(
                text(match tab {
                    Some(tab) => tr(label(tab)),
                    None => bot["name"].as_str().unwrap_or("Bot").to_owned(),
                })
                .key("bot-details-page-title")
                .font(crate::theme::title_font(s, k).lh(crate::theme::line(k, 23.8)))
                .color(k.c.text_base)
                .min_w(0.0)
                .grow(1.0)
                .max_lines(1)
                .truncate(),
            )
            .children(tab.and_then(|tab| header_tools(s, k, bot, tab)))
            .child(close_btn);
        let Some(tab) = tab else {
            return root.child(header).child(
                navigation(k, bot, None, true)
                    .px(12.0)
                    .pt(9.0)
                    .instant_changes()
                    .transition(super::motion::page_enter(-14.0, 0.0))
                    .enter_in_instant(),
            );
        };
        let content = body(s, k, bot, tab)
            .gap(18.0)
            .padding(16.0)
            .grow(1.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .instant_changes();
        let page = col()
            .key("bot-details-page")
            .transition(super::motion::page_enter(14.0, 0.0))
            .enter_in_instant()
            .grow(1.0)
            .min_h(0.0)
            .min_w(0.0)
            .child(header)
            .child(confirming(
                s,
                k,
                bot,
                super::parts::bare_dialog_scroll(k, content),
            ));
        return root.child(page);
    }

    let tab = tab.unwrap_or(Tab::Profile);
    let nav = col()
        .key("bot-details-nav")
        .role("navigation")
        .label(tr("Bot 设置"))
        .w(super::nav_width(
            k,
            196.0,
            settings_pages().into_iter().map(|(tab, _, _)| label(tab)),
        ))
        .h_full()
        .gap(2.0)
        .padding(8.0)
        .pt(10.0)
        .fill(crate::theme::tint(k))
        .child(nav_identity(s, k, bot))
        .child(navigation(k, bot, Some(tab), false));
    let header = row()
        .key("bot-details-header")
        .w_full()
        .h(44.0)
        .pl(20.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text(tr(label(tab)))
                .key("bot-details-page-title")
                .font(crate::theme::title_font(s, k))
                .color(k.c.text_base)
                .min_w(0.0)
                .grow(1.0)
                .max_lines(1)
                .truncate(),
        )
        .children(header_tools(s, k, bot, tab))
        .child(close_btn);
    let content = body(s, k, bot, tab)
        .gap(16.0)
        .px(20.0)
        .pt(4.0)
        .pb(20.0)
        .grow(1.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .instant_changes();
    let page = col()
        .key("bot-details-page")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(header)
        .child(confirming(
            s,
            k,
            bot,
            super::parts::dialog_scroll(k, content),
        ));
    let page = super::motion::settings_page(
        s,
        tab_slug(tab),
        col().grow(1.0).min_h(0.0).min_w(0.0).child(page),
        0.0,
    );
    row()
        .key("bot-details")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(nav)
        .child(el().w(0.5).h_full().fill(crate::theme::separator(k)))
        .child(page)
}

/// The keys that act on the whole page, on the title's line.
fn header_tools(s: &State, k: &Kit, bot: &Value, tab: Tab) -> Option<El> {
    (tab == Tab::Routines).then(|| routines::tools(s, k, bot))
}

fn can_make_main(bot: &Value) -> bool {
    bot["main"] != true
        && bot["special"].is_null()
        && bot.get("members").is_none()
        && !bot["team"].is_object()
}

fn profile_actions(k: &Kit, bot: &Value, id: &str, disabled: bool, items: &mut Vec<El>) {
    if can_make_main(bot) {
        let target = id.to_owned();
        items.push(line("主 Bot", k).child(super::compact_off(
            "bot-details-main",
            tr("设为主 Bot"),
            k,
            disabled,
            move |s| {
                queue(
                    s,
                    BotAction::MakeMain {
                        bot: target.clone(),
                    },
                )
            },
        )));
    }
    if bot["hidden"] == true {
        items.push(restore_hidden_row(k, id, disabled));
    }
}

fn restore_hidden_row(k: &Kit, id: &str, disabled: bool) -> El {
    let target = id.to_owned();
    line("已从侧边栏隐藏", k).child(super::compact_off(
        "bot-details-restore",
        tr("放回侧边栏"),
        k,
        disabled,
        move |s| {
            queue(
                s,
                BotAction::SetHidden {
                    bot: target.clone(),
                    hidden: false,
                },
            )
        },
    ))
}

fn submit_rename(s: &mut State, bot: &str) {
    if locked(s) {
        return;
    }
    if bot_name_error(&s.bot_details.name.text).is_some() {
        super::field::ask_for(s, "bot-name-input", |s| &mut s.bot_details.name);
        return;
    }
    let name: String = s.bot_details.name.text.trim().into();
    s.bot_details.rename_pending = Some((bot.to_owned(), name.clone()));
    queue(
        s,
        BotAction::Rename {
            bot: bot.to_owned(),
            name,
        },
    );
}

fn rename_controls(
    s: &State,
    k: &Kit,
    id: &str,
    disabled: bool,
    enter_saves: bool,
) -> (El, El, El, Option<&'static str>) {
    let raw_err = bot_name_error(&s.bot_details.name.text);
    let show_err = !s.bot_details.name.focused
        || super::field::marked(s, "bot-name-input", &s.bot_details.name);
    let err = show_err.then_some(raw_err).flatten();
    let key_target = id.to_owned();
    let save_target = id.to_owned();
    let mut field_state = super::field::state(s, "bot-name-input", &s.bot_details.name);
    field_state.invalid |= err.is_some();
    let input = crate::theme::well_state(
        k,
        TextInput::new(&s.bot_details.name)
            .label(tr("Bot 名称"))
            .width(None)
            .disabled(disabled)
            .on_edit(|s: &mut State| &mut s.bot_details.name)
            .on_key(move |s: &mut State, event, _| match event.key {
                rune::Key::Escape => {
                    s.edits.remove("missing-field");
                    s.bot_details.renaming = false;
                    s.bot_details.rename_pending = None;
                    true
                }
                rune::Key::Enter if enter_saves => {
                    submit_rename(s, &key_target);
                    true
                }
                _ => false,
            })
            .plain()
            .build(k),
        field_state,
    )
    .key("bot-name-input");
    let save = super::panels::small_primary(k, "bot-name-save", "保存", disabled, move |s| {
        submit_rename(s, &save_target)
    })
    .default_button();
    let cancel = super::panels::quiet_action(k, "bot-name-cancel", "取消", disabled, |s| {
        s.edits.remove("missing-field");
        s.bot_details.renaming = false;
        s.bot_details.rename_pending = None;
    });
    (input, save, cancel, err)
}

fn delete_blocker(bot: &Value) -> Option<String> {
    if bot["main"] == true || !bot["special"].is_null() {
        Some(tr("Main Bot 和专属 Bot 不能删除。"))
    } else if bot["can_change_provider"] == false {
        Some(tr("Bot 正在工作，请停止后再删除。"))
    } else {
        None
    }
}

fn profile(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let avatar = bot.clone();
    let mut section = col().w_full().gap(16.0);

    let mut items = vec![
        row()
            .w_full()
            .min_h(32.0)
            .px(10.0)
            .py(3.0)
            .gap(12.0)
            .center_y()
            .child(crate::art::avatar(s, bot, 24.0, k.dark))
            .child(
                text(tr("头像"))
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_base)
                    .grow(1.0),
            )
            .child(super::compact_off(
                "bot-avatar-edit",
                tr("更改"),
                k,
                disabled || !bot["special"].is_null(),
                move |s| edit_avatar(s, &avatar),
            )),
    ];
    let mut name = line("名称", k);
    let mut name_validation_error = None;
    if s.bot_details.renaming {
        let (input, save, cancel, err) = rename_controls(s, k, &id, disabled, true);
        name_validation_error = err;
        name = name.child(input.grow(2.0)).child(cancel).child(save);
    } else {
        let current_name = bot["name"].as_str().unwrap_or("Bot").to_owned();
        name = name
            .child(muted(current_name.clone(), k))
            .child(super::compact_off(
                "bot-name-edit",
                tr("重命名"),
                k,
                disabled,
                move |s| {
                    start_rename(s, &current_name);
                },
            ));
    }
    if let Some(err) = name_validation_error {
        items.push(
            col()
                .w_full()
                .child(name)
                .child(super::field::field_error(k, tr(err)).px(10.0).pb(6.0)),
        );
    } else {
        items.push(name);
    }
    items.push(background::profile(s, k, bot).min_h(32.0).px(10.0).py(3.0));
    profile_actions(k, bot, &id, disabled, &mut items);
    section = section.child(rows(k, items));
    if bot["main"] != true && bot["special"].is_null() {
        let reason = delete_blocker(bot);
        let delete_btn = crate::theme::Button::new(tr("删除这个 Bot"))
            .danger_ghost()
            .control_size(ControlSize::Small)
            .disabled(disabled || reason.is_some())
            .on_press(start_delete)
            .build(k)
            .key("bot-details-delete")
            .self_start();
        section = section.child(if let Some(reason) = reason {
            card(k).child(muted(reason, k)).child(delete_btn)
        } else {
            delete_btn
        });
    }
    section
}

/// The avatar dialog opened, or closed again.
pub(crate) fn edit_avatar(s: &mut State, bot: &Value) {
    super::bot_avatar::clear_custom_flags(s);
    s.bot_details.avatar_editing = !s.bot_details.avatar_editing;
    if s.bot_details.avatar_editing {
        s.error = None;
        s.bot_details.avatar = TextEdit::new(bot["avatar_emoji"].as_str().unwrap_or("🤖"));
        s.bot_details.avatar_look = super::bot_avatar::Look::from_bot(bot);
        s.bot_details.avatar_origin = bot.clone();
    }
}

/// Validation message for a Bot's name while renaming.
fn bot_name_error(text: &str) -> Option<&'static str> {
    if text.trim().is_empty() {
        Some("名称不能为空")
    } else if text.encode_utf16().count() > 30 || text.len() > 100 {
        Some("名称不能超过 30 个字符")
    } else {
        None
    }
}

/// The name being edited where it stands, the caret in it.
fn start_rename(s: &mut State, name: &str) {
    s.edits.remove("missing-field");
    s.bot_details.name = TextEdit::new(name);
    s.bot_details.name.focused = true;
    s.bot_details.renaming = true;
}

const AVATAR_HOVER: &str = "bot-side-avatar-hover";

/// Conversation overview header for a Bot with settings: face, inline rename, settings gear, and
/// the conversation selector right underneath, leaving the rest of Overview to live conversation items.
pub(super) fn side_home(s: &State, k: &Kit, bot: &Value) -> El {
    let identity = side_identity(s, k, bot).px(6.0).py(6.0);
    let rows = std::iter::once(identity)
        .chain(super::conversation::thread_picker(s, k, bot))
        .collect();
    super::panels::list(k, rows)
        .key("bot-side-home")
        .clip_rounded(crate::theme::radius::MD)
}

/// Keep the editable name and avatar together above the conversation picker in the right sidebar.
fn side_identity(s: &State, k: &Kit, bot: &Value) -> El {
    use crate::theme::radius;
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let name = bot["name"].as_str().unwrap_or("Bot").to_owned();
    let dialog_open = s.panel.as_deref() == Some("bot-settings");
    let side_renaming =
        !dialog_open && s.bot_details.renaming && s.bot_details.bot.as_deref() == Some(id.as_str());
    let changeable = !disabled && bot["special"].is_null();
    let avatar_key = if dialog_open {
        "bot-side-avatar-edit"
    } else {
        "bot-avatar-edit"
    };
    let name_key = if dialog_open {
        "bot-side-name-edit"
    } else {
        "bot-name-edit"
    };
    let mut face = el()
        .key(avatar_key)
        .size(40.0, 40.0)
        .child(crate::art::avatar(s, bot, 40.0, k.dark));
    if changeable {
        if !dialog_open && s.edits.contains_key(AVATAR_HOVER) {
            face = face.child(
                row()
                    .key("bot-avatar-pencil")
                    .w(24.0)
                    .h(24.0)
                    .center()
                    .radius(radius::PILL)
                    .fill(k.c.bg_accent)
                    .child(rune::icon(&super::panels::icons::PENCIL, 13.0).color(k.c.submit_fg))
                    .absolute(18.0, 18.0)
                    .a11y_hidden(),
            );
        }
        let target = bot.clone();
        let target_id = id.clone();
        face = face
            .role("button")
            .label(tr("更改 Bot 头像"))
            .focusable(true)
            .on_press(move |s: &mut State| {
                if s.bot_details.bot.as_deref() == Some(target_id.as_str()) || load(s, &target_id) {
                    edit_avatar(s, &target);
                }
            })
            .on_hover_change(|s: &mut State, inside, tx| {
                if inside {
                    s.edits.insert(AVATAR_HOVER.into(), TextEdit::default());
                } else {
                    s.edits.remove(AVATAR_HOVER);
                }
                // The pencil shows at once, not scaling in as a new pill would.
                tx.instant();
                tx.wake_after(Duration::ZERO);
            });
        face = crate::theme::focus_ring(k, face, radius::PILL);
    }
    let card = if side_renaming {
        let (input, save, cancel, name_error) = rename_controls(s, k, &id, disabled, true);
        col()
            .focus_return(name_key)
            .gap(3.0)
            .child(input.w_full())
            .children(name_error.map(|err| super::field::field_error(k, tr(err))))
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .justify_end()
                    .child(cancel)
                    .child(save),
            )
            // The panel scrolls, and would cut the field's focus ring at its sides.
            .px(crate::theme::RING)
    } else {
        let main = bot["main"] == true;
        let mut title = row()
            .key(name_key)
            .help(name.clone())
            .min_w(0.)
            .px(8.0)
            .py(2.0)
            .radius(crate::theme::radius::XS)
            .child(
                text(name.clone())
                    .font(font(k, 15.0, 600.0))
                    .color(k.c.text_base)
                    .min_w(0.)
                    .shrink()
                    .wrap_anywhere()
                    .max_lines(if main { 1 } else { 2 })
                    .truncate(),
            );
        if !disabled {
            let target_id = id.clone();
            title = title
                .role("button")
                .label(tr("重命名"))
                .focusable(true)
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| {
                    if s.bot_details.bot.as_deref() == Some(target_id.as_str())
                        || load(s, &target_id)
                    {
                        start_rename(s, &name);
                    }
                });
            title = crate::theme::focus_ring(k, title, crate::theme::radius::XS);
        }
        if main {
            row()
                .center_y()
                .gap(4.0)
                .child(title.shrink())
                .child(muted(tr("主 Bot"), k).key("bot-side-main-tag"))
        } else {
            title
        }
    };
    let gear = (!side_renaming).then(|| {
        let gear_bot = id;
        super::icon_key::icon_key_corner(
            "bot-side-settings",
            tr("Bot 设置"),
            &super::icons::GEAR,
            28.0,
            crate::theme::radius::XS,
            k,
            super::icon_key::Look::default(),
            move |s| {
                let width = super::island_dock::window_width(s);
                let width = if width > 0.0 { width } else { 1180.0 };
                open(s, &gear_bot, width);
            },
        )
        .help(tr("Bot 设置"))
    });
    row()
        .w_full()
        .center_y()
        .gap(4.)
        .child(face)
        .child(card.w(0.).min_w(0.).grow(1.))
        .children(gear)
}

pub(super) fn side_dialog(s: &State) -> Option<(&'static str, [f32; 2])> {
    use super::bot_avatar::{FULL_HEIGHT, SHEET_W, dialog_height};
    side_target(s)?;
    if s.bot_details.confirm.is_some() {
        Some(("bot-confirm", [400., 280.]))
    } else if s.bot_details.avatar_editing {
        let height = dialog_height(&s.bot_details.avatar_look, SHEET_W, FULL_HEIGHT);
        Some(("bot-avatar", [SHEET_W, height]))
    } else {
        None
    }
}

pub(super) fn dismiss_dialog(s: &mut State) {
    if s.bot_details.avatar_editing && s.bot_details.avatar_look.asking() {
        s.bot_details.avatar_look.dismiss_asking();
        return;
    }
    if !locked(s) && s.bot_details.confirm.take().is_none() {
        s.bot_details.avatar_editing = false;
        super::bot_avatar::clear_custom_flags(s);
    }
}

/// What stands over the settings: an open select's menu, or the avatar dialog.
pub(super) fn overlays(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    if s.panel.is_none()
        && let Some(bot) = side_target(s)
        && let Some((dialog, height)) = confirm(s, k, bot, 400.0_f32.min(view[0] - 40.0))
    {
        let dialog = if super::popout::in_prompt(s) {
            super::popout::grow_to(s, dialog, view, height)
        } else {
            dialog
        };
        // ConfirmDialog is locked while its action is in flight.
        return vec![super::panels::stacked(s, k, dialog, height, view, |s| {
            if !locked(s) {
                s.bot_details.confirm = None
            }
        })];
    }
    if let Some(menu) = routines::menu(s, k) {
        return menu;
    }
    if s.panel.as_deref() == Some("bot-settings")
        && s.bot_details.confirm.is_none()
        && !s.bot_details.avatar_editing
        && let Some(bot) = s
            .bot_details
            .bot
            .as_deref()
            .and_then(|id| s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)))
        && bot["special"].is_null()
        && let Some(tab @ (Tab::Access | Tab::Memory)) =
            effective_tab(s, bot, is_mobile(s, view[0]))
    {
        return if tab == Tab::Access {
            access::layers(s, k, bot)
        } else {
            notes::layers(s, k, bot)
        };
    }
    if s.panel.is_some() {
        return Vec::new();
    }
    avatar_dialog(s, k).map_or_else(Vec::new, |dialog| dialog.build(s, k, view))
}

/// EditBotAvatarDialog, in the settings page or over the chat's side panel.
fn avatar_dialog<'a>(s: &'a State, k: &Kit) -> Option<super::bot_avatar::Dialog<'a>> {
    let bot = s
        .bot_details
        .bot
        .as_deref()
        .and_then(|id| s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)))?;
    if !s.bot_details.avatar_editing || !showing(s) {
        return None;
    }
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let emoji = s.bot_details.avatar.text.trim();
    let close: fn(&mut State) = |s| {
        super::bot_avatar::clear_custom_flags(s);
        s.bot_details.avatar_editing = false;
    };
    let save = super::panels::primary(
        k,
        "bot-avatar-save",
        "保存",
        disabled || !s.bot_details.avatar_look.valid() || emoji.is_empty(),
        move |s| {
            if locked(s) || s.bot_details.bot.as_deref() != Some(id.as_str()) {
                return;
            }
            let body = Value::Object(avatar_changes(s));
            if body.as_object().is_some_and(|changes| changes.is_empty()) {
                super::bot_avatar::clear_custom_flags(s);
                s.bot_details.avatar_editing = false;
            } else {
                super::bot_avatar::clear_custom_flags(s);
                s.dispatch(Action::SaveBot {
                    id: id.clone(),
                    body,
                });
            }
        },
    );
    Some(super::bot_avatar::Dialog {
        look: &s.bot_details.avatar_look,
        choices: super::bot_avatar::Choices::Full(emoji),
        disabled,
        edit: |s| &mut s.bot_details.avatar_look,
        use_robot: |s| s.bot_details.avatar.replace_text("🤖"),
        close,
        buttons: [
            super::panels::ghost_action(k, "bot-avatar-cancel", "取消", disabled, close),
            save,
        ],
        error: s.error.as_deref(),
    })
}

fn avatar_changes(s: &State) -> serde_json::Map<String, Value> {
    let original = &s.bot_details.avatar_origin;
    let mut changes = s.bot_details.avatar_look.changes(original);
    let emoji = s.bot_details.avatar.text.trim();
    if emoji != original["avatar_emoji"].as_str().unwrap_or("🤖") {
        changes.insert("avatar_emoji".into(), emoji.into());
    }
    changes
}

/// What a page asked to be sure of, and how tall that is at `width`.
fn confirm(s: &State, k: &Kit, bot: &Value, width: f32) -> Option<(El, f32)> {
    let confirmation = s.bot_details.confirm.clone()?;
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let (title, mut body, caption, danger) = match &confirmation {
        Confirmation::DeleteBot { files } => (
            genmubot_client_core::i18n::t(
                "删除「{0}」？",
                &[bot["name"].as_str().unwrap_or("Bot")],
            ),
            super::bot_menu::delete_details(*files),
            tr("删除"),
            true,
        ),
        Confirmation::FullAccess => (
            tr("给这个 Bot 完全权限？"),
            tr(
                "它将不受沙盒限制，能读改主服务器上的任何文件，包括 SSH 密钥和其他项目。只给你信任的 Bot。",
            ),
            tr("给完全权限"),
            true,
        ),
        Confirmation::DisconnectChannel(channel) => {
            let label = channel.label();
            (
                genmubot_client_core::i18n::t("断开 {0}？", &[&label]),
                genmubot_client_core::i18n::t(
                    "在 {0} 里发给它的消息不再转到这里，之后可以重新连接。",
                    &[&label],
                ),
                tr("断开"),
                true,
            )
        }
        Confirmation::DeleteRoutine(_, name) => (
            super::panels::routines::delete_title(name),
            tr("删除后将不再按计划自动运行，已有的对话记录会保留，无法恢复。"),
            tr("删除"),
            true,
        ),
        Confirmation::MoveComputer(_, name, copy) => (
            genmubot_client_core::i18n::t("换到「{0}」上运行？", &[name]),
            if *copy {
                tr(
                    "文件夹完整复制后才切换。失败时保留当前执行节点，可以重试。人格和记忆跟着走，换过去后开新会话。",
                )
            } else {
                tr(
                    "那台电脑用它自己那份 Bot 文件夹，这里的代码和文件不会自动过去。人格和记忆跟着走，换过去后开新会话。",
                )
            },
            tr("换过去"),
            false,
        ),
    };
    if matches!(confirmation, Confirmation::MoveComputer(..))
        && !bot["team"].is_object()
        && s.moves_bots()
        && s.catalogue(Some(&id))["company"] != true
    {
        body.push('\n');
        body.push_str(&tr(
            "当前模型不可用时，可能恢复此 Bot 在目标设备上用过的模型，包括付费 API。",
        ));
    }
    let blocker = match confirmation {
        Confirmation::DeleteBot { .. } => delete_blocker(bot),
        _ => None,
    };
    let blocked = blocker.is_some();
    let error = blocker.or_else(|| {
        confirm_error_path(&id, &confirmation)
            .and_then(|path| s.bot_details.errors.get(&path).cloned())
    });
    let busy = locked(s);
    let accept = move |s: &mut State| {
        let action = match &confirmation {
            Confirmation::DeleteBot { files } => BotAction::DeleteBot {
                bot: id.clone(),
                intent: Intent::DeleteBot {
                    bot: id.clone(),
                    files: *files,
                },
            },
            Confirmation::FullAccess => BotAction::SetAccess {
                bot: id.clone(),
                access: Access::Full,
                intent: Intent::FullAccess { bot: id.clone() },
            },
            Confirmation::DisconnectChannel(channel) => {
                if s.bot_details.bot.as_deref() != Some(id.as_str()) {
                    return;
                }
                BotAction::Channel {
                    bot: id.clone(),
                    channel: *channel,
                    operation: ChannelAction::Disconnect {
                        intent: Intent::DisconnectChannel {
                            bot: id.clone(),
                            channel: *channel,
                        },
                    },
                }
            }
            Confirmation::MoveComputer(computer, _, copy) => BotAction::SetComputer {
                bot: id.clone(),
                computer: computer.clone(),
                copy: *copy,
            },
            Confirmation::DeleteRoutine(routine, _) => {
                if locked(s) || s.computer_move_pending(&id) {
                    return;
                }
                s.bot_details.confirm = None;
                s.error = None;
                s.dispatch(Action::Routine {
                    bot_id: id.clone(),
                    change: crate::model::RoutineChange::Delete(routine.clone()),
                });
                return;
            }
        };
        queue(s, action);
    };
    let mut height = super::confirm_dialog::height(s, k, &title, &body, width)
        + super::confirm_dialog::wrapped_footer_height(k, &caption, width);
    let mut body = super::confirm_dialog::consequence(k, body);
    if let Some(error) = error {
        height += super::confirm_dialog::error_height(k, &error, width);
        body = col()
            .w_full()
            .gap(10.0)
            .child(body)
            .child(super::notice::danger(k, error));
    }
    if let Some(Confirmation::DeleteBot { files }) = &s.bot_details.confirm {
        height += super::bot_menu::DELETE_FILES_ROW;
        body = col()
            .w_full()
            .gap(10.0)
            .child(body)
            .child(super::bot_menu::delete_files_option(
                k,
                *files,
                busy || blocked,
                |s| {
                    if let Some(Confirmation::DeleteBot { files }) = &mut s.bot_details.confirm {
                        *files = !*files;
                    }
                },
            ));
    }
    if let Some(Confirmation::MoveComputer(.., copy)) = &s.bot_details.confirm {
        // The checkbox's line under the consequence, and the gap above it.
        height += 30.0;
        body = col().w_full().gap(10.0).child(body).child(
            crate::view::checkbox::Checkbox::new(*copy)
                .label(tr("复制 Bot 文件夹"))
                .on_toggle(|s: &mut State| {
                    if let Some(Confirmation::MoveComputer(.., copy)) = &mut s.bot_details.confirm {
                        *copy = !*copy;
                    }
                })
                .disabled(busy)
                .build(k)
                .key("bot-move-copy"),
        );
    }
    Some((
        super::confirm_dialog::Confirm::body(
            (&title, body, &caption),
            ("bot-confirm-cancel", "bot-confirm-accept"),
            (danger, busy, blocked),
        )
        .alert(s, k, |s| s.bot_details.confirm = None, accept)
        .key("bot-confirmation"),
        height,
    ))
}

fn resource_for(action: &BotAction) -> Option<Resource> {
    let id = action.target_bot().unwrap_or("").to_owned();
    Some(match action {
        BotAction::Channel { channel, .. } => Resource::Channel {
            bot: id,
            channel: *channel,
        },
        BotAction::ReadLibraryFiles { .. } => Resource::LibraryFiles(id),
        BotAction::ReadResourceOptions { source, .. }
        | BotAction::SetResourceLimit { source, .. } => Resource::ResourceOptions(id, source),
        BotAction::ReadLibraryFolder { path, .. } => Resource::LibraryFolder {
            bot: id,
            path: path.clone(),
        },
        BotAction::ReadGroups | BotAction::CreateGroup { .. } | BotAction::DeleteGroup { .. } => {
            Resource::Groups
        }
        BotAction::ReadMailboxes { .. } | BotAction::SetMailbox { .. } => Resource::Mailboxes(id),
        BotAction::ReadComputers { .. }
        | BotAction::SetComputerControl { .. }
        | BotAction::RequestComputerPermissions { .. } => Resource::Computers,
        BotAction::ReadProcesses { .. } | BotAction::StopProcess { .. } => Resource::Processes(id),
        BotAction::RevokeComputerGrant { .. } => Resource::ComputerGrants(id),
        _ => Resource::Bot(id),
    })
}
pub fn apply_result(s: &mut State, result: &BotResult) {
    let path = result.resource.path();
    s.bot_details.reading.remove(&path);
    s.bot_details.errors.remove(&path);
    if let Some(Err(error)) = &result.readback {
        s.bot_details.errors.insert(
            path.clone(),
            format!("{} {error}", tr("操作已完成，但重新读取失败。")),
        );
    }
    if let Resource::ResourceOptions(id, "links") = &result.resource
        && let Some(Ok(data)) = &result.readback
    {
        let name = format!("bot-link-edit-{id}-name");
        let address = format!("bot-link-edit-{id}-address");
        if let (Some(n), Some(url)) = (s.edits.get(&name), s.edits.get(&address))
            && let Some(normalized) = access::normalize_link(s, id, &url.text)
            && data
                .list("targets")
                .iter()
                .any(|link| link["name"] == n.text.trim() && link["address"] == normalized)
        {
            s.edits.remove(&name);
            s.edits.remove(&address);
            s.bot_details.resources_open.remove("link-formats");
        }
    }
    if let Resource::Bot(id) = &result.resource {
        if result.value["id"].as_str() == Some(id)
            && let Some(current) = s.bots.iter_mut().find(|bot| bot["id"].as_str() == Some(id))
        {
            let mut updated = result.value.clone();
            let moved = current["computer"].as_str() != updated["computer"].as_str();
            // Settings responses come from the shared workbench. Only the team entry's
            // list knows which replies and approvals belong to the signed-in reader.
            if current["team"].is_object()
                && let Some(fields) = updated.as_object_mut()
            {
                for key in [
                    "team",
                    "unread",
                    "unread_cursor",
                    "unread_tab",
                    "unread_preview",
                    "unread_failed",
                    "unread_routine_alert",
                    "pending_actions",
                    "last_failed",
                    "last_preview",
                    "working",
                ] {
                    if let Some(value) = current.get(key) {
                        fields.insert(key.into(), value.clone());
                    } else {
                        fields.remove(key);
                    }
                }
            }
            // The scoped conversation preview is refreshed by the Bot list.
            if let Some(preview) = current.get("last_message_preview") {
                updated["last_message_preview"] = preview.clone();
            }
            *current = updated;
            if moved {
                super::panels::chat_model_node_changed(s, id);
            }
        }
        if matches!(result.effect, Effect::Updated)
            && s.bot_details.bot.as_deref() == Some(id)
            && s.bot_details
                .rename_pending
                .as_ref()
                .is_some_and(|(bot, submitted)| {
                    bot == id && submitted == result.value["name"].as_str().unwrap_or("")
                })
        {
            s.bot_details.rename_pending = None;
            s.bot_details.renaming = false;
        }
    }
    match &result.effect {
        Effect::DeletedBot(id) if s.bot_details.bot.as_deref() == Some(id) => {
            s.bot_details.confirm = None;
            if s.panel.as_deref() == Some("bot-settings") {
                s.panel = None;
            }
        }
        Effect::Updated if matches!(&result.resource, Resource::Bot(bot) if s.bot_details.bot.as_deref() != Some(bot)) =>
            {}
        Effect::Updated | Effect::ComputerChanged(_) => {
            s.bot_details.confirm = None;
        }
        Effect::ComputerGrantRevoked(bot) => {
            if let Some(current) = s
                .bots
                .iter_mut()
                .find(|item| item["id"].as_str() == Some(bot))
                && result.value["grants"].is_array()
            {
                current["computer_grants"] = result.value["grants"].clone();
            }
        }
        _ => {}
    }
    channels::result(s, result);
    super::bot_menu::apply_result(s, result);
}
pub fn apply_error(s: &mut State, action: &BotAction, error: &BotError) {
    if matches!(action, BotAction::Rename { .. }) {
        s.bot_details.rename_pending = None;
    }
    if let Some(resource) = resource_for(action) {
        let path = resource.path();
        s.bot_details.reading.remove(&path);
        s.bot_details
            .errors
            .insert(path.clone(), error.message.clone());
        if let Some(Ok(value)) = &error.readback {
            s.panel_cache.insert(path, value.clone());
        }
    }
    channels::failed(s, action, error);
    super::bot_menu::apply_error(s, action, error);
}

fn read_access_computers(s: &mut State, bot: &str) {
    let Some(current) = s.bots.iter().find(|item| item["id"] == bot) else {
        return;
    };
    let can_move = access::moves(s, current);
    if can_move && current["team"].is_object() {
        s.dispatch(Action::ReadPanel(crate::model::computers_for(current)));
    } else if can_move
        || (crate::capabilities::node_computer_use(s) && current["computer_use"] == true)
    {
        request(
            s,
            BotAction::ReadComputers { bot: bot.into() },
            Resource::Computers,
        );
    }
}

pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let changed = channels::poll_photo(s, tx, crate::desktop::focused());
    if s.fixture || !showing(s) || !s.ready {
        return changed;
    }
    let cadence = match s.bot_details.tab {
        Some(Tab::Access | Tab::Channels) => ACCESS_REFRESH,
        Some(Tab::Routines) => Duration::from_secs(5),
        _ => return changed,
    };
    let now = Instant::now();
    let due = s.bot_details.next_poll.unwrap_or(now);
    if now < due {
        tx.wake_after(due - now);
        return changed;
    }
    s.bot_details.next_poll = Some(now + cadence);
    tx.wake_after(cadence);
    let Some(bot) = s.bot_details.bot.clone() else {
        return changed;
    };
    match s.bot_details.tab {
        Some(Tab::Routines) => {
            read_routines(s, &bot);
            routines::poll_runs(s, &bot);
        }
        Some(Tab::Access) => {
            read_access_computers(s, &bot);
            let is_room = s
                .bots
                .iter()
                .find(|item| item["id"] == bot)
                .is_some_and(|current| current.get("members").is_some());
            if !is_room {
                request(
                    s,
                    BotAction::ReadProcesses { bot: bot.clone() },
                    Resource::Processes(bot),
                );
            }
        }
        Some(Tab::Channels) => {
            let supported = s
                .bots
                .iter()
                .find(|item| item["id"] == bot)
                .is_some_and(channels::supported);
            if supported {
                channels::read(s, &bot);
            }
        }
        _ => {}
    }
    changed
}

/// Keep unsaved words, release local pending flags when the backend generation ends.
pub fn session_reset(s: &mut State) {
    s.bot_details.avatar_editing = false;
    super::bot_avatar::clear_custom_flags(s);
    s.bot_details.rename_pending = None;
    s.bot_details.repos_open = false;
    s.bot_details.reading.clear();
    s.bot_details.backgrounds.reset();
    s.bot_details.next_poll = None;
    s.edits.remove(AVATAR_HOVER);
    preview::close(s);
    reset_access_view(s);
    channels::reset(s);
}

pub(crate) fn clear(s: &mut State) {
    s.bot_details = DetailsState::default();
}

#[cfg(test)]
#[path = "bot_details/tests.rs"]
mod tests;
