//! Native BotDetails and MemoryNotes, each within its own resource scope.
use super::copy;
use crate::{
    bot_operations::{
        Access, BotAction, BotError, BotResult, Channel, ChannelAction, Effect, Intent, Provider,
        Resource,
    },
    model::{Action, State},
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
pub(super) use access::{
    composer_approval, composer_approval_menu, development_readiness, has_team_computer_grants,
    request_development_readiness, team_computer_grants,
};
pub(in crate::view) use access::{computer_ready, lacks_permission};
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
    Memory,
    Access,
    Routines,
    Library,
}
#[derive(Clone)]
pub enum Confirmation {
    DeleteBot {
        files: bool,
    },
    FullAccess,
    ResumeMarketBot,
    DisconnectChannel(Channel),
    DeleteRoutine(String),
    /// Runs on: the desktop picked (None is the primary), the name it is shown by, and whether
    /// the Bot's folder goes along.
    MoveComputer(Option<String>, String, bool),
}
pub struct DetailsState {
    pub bot: Option<String>,
    pub tab: Option<Tab>,
    pub name: TextEdit,
    pub renaming: bool,
    pub avatar: TextEdit,
    pub avatar_editing: bool,
    pub(super) avatar_look: super::bot_avatar::Look,
    avatar_origin: Value,
    pub confirm: Option<Confirmation>,
    pub runs: HashSet<String>,
    pub reading: HashSet<String>,
    pub errors: HashMap<String, String>,
    pub next_poll: Option<Instant>,
    pub(super) repos_open: bool,
    access_page: access::Page,
    access_scroll: rune::Live<f32>,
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
            name: TextEdit::new(""),
            renaming: false,
            avatar: TextEdit::new(""),
            avatar_editing: false,
            avatar_look: Default::default(),
            avatar_origin: Value::Null,
            confirm: None,
            runs: HashSet::new(),
            reading: HashSet::new(),
            errors: HashMap::new(),
            next_poll: None,
            repos_open: false,
            access_page: access::Page::Home,
            access_scroll: rune::Live::new(0.0),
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
    // A team Bot someone only chats with has no settings for them.
    if crate::model::chat_only(&found) {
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
/// The Bot's settings, their pages listed first: in the side panel beside its chat, and a sheet
/// of their own where the window is a phone's and has no such panel.
pub fn open(s: &mut State, bot: &str, width: f32) {
    if !load(s, bot) {
        return;
    }
    if width <= 760.0 || super::island_dock::narrow(s) {
        s.panel = Some("bot-settings".into());
        if s.bots
            .iter()
            .find(|b| b["id"].as_str() == Some(bot))
            .is_some_and(|b| !b["special"].is_null())
        {
            select_tab(s, Tab::Profile);
        }
        return;
    }
    if s.selected.as_deref() != Some(bot) {
        s.select_bot(bot.into());
        // A Bot asleep over the plan's count opens the plans instead.
        if s.selected.as_deref() != Some(bot) {
            return;
        }
    }
    s.panel = None;
    super::chat_side::open(s);
}
pub(super) fn rename(s: &mut State, bot: &str) {
    open(s, bot, 1180.0);
    if s.bot_details.bot.as_deref() == Some(bot) && showing(s) {
        if side_target(s).is_some() {
            back(s);
        } else {
            select_tab(s, Tab::Profile);
        }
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
    if !s.chat_side || super::island_dock::narrow(s) || s.panel.as_deref() == Some("bot-settings") {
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
    if s.chat_side && !super::island_dock::narrow(s) && s.bot_details.bot == s.selected {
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
    s.bot_details.access_page = access::Page::Home;
    s.bot_details.access_scroll = rune::Live::new(0.0);
    s.bot_details.grants_collapsed = false;
    s.bot_details.connectors_expanded = false;
}
/// Leaves a page: what it asked and its half-made connections go with it.
fn leave(s: &mut State) {
    s.bot_details.confirm = None;
    s.bot_details.open_tool_grant = None;
    reset_access_view(s);
    channels::reset(s);
}
pub(super) fn page_title(s: &State, tab: Tab) -> String {
    tr(if tab == Tab::Access {
        s.bot_details.access_page.title()
    } else {
        label(tab)
    })
}

pub(super) fn track_access_scroll(s: &State, scroll: El) -> El {
    if s.bot_details.tab == Some(Tab::Access) && s.bot_details.access_page == access::Page::Home {
        let saved = s.bot_details.access_scroll.clone();
        scroll.on_scroll_offset(move |pos| {
            saved.set(pos.offset[1]);
        })
    } else {
        scroll
    }
}

pub(super) fn go_back(s: &mut State, tx: &mut Tx) {
    if s.bot_details.tab == Some(Tab::Access) && s.bot_details.access_page != access::Page::Home {
        s.edits.remove(crate::view::SELECT_OPEN);
        s.bot_details.access_page = access::Page::Home;
        s.bot_details.open_tool_grant = None;
        s.bot_details.repos_open = false;
        channels::reset(s);
        tx.scroll_to_instant(
            access::scroll_key(s),
            0.0,
            s.bot_details.access_scroll.get(),
        );
    } else {
        back(s);
    }
    tx.instant();
}

/// Back to the list of pages.
pub(super) fn back(s: &mut State) {
    s.bot_details.tab = None;
    leave(s);
}
fn reset_page(s: &mut State) {
    back(s);
    s.bot_details.renaming = false;
    s.bot_details.avatar_editing = false;
    s.bot_details.next_poll = None;
    s.bot_details.runs.clear();
    s.bot_details.library = Default::default();
}
pub(super) fn side_closed(s: &mut State) {
    if side_target(s).is_some() {
        s.bot_details.avatar_editing = false;
        leave(s);
    }
}
/// A page chosen from the list, which the side panel shows for whichever Bot the chat is with;
/// the page already open there folds away again.
fn enter(s: &mut State, bot: &str, tab: Tab) {
    if s.bot_details.bot.as_deref() == Some(bot) && s.bot_details.tab == Some(tab) {
        back(s);
    } else if s.bot_details.bot.as_deref() == Some(bot) || load(s, bot) {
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
fn start_delete(s: &mut State) {
    if let Some(bot) = &s.bot_details.bot {
        s.bot_details.errors.remove(&format!("/bots/{bot}"));
    }
    s.bot_details.confirm = Some(Confirmation::DeleteBot { files: false });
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
pub(super) fn select_tab(s: &mut State, tab: Tab) {
    if s.bot_details.tab != Some(tab) {
        channels::reset(s);
    }
    s.bot_details.tab = Some(tab);
    s.bot_details.confirm = None;
    s.bot_details.next_poll = None;
    s.bot_details.repos_open = false;
    reset_access_view(s);
    s.bot_details.open_tool_grant = None;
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
            if found["team"]["role"] == "admin"
                && let Some(org_path) = s.hooks.navigation().team_org_path()
            {
                s.dispatch(Action::ReadPanel(org_path.into()));
            }
            if let Some(path) = crate::model::team_connectors_for(&found) {
                s.bot_details.errors.remove(&path);
                s.dispatch(Action::ReadPanel(path));
            }
            if crate::capabilities::ssh_deployment(s)
                && let Some(path) = crate::model::team_deployment_for(&found)
            {
                s.bot_details.errors.remove(&path);
                s.panel_cache.remove(&path);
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
            if channels::supported(&found) {
                channels::read(s, &bot);
            }
            read_access_computers(s, &bot);
            s.bot_details.next_poll = Some(Instant::now() + ACCESS_REFRESH);
        }
        Tab::Routines => request(
            s,
            BotAction::ReadRoutines { bot: bot.clone() },
            Resource::Routines(bot),
        ),
        Tab::Library => library::read(s, &bot),
        Tab::Memory | Tab::Profile => {}
    }
}
pub(super) fn label(tab: Tab) -> &'static str {
    match tab {
        Tab::Profile => "资料",
        Tab::Memory => "人格和记忆",
        Tab::Access => "权限和连接",
        Tab::Routines => "定时任务",
        Tab::Library => "资料空间",
    }
}
fn muted(value: impl rune::el::IntoTextStr, k: &Kit) -> El {
    copy(value, k).color(k.c.text_muted)
}
/// `.ui-card`: the raised block a section sits on, 10pt in.
fn card(k: &Kit) -> El {
    crate::theme::card(k).min_w(0.0).gap(8.0).padding(10.0)
}
/// A `.settings-row` in a divided card: 32pt, its title on the left.
/// An empty title leaves the row to the caller's own title.
fn line(title: &str, k: &Kit) -> El {
    let line = row()
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .py(2.0)
        .gap(8.0)
        .center_y();
    if title.is_empty() {
        return line;
    }
    line.child(
        text(tr(title))
            .font(font(k, 13.0, 500.0).lh(crate::theme::line(k, 18.2)))
            .color(k.c.text_base)
            .wrap_anywhere()
            .min_w(0.0)
            .grow(1.0),
    )
}
/// A card of rows with hairlines between them.
fn rows(k: &Kit, items: Vec<El>) -> El {
    let mut card = crate::theme::card(k).min_w(0.0);
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            card = card.child(crate::theme::hairline(k));
        }
        card = card.child(item);
    }
    card
}
/// SectionHeading: 12/500 ink-2 with a hairline running to the edge.
fn heading(value: &str, k: &Kit) -> El {
    super::panels::heading_with(k, value, None)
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
fn error(s: &State, path: &str, k: &Kit) -> Option<El> {
    s.bot_details
        .errors
        .get(path)
        .map(|error| super::field::field_error(k, error))
}

/// The pages, listed: what the settings open on; `open` is the one unfolded under it.
pub(super) fn navigation(k: &Kit, bot: &Value, open: Option<Tab>) -> El {
    use super::{icons::SPARKLES, panels::icons as glyphs};
    let special = !bot["special"].is_null();
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let mut list = col().w_full().gap(1.0).role("list");
    for tab in [
        Tab::Profile,
        Tab::Memory,
        Tab::Library,
        Tab::Access,
        Tab::Routines,
    ] {
        if special && tab != Tab::Profile {
            continue;
        }
        let (key, glyph): (_, &'static rune::Icon) = match tab {
            Tab::Profile => ("bot-tab-profile", &glyphs::BOT),
            Tab::Memory => ("bot-tab-memory", &SPARKLES),
            Tab::Access => ("bot-tab-access", &glyphs::SHIELD_CHECK),
            Tab::Routines => ("bot-tab-routines", &glyphs::CALENDAR_CLOCK),
            Tab::Library => ("bot-tab-library", &glyphs::FOLDER),
        };
        let title = tr(label(tab));
        let target = id.clone();
        let entry = super::nav_row(k, key, &title, glyph, open == Some(tab), 32.0)
            .role("button")
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                enter(s, &target, tab);
                tx.instant();
            });
        list = list.child(entry.key(key).w_full());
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
        content = content.child(muted(tr("后台尚未连接。"), k));
    }
    if let Some(error) = page_error(s) {
        content = content.child(super::notice::danger(k, error).key("bot-details-error"));
    }
    if let Some(error) = error(s, &format!("/bots/{id}"), k) {
        content = content.child(error);
    }
    content.child(match tab {
        Tab::Profile => profile(s, k, bot),
        Tab::Memory => notes::view(s, k, bot),
        Tab::Access => access::view(s, k, bot),
        Tab::Routines => routines::view(s, k, bot),
        Tab::Library => library::view(s, k, bot),
    })
}

fn page_of(s: &State, bot: &Value) -> Option<Tab> {
    let tab = s.bot_details.tab?;
    Some(if bot["special"].is_null() {
        tab
    } else {
        Tab::Profile
    })
}

/// What a page asked to be sure of stands over a phone's sheet, the page dimmed. Beside a
/// chat it is a dialog over the window (`overlays`): the panel is too narrow to hold it.
fn confirming(s: &State, k: &Kit, bot: &Value, sheet: El) -> El {
    let Some((dialog, _)) = confirm(s, k, bot, 0.0) else {
        return sheet;
    };
    sheet
        .child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(rune::Color::BLACK.alpha(0.16)),
        )
        .child(
            row()
                .pin(Some(0.0), None, Some(0.0), Some(14.0))
                .px(14.0)
                .child(
                    crate::theme::card(k)
                        .clip_rounded(crate::theme::radius::MD)
                        .child(dialog)
                        // ConfirmDialog is locked while its action is in flight.
                        .modal(true, |s: &mut State| {
                            if !locked(s) {
                                s.bot_details.confirm = None
                            }
                        }),
                ),
        )
}

pub(super) fn has_side_settings(bot: &Value) -> bool {
    !crate::model::chat_only(bot) && !bot["members"].is_array()
}

pub(super) fn side_tab(s: &State, bot: &Value) -> Option<Tab> {
    if side_target(s).is_some() && has_side_settings(bot) {
        page_of(s, bot)
    } else {
        None
    }
}

/// Whether a settings page renders the same error as the chat toast.
pub(super) fn shows_page_error(s: &State, chat_bot: Option<&Value>, narrow: bool) -> bool {
    let page_open = match s.panel.as_deref() {
        Some("bot-settings") => s
            .bot_details
            .bot
            .as_deref()
            .and_then(|id| s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)))
            .and_then(|bot| page_of(s, bot))
            .is_some(),
        None if !narrow => chat_bot.and_then(|bot| side_tab(s, bot)).is_some(),
        _ => false,
    };
    page_open && page_error(s).is_some()
}

pub(super) fn side_page(s: &State, k: &Kit, bot: &Value) -> Option<(Tab, El)> {
    let tab = side_tab(s, bot)?;
    Some((tab, body(s, k, bot, tab)))
}

/// A phone's sheet: the pages listed, then one of them under a way back.
pub fn panel(s: &State, k: &Kit) -> El {
    let Some(id) = s.bot_details.bot.as_deref() else {
        return card(k).child(copy(tr("请选择 Bot"), k));
    };
    let Some(bot) = s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)) else {
        return card(k).child(copy(tr("这个 Bot 已不在列表中。"), k));
    };
    let tab = page_of(s, bot);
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
        .pl(20.0)
        .pr(8.0)
        .pt(10.0)
        .gap(8.0)
        .center_y();
    if tab.is_some() {
        header = header.child(
            crate::theme::Button::new(tr("返回"))
                .control_size(ControlSize::Small)
                .on_press_tx(go_back)
                .build(k)
                .key("bot-details-back"),
        );
    }
    header = header
        .child(
            text(match tab {
                Some(tab) => page_title(s, tab),
                None => bot["name"].as_str().unwrap_or("Bot").to_owned(),
            })
            .key("bot-details-page-title")
            .font(crate::theme::title_font(s, k).lh(crate::theme::line(k, 23.8)))
            .color(k.c.text_base)
            .grow(1.0),
        )
        .child(super::icon_button(
            "bot-details-close",
            tr("关闭 Bot 设置"),
            &super::icons::X,
            28.0,
            k,
            |s: &mut State| {
                s.panel = None;
                leave(s);
            },
        ));
    let Some(tab) = tab else {
        return root
            .child(header)
            .child(navigation(k, bot, None).px(12.0).pt(9.0).instant_changes());
    };
    let content = body(s, k, bot, tab)
        .gap(18.0)
        .padding(16.0)
        .grow(1.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let content = if tab == Tab::Access {
        track_access_scroll(s, content)
    } else {
        content.instant_changes()
    };
    let page = col()
        .key("bot-details-page")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(header)
        .child(super::parts::bare_scrollbar(k, content));
    confirming(s, k, bot, root.child(page))
}

fn profile(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let cat = bot["special"] == "cat";
    // A team Bot is never anyone's Main Bot.
    let team = bot["team"].is_object();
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
            .child(button(
                k,
                "bot-avatar-edit",
                tr("更改"),
                disabled || (!cat && !bot["special"].is_null()),
                move |s| edit_avatar(s, &avatar),
            )),
    ];
    let mut name = line("名称", k);
    let mut name_validation_error = None;
    if s.bot_details.renaming {
        let target = id.clone();
        name_validation_error = bot_name_error(&s.bot_details.name.text);
        let valid = name_validation_error.is_none();
        name = name
            .child(
                crate::theme::well(
                    k,
                    TextInput::new(&s.bot_details.name)
                        .label(tr("Bot 名称"))
                        .width(None)
                        .disabled(disabled)
                        .on_edit(|s: &mut State| &mut s.bot_details.name)
                        .on_key(|s: &mut State, event, _| {
                            let cancel = event.key == rune::Key::Escape;
                            if cancel {
                                s.bot_details.renaming = false;
                            }
                            cancel
                        })
                        .plain()
                        .build(k),
                    s.bot_details.name.focused,
                )
                .key("bot-name-input")
                .grow(2.0),
            )
            .child(
                button(
                    k,
                    "bot-name-save",
                    tr("保存"),
                    disabled || !valid,
                    move |s| {
                        queue(
                            s,
                            BotAction::Rename {
                                bot: target.clone(),
                                name: s.bot_details.name.text.trim().into(),
                            },
                        )
                    },
                )
                .default_button(),
            )
            .child(super::panels::quiet_action(
                k,
                "bot-name-cancel",
                "取消",
                disabled,
                |s| s.bot_details.renaming = false,
            ));
    } else {
        name = name
            .child(muted(bot["name"].as_str().unwrap_or("Bot"), k))
            .child(button(k, "bot-name-edit", tr("重命名"), disabled, |s| {
                s.bot_details.renaming = true
            }));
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
    if bot["main"] != true && bot["special"].is_null() && bot.get("members").is_none() && !team {
        let target = id.clone();
        items.push(line("主 Bot", k).child(button(
            k,
            "bot-details-main",
            tr("设为主 Bot"),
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
        let target = id.clone();
        items.push(line("已从侧边栏隐藏", k).child(button(
            k,
            "bot-details-restore",
            tr("放回侧边栏"),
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
        )));
    }
    section = section.child(rows(k, items));
    if bot["special"].is_null() && bot["market"].is_object() {
        section = section.child(market_section(s, k, &id, &bot["market"]));
    }
    if bot["main"] != true && bot["special"].is_null() {
        section = section.child(
            crate::theme::Button::new(tr("删除这个 Bot"))
                .danger_ghost()
                .control_size(ControlSize::Small)
                .disabled(disabled || bot["can_change_provider"] == false)
                .on_press(start_delete)
                .build(k)
                .key("bot-details-delete")
                .self_start(),
        );
        if bot["can_change_provider"] == false {
            section = section.child(muted(tr("Bot 正在工作，请停止后再删除。"), k));
        }
    }
    section
}

/// The avatar dialog opened, or closed again.
pub(crate) fn edit_avatar(s: &mut State, bot: &Value) {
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
    s.bot_details.name = TextEdit::new(name);
    s.bot_details.name.focused = true;
    s.bot_details.renaming = true;
}

const AVATAR_HOVER: &str = "bot-side-avatar-hover";

/// The side panel over a Bot's settings, as a contact card has it: its face and name, each
/// changed by pressing it; the pages, each a row to go into; then how its chat looks and where
/// it sits.
pub(super) fn side_home(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let special = !bot["special"].is_null();
    let mut home = col()
        .key("bot-side-home")
        .w_full()
        .gap(14.0)
        .child(identity(s, k, bot))
        .children(super::conversation::thread_picker(s, k, bot));
    if !special {
        home = home.child(pages(k, bot));
    }
    let mut items = vec![background::side_row(s, k, bot)];
    // A team Bot is never anyone's Main Bot; the Main Bot stays one until another is made it.
    if bot["main"] != true && !special && bot.get("members").is_none() && !bot["team"].is_object() {
        let target = id.clone();
        items.push(
            line("主 Bot", k).child(
                crate::theme::Toggle::new(false)
                    .label(tr("主 Bot"))
                    .hide_label()
                    .disabled(disabled)
                    .on_toggle(move |s| {
                        queue(
                            s,
                            BotAction::MakeMain {
                                bot: target.clone(),
                            },
                        )
                    })
                    .build(k)
                    .key("bot-details-main"),
            ),
        );
    }
    if bot["hidden"] == true {
        let target = id.clone();
        items.push(line("已从侧边栏隐藏", k).child(button(
            k,
            "bot-details-restore",
            tr("放回侧边栏"),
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
        )));
    }
    home = home.child(rows(k, items));
    if !special && bot["market"].is_object() {
        home = home.child(market_section(s, k, &id, &bot["market"]));
    }
    home
}

/// A big face, pressed to change it, and the name under it, pressed to edit it right there.
fn identity(s: &State, k: &Kit, bot: &Value) -> El {
    use crate::theme::radius;
    let disabled = locked(s);
    let name = bot["name"].as_str().unwrap_or("Bot").to_owned();
    let changeable = !disabled && (bot["special"] == "cat" || bot["special"].is_null());
    let mut face = el()
        .key("bot-avatar-edit")
        .w(72.0)
        .h(72.0)
        .self_center()
        .child(crate::art::avatar(s, bot, 72.0, k.dark));
    if changeable {
        if s.edits.contains_key(AVATAR_HOVER) {
            face = face.child(
                row()
                    .key("bot-avatar-pencil")
                    .w(24.0)
                    .h(24.0)
                    .center()
                    .radius(radius::PILL)
                    .fill(k.c.bg_accent)
                    .child(rune::icon(&super::panels::icons::PENCIL, 13.0).color(k.c.submit_fg))
                    .absolute(50.0, 50.0)
                    .a11y_hidden(),
            );
        }
        let target = bot.clone();
        face = face
            .role("button")
            .label(tr("更改 Bot 头像"))
            .focusable(true)
            .on_press(move |s: &mut State| edit_avatar(s, &target))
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
    let mut card = col().w_full().gap(6.0).pt(6.0).child(face);
    if s.bot_details.renaming {
        let target = bot["id"].as_str().unwrap_or("").to_owned();
        let save_target = target.clone();
        let name_error = bot_name_error(&s.bot_details.name.text);
        let valid = name_error.is_none();
        card = card
            .child(
                crate::theme::well(
                    k,
                    TextInput::new(&s.bot_details.name)
                        .label(tr("Bot 名称"))
                        .width(None)
                        .disabled(disabled)
                        .on_edit(|s: &mut State| &mut s.bot_details.name)
                        // Return keeps the new name, Escape gives it up.
                        .on_key(move |s: &mut State, event, _| match event.key {
                            rune::Key::Escape => {
                                s.bot_details.renaming = false;
                                true
                            }
                            rune::Key::Enter => {
                                if !locked(s) && bot_name_error(&s.bot_details.name.text).is_none()
                                {
                                    let name = s.bot_details.name.text.trim().to_owned();
                                    queue(
                                        s,
                                        BotAction::Rename {
                                            bot: target.clone(),
                                            name,
                                        },
                                    );
                                }
                                true
                            }
                            _ => false,
                        })
                        .plain()
                        .build(k),
                    s.bot_details.name.focused,
                )
                .key("bot-name-input")
                .w_full(),
            )
            .children(name_error.map(|err| super::field::field_error(k, tr(err))))
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .justify_end()
                    .child(super::panels::quiet_action(
                        k,
                        "bot-name-cancel",
                        "取消",
                        disabled,
                        |s| {
                            s.bot_details.renaming = false;
                        },
                    ))
                    .child(
                        button(
                            k,
                            "bot-name-save",
                            tr("保存"),
                            disabled || !valid,
                            move |s| {
                                if !locked(s) && bot_name_error(&s.bot_details.name.text).is_none()
                                {
                                    queue(
                                        s,
                                        BotAction::Rename {
                                            bot: save_target.clone(),
                                            name: s.bot_details.name.text.trim().into(),
                                        },
                                    );
                                }
                            },
                        )
                        .default_button(),
                    ),
            )
            // The panel scrolls, and would cut the field's focus ring at its sides.
            .px(crate::theme::RING);
    } else {
        let mut title = row()
            .key("bot-name-edit")
            .self_center()
            .max_w(super::chat_side::WIDTH - 40.0)
            .px(8.0)
            .py(2.0)
            .radius(radius::MD)
            .child(
                text(name.clone())
                    .font(font(k, 20.0, 600.0).lh(crate::theme::line(k, 28.0)))
                    .color(k.c.text_base)
                    .max_lines(2),
            );
        if !disabled {
            title = title
                .role("button")
                .label(tr("重命名"))
                .focusable(true)
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| start_rename(s, &name));
            title = crate::theme::focus_ring(k, title, radius::MD);
        }
        card = card.child(title);
    }
    if bot["main"] == true {
        card = card.child(
            super::badge::badge(tr("主 Bot"), super::badge::Tone::Iris, k)
                .key("bot-side-main-tag")
                .self_center(),
        );
    }
    card
}

/// The pages, a row each, every one the same: its mark, its name and an arrow in.
fn pages(k: &Kit, bot: &Value) -> El {
    use super::{icons::SPARKLES, panels::icons as glyphs};
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let items = [
        (Tab::Library, "bot-tab-library", &glyphs::FOLDER),
        (Tab::Memory, "bot-tab-memory", &SPARKLES),
        (Tab::Access, "bot-tab-access", &glyphs::SHIELD_CHECK),
        (Tab::Routines, "bot-tab-routines", &glyphs::CALENDAR_CLOCK),
    ]
    .into_iter()
    .map(|(tab, key, glyph): (Tab, &str, &'static rune::Icon)| {
        let target = id.clone();
        super::nav_row(k, key, &tr(label(tab)), glyph, false, 36.0)
            .px(10.0)
            .role("button")
            .child(el().grow(1.0))
            .child(super::icons::hover_glyph(
                &super::icons::CHEVRON_RIGHT,
                14.0,
                1.8,
                [k.c.text_weak, k.c.text_accent],
                false,
            ))
            .on_press(move |s: &mut State| enter(s, &target, tab))
    })
    .collect();
    rows(k, items).key("bot-side-pages")
}

pub(super) fn side_delete(s: &State, k: &Kit, bot: &Value) -> Option<El> {
    use crate::theme::radius;
    if bot["main"] == true || !bot["special"].is_null() || !has_side_settings(bot) {
        return None;
    }
    let working = bot["can_change_provider"] == false;
    let able = !locked(s) && !working;
    let mut press = row()
        .key("bot-details-delete")
        .w_full()
        .h(36.0)
        .center()
        .radius(radius::MD)
        .child(
            text(tr("删除这个 Bot"))
                .font(font(k, 13.0, 500.0))
                .color(if able {
                    crate::theme::danger(k)
                } else {
                    k.c.text_faint
                }),
        );
    if able {
        press = press
            .role("button")
            .label(tr("删除这个 Bot"))
            .focusable(true)
            .hover(crate::theme::hover_fill(k))
            .on_press(start_delete);
        press = crate::theme::focus_ring(k, press, radius::MD);
    }
    let mut foot = col().w_full().gap(2.0).pt(8.0).child(press);
    if working {
        foot = foot.child(muted(tr("Bot 正在工作，请停止后再删除。"), k).self_center());
    }
    Some(foot)
}

pub(super) fn side_dialog(s: &State) -> Option<(&'static str, [f32; 2])> {
    side_target(s)?;
    if s.bot_details.confirm.is_some() {
        Some(("bot-confirm", [400., 280.]))
    } else if s.bot_details.avatar_editing {
        Some(("bot-avatar", [super::bot_avatar::SHEET_W, 550.]))
    } else {
        None
    }
}

pub(super) fn dismiss_dialog(s: &mut State) {
    if !locked(s) && s.bot_details.confirm.take().is_none() {
        s.bot_details.avatar_editing = false;
    }
}

/// What stands over the settings: an open select's menu, or the avatar dialog.
pub(super) fn overlays(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    if s.panel.is_none()
        && let Some(bot) = side_target(s)
        && let Some((dialog, height)) = confirm(s, k, bot, 400.0_f32.min(view[0] - 40.0))
    {
        // ConfirmDialog is locked while its action is in flight.
        return vec![super::panels::stacked(s, k, dialog, height, view, |s| {
            if !locked(s) {
                s.bot_details.confirm = None
            }
        })];
    }
    if let Some(tab @ (Tab::Access | Tab::Memory)) = s.bot_details.tab
        && !s.bot_details.avatar_editing
        && let Some(bot) = s
            .bot_details
            .bot
            .as_deref()
            .and_then(|id| s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)))
        && bot["special"].is_null()
    {
        return if tab == Tab::Access {
            access::layers(s, k, bot)
        } else {
            notes::layers(s, k, bot)
        };
    }
    avatar_dialog(s, k, view)
}

/// EditBotAvatarDialog, standing over the settings.
fn avatar_dialog(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    let Some(bot) = s
        .bot_details
        .bot
        .as_deref()
        .and_then(|id| s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)))
    else {
        return Vec::new();
    };
    if !s.bot_details.avatar_editing || !showing(s) {
        return Vec::new();
    }
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let cat = bot["special"] == "cat";
    let disabled = locked(s);
    let emoji = s.bot_details.avatar.text.trim();
    let close: fn(&mut State) = |s| s.bot_details.avatar_editing = false;
    let save = super::panels::primary(
        k,
        "bot-avatar-save",
        "保存",
        disabled || !s.bot_details.avatar_look.valid() || emoji.is_empty(),
        move |s| {
            if locked(s) || s.bot_details.bot.as_deref() != Some(id.as_str()) {
                return;
            }
            let body = if cat {
                serde_json::json!({"avatar_angle": s.bot_details.avatar_look.angle})
            } else {
                Value::Object(avatar_changes(s))
            };
            if body.as_object().is_some_and(|changes| changes.is_empty()) {
                s.bot_details.avatar_editing = false;
            } else {
                s.dispatch(Action::SaveBot {
                    id: id.clone(),
                    body,
                });
            }
        },
    );
    super::bot_avatar::Dialog {
        look: &s.bot_details.avatar_look,
        choices: if cat {
            super::bot_avatar::Choices::AngleOnly(bot)
        } else {
            super::bot_avatar::Choices::Full(emoji)
        },
        disabled,
        edit: |s| &mut s.bot_details.avatar_look,
        use_robot: |s| s.bot_details.avatar.replace_text("🤖"),
        close,
        buttons: [
            super::panels::ghost_action(k, "bot-avatar-cancel", "取消", disabled, close),
            save,
        ],
        error: s.error.as_deref(),
    }
    .build(s, k, view)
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

fn market_section(s: &State, k: &Kit, id: &str, market: &Value) -> El {
    let mut items = Vec::new();
    if market["paused"] == true {
        items.push(
            row()
                .w_full()
                .min_h(32.0)
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .child(muted(tr("平台已下架，暂停运行"), k).grow(1.0).min_w(0.0))
                .child(button(
                    k,
                    "bot-market-resume",
                    tr("继续运行"),
                    locked(s),
                    |s| {
                        s.bot_details.confirm = Some(Confirmation::ResumeMarketBot);
                    },
                )),
        );
    }
    let id = id.to_owned();
    let network = market["network"] == true;
    items.push(
        row()
            .w_full()
            .min_h(36.0)
            .px(10.0)
            .py(8.0)
            .gap(8.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(copy(tr("允许联网"), k))
                    .child(muted(tr("你告诉它的内容可能被发出去"), k)),
            )
            .child(
                crate::theme::Toggle::new(network)
                    .label(tr("允许联网"))
                    .hide_label()
                    .disabled(locked(s))
                    .on_toggle(move |s| {
                        queue(
                            s,
                            BotAction::SetMarketNetwork {
                                bot: id.clone(),
                                network: !network,
                            },
                        )
                    })
                    .build(k)
                    .key("bot-market-network"),
            ),
    );
    col()
        .w_full()
        .gap(5.0)
        .child(heading("来自市场", k))
        .child(rows(k, items))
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
        Confirmation::ResumeMarketBot => (
            tr("继续运行这个 Bot？"),
            tr("它被平台下架过，可能有问题"),
            tr("继续运行"),
            false,
        ),
        Confirmation::DeleteRoutine(_) => (
            tr("删除这个定时任务？"),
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
    let error = matches!(confirmation, Confirmation::DeleteBot { .. })
        .then(|| s.bot_details.errors.get(&format!("/bots/{id}")))
        .flatten()
        .map(|error| genmubot_client_core::i18n::t_server(error));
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
            Confirmation::ResumeMarketBot => BotAction::ResumeMarketBot {
                bot: id.clone(),
                intent: Intent::ResumeMarketBot { bot: id.clone() },
            },
            Confirmation::MoveComputer(computer, _, copy) => BotAction::SetComputer {
                bot: id.clone(),
                computer: computer.clone(),
                copy: *copy,
            },
            Confirmation::DeleteRoutine(routine) => BotAction::DeleteRoutine {
                bot: id.clone(),
                routine: routine.clone(),
                intent: Intent::DeleteRoutine {
                    bot: id.clone(),
                    routine: routine.clone(),
                },
            },
        };
        queue(s, action);
    };
    let words = error.as_deref().unwrap_or(&body);
    let mut height = super::confirm_dialog::height(s, k, &title, words, width);
    let mut body = super::confirm_dialog::consequence(k, words);
    if error.is_some() {
        body = body.color(crate::theme::danger(k)).role("alert");
    }
    if let Some(Confirmation::DeleteBot { files }) = &s.bot_details.confirm {
        height += super::bot_menu::DELETE_FILES_ROW;
        body = col()
            .w_full()
            .gap(10.0)
            .child(body)
            .child(super::bot_menu::delete_files_option(k, *files, busy, |s| {
                if let Some(Confirmation::DeleteBot { files }) = &mut s.bot_details.confirm {
                    *files = !*files;
                }
            }));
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
    let dialog = super::confirm_dialog::Confirm {
        title: &title,
        body,
        confirm: &caption,
        danger,
        busy,
        blocked: false,
        cancel_key: "bot-confirm-cancel",
        confirm_key: "bot-confirm-accept",
    }
    .build(s, k, |s| s.bot_details.confirm = None, accept);
    Some((
        col()
            .key("bot-confirmation")
            .role("alertdialog")
            .label(title)
            .child(dialog),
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
        BotAction::ReadRoutines { .. }
        | BotAction::SetRoutineEnabled { .. }
        | BotAction::SetRoutineQuiet { .. }
        | BotAction::RunRoutineNow { .. }
        | BotAction::RetryRoutine { .. }
        | BotAction::DeleteRoutine { .. } => Resource::Routines(id),
        BotAction::ReadRoutineRuns { routine, .. } => Resource::RoutineRuns {
            bot: id,
            routine: routine.clone(),
        },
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
        if s.bot_details.bot.as_deref() == Some(id)
            && s.bot_details.name.text.trim() == result.value["name"].as_str().unwrap_or("")
        {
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
        Effect::RoutineChanged { bot, routine } => {
            s.bot_details.confirm = None;
            if s.bot_details.bot.as_deref() == Some(bot.as_str())
                && s.bot_details.runs.contains(routine)
            {
                request(
                    s,
                    BotAction::ReadRoutineRuns {
                        bot: bot.clone(),
                        routine: routine.clone(),
                    },
                    Resource::RoutineRuns {
                        bot: bot.clone(),
                        routine: routine.clone(),
                    },
                );
            }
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
    let now = Instant::now();
    let due = s.bot_details.next_poll.unwrap_or(now);
    if now < due {
        tx.wake_after(due - now);
        return changed;
    }
    let cadence = if s.bot_details.tab == Some(Tab::Access) {
        ACCESS_REFRESH
    } else {
        Duration::from_secs(5)
    };
    s.bot_details.next_poll = Some(now + cadence);
    tx.wake_after(cadence);
    let Some(bot) = s.bot_details.bot.clone() else {
        return changed;
    };
    match s.bot_details.tab {
        Some(Tab::Routines) => {
            request(
                s,
                BotAction::ReadRoutines { bot: bot.clone() },
                Resource::Routines(bot.clone()),
            );
            for routine in s.bot_details.runs.clone() {
                request(
                    s,
                    BotAction::ReadRoutineRuns {
                        bot: bot.clone(),
                        routine: routine.clone(),
                    },
                    Resource::RoutineRuns {
                        bot: bot.clone(),
                        routine,
                    },
                );
            }
        }
        Some(Tab::Access) if s.bot_details.access_page == access::Page::Home => {
            read_access_computers(s, &bot);
        }
        Some(Tab::Access) => {
            // Only refresh controls visible on the current page.
            let Some(current) = s.bots.iter().find(|item| item["id"] == bot) else {
                return changed;
            };
            match s.bot_details.access_page {
                access::Page::Processes if current.get("members").is_none() => request(
                    s,
                    BotAction::ReadProcesses { bot: bot.clone() },
                    Resource::Processes(bot),
                ),
                access::Page::Channels if channels::supported(current) => channels::read(s, &bot),
                _ => {}
            }
        }
        _ => {}
    }
    changed
}

/// Keep unsaved words, release local pending flags when the backend generation ends.
pub fn session_reset(s: &mut State) {
    s.bot_details.avatar_editing = false;
    s.bot_details.reading.clear();
    s.bot_details.backgrounds.reset();
    s.bot_details.next_poll = None;
    reset_access_view(s);
    channels::reset(s);
}

pub(crate) fn clear(s: &mut State) {
    s.bot_details = DetailsState::default();
}

#[cfg(test)]
#[path = "bot_details/tests.rs"]
mod tests;
