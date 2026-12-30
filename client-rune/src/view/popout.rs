//! Desktop surfaces share the workbench state, never a second client or connection.
use super::{
    bot_details, card_window, connector_widget, context_menu, conversation, island_dock, mail,
    panels, sidebar, space, stage, update,
};
use crate::model::State;
use rune::{Cx, El, SharedWindowSpec, Tx, WindowHandle, WindowOptions, col, el};
use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

/// Start the native picker on the calling window, even with no workbench.
/// rfd needs both borrowed handles when it creates the sheet on the UI thread.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn file_dialog<T>(s: &State, tx: &Tx, start: impl Fn(rfd::AsyncFileDialog) -> T) -> T {
    use rune::raw_window_handle as raw;
    struct Parent<'a>(raw::WindowHandle<'a>, raw::DisplayHandle<'a>);
    impl raw::HasWindowHandle for Parent<'_> {
        fn window_handle(&self) -> Result<raw::WindowHandle<'_>, raw::HandleError> {
            Ok(self.0)
        }
    }
    impl raw::HasDisplayHandle for Parent<'_> {
        fn display_handle(&self) -> Result<raw::DisplayHandle<'_>, raw::HandleError> {
            Ok(self.1)
        }
    }

    let owner = match tx.window_key() {
        None | Some("main") => crate::desktop::main_window(),
        Some(key) => s
            .popouts
            .window(key)
            .or_else(|| s.island_dock.by_key(key))
            .cloned(),
    };
    if let Some(owner) = owner
        && let Ok(Ok(result)) = owner.with_raw_handle(|window| {
            owner.with_raw_display_handle(|display| {
                start(rfd::AsyncFileDialog::new().set_parent(&Parent(window, display)))
            })
        })
    {
        return result;
    }
    start(rfd::AsyncFileDialog::new())
}

pub(super) fn frameless() -> WindowOptions {
    // A native Win32 shadow reserves non-client space even for a borderless island.
    crate::app_spec::auxiliary_window()
        .macos(|options| options.accepts_first_mouse(true).shadow(true))
}

/// A shared window inherits the app's pop-up policy, but handlers belong to
/// the individual window. Text editing must resolve on the originating runtime.
pub(super) fn shared_window(
    key: String,
    title: String,
    size: (f32, f32),
    view: fn(&State, &mut Cx<State>) -> El,
) -> SharedWindowSpec<State> {
    let spec = SharedWindowSpec::new(key, title, size, view)
        .poll(poll)
        .on_key(super::zoom_key)
        .on_focus(focused);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let spec = spec.on_popup_menu(context_menu::open_popup);
    spec
}

/// AppKit resizes borderless windows. Windows and Linux need explicit hit regions.
pub(super) fn resizable(body: El) -> El {
    if cfg!(target_os = "macos") {
        return body;
    }
    use rune::ResizeEdge::*;
    let band = |edge, x: i8, y: i8| {
        let size = if x != 0 && y != 0 { 10.0 } else { 4.0 };
        let pin = |side, near| match side {
            0 => Some(10.),
            n if n == near => Some(0.),
            _ => None,
        };
        let mut grip = rune::el()
            .pin(pin(x, -1), pin(y, -1), pin(x, 1), pin(y, 1))
            .window_resize(edge)
            .a11y_hidden();
        if x != 0 {
            grip = grip.w(size);
        }
        if y != 0 {
            grip = grip.h(size);
        }
        grip
    };
    body.children([
        band(North, 0, -1),
        band(South, 0, 1),
        band(West, -1, 0),
        band(East, 1, 0),
        band(NorthWest, -1, -1),
        band(NorthEast, 1, -1),
        band(SouthWest, -1, 1),
        band(SouthEast, 1, 1),
    ])
}

pub(super) fn fit(
    (x, y): (i32, i32),
    (w, h): (u32, u32),
    (left, top): (i32, i32),
    (width, height): (u32, u32),
) -> (i32, i32) {
    (
        x.clamp(left, left.saturating_add_unsigned(width.saturating_sub(w))),
        y.clamp(top, top.saturating_add_unsigned(height.saturating_sub(h))),
    )
}

/// These handles mirror the two existing navigation slots. They own neither the page
/// nor its history, so a connector subpage, a pending edit or a draft survives a resize.
#[derive(Default)]
pub(crate) struct Cards {
    stage: Option<Host>,
    panel: Option<Host>,
    observed: Option<String>,
    observed_stage: Option<&'static str>,
    observed_prompt: Option<&'static str>,
    source: Option<String>,
    /// A menu can coexist with a card that uses the same panel slot from its own window.
    /// Only the workbench or widget it was opened in sees the menu during its Rune turn.
    widget_menu: Option<(String, String)>,
    /// Only fixed card kinds are remembered. Like inline card sizes these expire on reset.
    frames: std::collections::BTreeMap<&'static str, rune::WindowPlacement>,
    /// The workbench had the keyboard after every card did, so it lies in front of them.
    pub(super) main_in_front: bool,
    settings_on_main: Option<std::time::Instant>,
    pub(crate) width: std::cell::Cell<Option<f32>>,
}

struct Host {
    name: Cow<'static, str>,
    window: WindowHandle,
    owner: Option<WindowHandle>,
    full: bool,
    over_main: bool,
}

impl Drop for Host {
    fn drop(&mut self) {
        if !self.window.is_closed() {
            self.window.close();
        }
    }
}

fn live(slot: &Option<Host>) -> Option<&WindowHandle> {
    slot.as_ref().map(|h| &h.window).filter(|w| !w.is_closed())
}

fn hosted(slot: &Option<Host>) -> bool {
    // An opener showing the retry action still owns this page.
    slot.as_ref()
        .is_some_and(|h| !h.window.is_closed() || h.owner.as_ref().is_some_and(|w| !w.is_closed()))
}

impl Cards {
    fn menu_owner(&self, key: &str) -> bool {
        self.widget_menu
            .as_ref()
            .is_some_and(|(owner, _)| owner == key)
    }

    pub(crate) fn panel(&self) -> Option<&WindowHandle> {
        live(&self.panel)
    }
    pub(crate) fn has_panel(&self) -> bool {
        hosted(&self.panel)
    }
    pub(super) fn has_stage(&self) -> bool {
        hosted(&self.stage)
    }
    pub(crate) fn top(&self) -> Option<&WindowHandle> {
        self.panel().or_else(|| live(&self.stage))
    }
    pub(super) fn open_windows(&self) -> impl Iterator<Item = &WindowHandle> {
        [self.panel(), live(&self.stage)].into_iter().flatten()
    }
    pub(super) fn window(&self, key: &str) -> Option<&WindowHandle> {
        self.by_key(Some(key)).map(|h| &h.window)
    }
    fn by_key(&self, key: Option<&str>) -> Option<&Host> {
        [self.panel.as_ref(), self.stage.as_ref()]
            .into_iter()
            .flatten()
            .find(|h| Some(h.window.key()) == key)
    }
    fn by_key_mut(&mut self, key: Option<&str>) -> Option<&mut Host> {
        [self.panel.as_mut(), self.stage.as_mut()]
            .into_iter()
            .flatten()
            .find(|h| Some(h.window.key()) == key)
    }

    /// Independent cards can sit beside the conversation or on a second display. Whether one has
    /// the keyboard does not matter: an app that starts behind others shows its card too.
    pub(super) fn shades_main(&self) -> bool {
        [self.panel.as_ref(), self.stage.as_ref()]
            .into_iter()
            .flatten()
            .any(|h| h.owner.is_none() && h.over_main && !h.window.is_closed())
    }

    pub(super) fn child(&self, key: Option<&str>) -> Option<&WindowHandle> {
        let host = self.child_host(key)?;
        (!host.window.is_closed()).then_some(&host.window)
    }
    fn child_host(&self, key: Option<&str>) -> Option<&Host> {
        let key = key?;
        [self.panel.as_ref(), self.stage.as_ref()]
            .into_iter()
            .flatten()
            .find(|h| h.owner.as_ref().is_some_and(|p| p.key() == key))
    }
}

fn overlaps_main(card: Option<rune::WindowPlacement>, main: Option<rune::WindowPlacement>) -> bool {
    if card.is_some_and(|w| w.minimized) || main.is_some_and(|w| w.minimized) {
        return false;
    }
    // Some compositors do not expose positions.
    let (Some(card), Some(main)) = (card, main) else {
        return true;
    };
    let (x, y) = card.content_position;
    let (l, t) = main.content_position;
    x < l.saturating_add_unsigned(main.content_size.0)
        && l < x.saturating_add_unsigned(card.content_size.0)
        && y < t.saturating_add_unsigned(main.content_size.1)
        && t < y.saturating_add_unsigned(card.content_size.1)
}

/// Keep a child in front of its own parent without pinning it above unrelated apps.
fn focused(s: &mut State, active: bool, tx: &mut Tx) {
    if active
        && let Some(host) = s.popouts.by_key_mut(tx.window_key())
        && host.owner.is_none()
    {
        host.over_main = overlaps_main(host.window.placement(), crate::desktop::main_placement());
        s.popouts.main_in_front = false;
    }
    if !active {
        dismiss_window_menu(s, tx.window_key());
    }
    if active && let Some(child) = s.popouts.child(tx.window_key()) {
        if prompt(s).is_some() {
            child.focus();
        } else {
            child.raise();
        }
        if let Some(dialog) = s.popouts.child(Some(child.key())) {
            dialog.raise();
        }
    }
}

/// The release notes keep the workbench waiting, so a click on it brings them back in front.
pub(crate) fn main_focused(s: &mut State) {
    s.popouts.main_in_front = true;
    if update::news_visible(s)
        && let Some(host) = &s.popouts.panel
        && host.owner.is_none()
    {
        host.window.focus();
    }
}

pub(super) fn blocks_widget(s: &State, key: Option<&str>) -> bool {
    s.popouts.child(key).is_some() && prompt(s).is_some()
}

fn widget_menu_open(s: &State, key: Option<&str>) -> bool {
    s.panel.is_some() && panel(s).is_none() && owns_menu(s, key)
}

pub(super) fn dismiss_window_menu(s: &mut State, key: Option<&str>) {
    if context_menu::standard_open_in(s, key) {
        context_menu::dismiss_standard(s);
    }
    if key.is_some_and(|id| s.popouts.menu_owner(id)) && s.panel == s.popouts.observed {
        // Removal can run from another window, outside the menu owner's turn.
        enter(s, key);
        panels::close(s);
        leave(s, key);
    } else if owns_menu(s, key)
        && !super::close_page_menu(s)
        && s.panel.is_some()
        && (panel(s).is_none() || s.menu_over.is_some())
    {
        // A reader's menu keeps its page in menu_over. Close only the menu.
        panels::close(s);
    }
}

/// A native close first goes to the nested card or menu, before a widget
/// can return to the workbench.
pub(super) fn close_widget(s: &mut State, tx: &mut Tx) -> rune::CloseResponse {
    if !rune::quitting() {
        let key = tx.window_key();
        if let Some(child) = s.popouts.child(key) {
            child.focus();
            return rune::CloseResponse::Defer;
        }
        if context_menu::standard_open_in(s, key) || widget_menu_open(s, key) {
            send_escape(tx);
            return rune::CloseResponse::Defer;
        }
    }
    rune::CloseResponse::Close
}

/// Selecting another item in the same reader should bring that reader forward again.
fn host_name<'a>(s: &State, page: &'a str) -> &'a str {
    card_window::get(page).map_or(page, |card| card.geometry(s).0)
}

pub(super) fn show(s: &mut State, page: &str) {
    if let Some(host) = &s.popouts.panel
        && host.name == host_name(s, page)
    {
        // The next PR or letter can come from a different widget, even if
        // the reader kind (and therefore s.panel) did not change.
        s.popouts.observed = None;
        // A native child can still be hidden after its parent returns from the tray.
        if cfg!(target_os = "macos") && host.name == "settings" {
            host.window.show();
        }
        host.window.focus();
    }
    s.panel = Some(page.to_owned());
}

/// Restoring the main window is asynchronous. Its next poll can place the
/// card once native coordinates are available, even with an idle workbench.
pub(crate) fn request_settings(s: &mut State) {
    // Raising an open workbench preserves activation for the card. Sending a
    // second asynchronous Open here could cover it after the first frame.
    if let Some(main) = crate::desktop::main_window() {
        main.raise();
    } else {
        crate::desktop::return_to_window();
    }
    s.popouts.settings_on_main = Some(std::time::Instant::now());
}

/// Keep the user's card size, but open over the restored workbench even
/// when Settings last lived on another display or is already open.
fn desktop_settings(s: &mut State) {
    if let Some(main) = crate::desktop::main_placement() {
        let previous = s.popouts.panel.as_ref().filter(|h| h.name == "settings");
        let frame = previous
            .and_then(|h| h.window.placement())
            .or_else(|| s.popouts.frames.get("settings").copied());
        if let Some(frame) = frame.filter(|f| !f.minimized && !f.maximized && !f.full_screen) {
            let size = frame.logical_content_size();
            let mut centred = centered_on(main, size);
            if let Some((origin, bounds)) = main.work_area {
                centred.position = fit(centred.position, centred.content_size, origin, bounds);
                centred.content_position = centred.position;
            }
            s.popouts.frames.insert("settings", centred);
            if let Some(host) = previous {
                host.window.set_position(centred.position);
            }
        }
    }
    panels::open(s, "settings", Some("/settings"));
    observe(s, None);
    s.popouts.main_in_front = false;
}

fn placed(s: &mut State, frame: rune::WindowPlacement, tx: &mut Tx) -> bool {
    if !frame.minimized
        && !frame.full_screen
        && !frame.maximized
        && let Some(host) = s.popouts.by_key(tx.window_key())
        && !host.full
        && let Cow::Borrowed(name) = host.name
    {
        s.popouts.frames.insert(name, frame);
    }
    // Sample native bounds only on focus or movement, never in the paint loop.
    if let Some(host) = s.popouts.by_key_mut(tx.window_key())
        && host.owner.is_none()
    {
        let overlap = overlaps_main(Some(frame), crate::desktop::main_placement());
        return std::mem::replace(&mut host.over_main, overlap) != overlap;
    }
    false
}

pub(crate) fn enter(s: &mut State, key: Option<&str>) {
    if let Some((owner, menu)) = &mut s.popouts.widget_menu
        && Some(owner.as_str()) == key
    {
        if let Some(page) = &mut s.panel {
            std::mem::swap(page, menu);
        } else {
            // The card was done between two turns. Only the menu stays.
            s.panel = Some(std::mem::take(menu));
            s.popouts.widget_menu = None;
            s.popouts.panel = None;
        }
    }
}

fn menu_turn(s: &State, key: &str) -> bool {
    if s.popouts.menu_owner(key) {
        // The menu is still open, or just closed. A real navigation wins. What a menu of the
        // rail asks leaves the card where it is.
        let asks = s.panel.is_none()
            && (island_dock::dialog_size(s).is_some() || mail::widget_question(s).is_some());
        return (asks || panel(s).is_none()) && s.popouts.observed_stage == s.stage.open;
    }
    let widget = Some(key).filter(|key| *key != "main");
    // A dialog in its own window is no card. It has no page that a menu could stand beside.
    s.popouts.panel().is_some()
        && (s.popouts.observed.as_deref())
            .is_some_and(|page| !needs_window(s, &s.popouts.panel, Some(page)))
        && widget_menu_open(s, widget)
        && widget.is_none_or(|key| s.island_dock.by_key(key).is_some())
}

pub(crate) fn leave(s: &mut State, key: Option<&str>) {
    if let Some(key) = key
        && menu_turn(s, key)
    {
        // On the first press the action has already set s.panel to the menu.
        // Later turns swap the same two strings, including when Escape clears it.
        let held = s
            .popouts
            .widget_menu
            .take()
            .filter(|(owner, _)| owner == key)
            .or_else(|| Some((key.to_owned(), s.popouts.observed.clone()?)));
        if let Some((owner, page)) = held {
            s.popouts.widget_menu = s.panel.replace(page).map(|menu| (owner, menu));
            return;
        }
    }
    observe(s, key);
}

/// Remember the origin of a navigation change, including controls that do not
/// receive a Tx. Rune can poll within an input turn, before its leave hook.
fn observe(s: &mut State, key: Option<&str>) {
    let key = key.filter(|key| *key != "main");
    let dialog = prompt(s).map(|p| p.name);
    if s.popouts.observed != s.panel
        || s.popouts.observed_stage != s.stage.open
        || s.popouts.observed_prompt != dialog
    {
        s.popouts.widget_menu = None;
        s.popouts.observed.clone_from(&s.panel);
        s.popouts.observed_stage = s.stage.open;
        s.popouts.observed_prompt = dialog;
        s.popouts.source = key.map(String::from);
    }
}

/// Whether this menu is open, also while the card beside it has the shared slot.
pub(crate) fn menu_open(s: &State, menu: &str) -> bool {
    let aside = s.popouts.widget_menu.as_ref();
    s.panel.as_deref() == Some(menu) || aside.is_some_and(|(_, name)| name == menu)
}

/// Ends this menu if it is open, also while the card beside it has the shared slot.
pub(crate) fn end_menu(s: &mut State, menu: &str) {
    if menu_open(s, menu) {
        if s.panel.as_deref() == Some(menu) {
            s.panel = None;
        } else {
            s.popouts.widget_menu = None;
        }
        s.menu_at = None;
    }
}

pub(super) fn menu_pane(s: &State) -> Option<&str> {
    match s.panel.as_deref() {
        Some(island_dock::MENU) => island_dock::menu_widget(s),
        Some(connector_widget::MENU | connector_widget::TEAM_MENU) => {
            connector_widget::menu_widget(s)
        }
        Some("bot-menu")
            if s.bot_menu.bot.as_deref().is_some_and(|id| {
                s.bots
                    .iter()
                    .any(|b| b["id"] == id && sidebar::listed_room(b))
            }) =>
        {
            Some(island_dock::COLLAB)
        }
        Some("bot-menu" | "bot-add") => Some(island_dock::BOT),
        Some(space::ADD | space::CRUMBS | space::MENU | space::BATCH_MOVE) => Some(space::BOOKMARK),
        Some(mail::FOLDERS_MENU) => s.mail.current.as_deref(),
        Some(context_menu::PANEL) => match &s.context_menu {
            Some(
                context_menu::Target::Mail { island, .. }
                | context_menu::Target::MailFolder { island, .. },
            ) => Some(island.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// Keep a widget's modal on its source surface while an independent card is open.
pub(super) fn widget_questions(
    s: &State,
    k: &rune_kit::Kit,
    key: Option<&str>,
    size: [f32; 2],
    reduced: bool,
) -> Vec<El> {
    if !card_apart(s) {
        return Vec::new();
    }
    let owner = |id| island_dock::menu_window(s, id);
    if let Some((id, from_header)) = mail::widget_question(s) {
        let source = if from_header { owner(id) } else { None };
        return if source == key {
            mail::confirm_layer(s, k, size, reduced)
        } else {
            Vec::new()
        };
    }
    if island_dock::menu_widget(s).and_then(owner) == key {
        return island_dock::popup(s, k, size[0], size[1])
            .into_iter()
            .collect();
    }
    Vec::new()
}

pub(super) fn owns_menu(s: &State, key: Option<&str>) -> bool {
    if let Some(menu) = s.hooks.navigation().page_menu(s) {
        return if menu.titlebar {
            key.is_none()
        } else {
            s.popouts.top().map(WindowHandle::key) == key
        };
    }
    // Two different widgets can open the same menu in successive input turns.
    // Its control is authoritative even when the panel name has not changed.
    if s.panel.as_deref() == Some(island_dock::MENU) && island_dock::menu_widget(s).is_none() {
        return key.is_none();
    }
    if let Some(id) = menu_pane(s) {
        return island_dock::menu_window(s, id) == key;
    }
    if s.popouts.observed == s.panel
        && let Some(source) = s.popouts.source.as_deref()
        && (s.popouts.by_key(Some(source)).is_some() || s.island_dock.by_key(source).is_some())
    {
        return Some(source) == key;
    }
    key.is_none()
}

/// Some dialogs (including those launched directly by a widget) have no panel.
/// Reuse their existing state, content and cancellation rules in the same panel slot.
struct Prompt {
    name: &'static str,
    size: [f32; 2],
    dismiss: fn(&mut State),
}

fn prompt(s: &State) -> Option<Prompt> {
    if update::news_visible(s)
        && (s.fixture || crate::desktop::window_open() || s.popouts.has_panel())
    {
        return Some(Prompt {
            name: "release-notes",
            size: [520., 600.],
            dismiss: |s| {
                update::close_news(s);
            },
        });
    }
    if s.panel.is_some() {
        return None;
    }
    let ((name, size), dismiss): (_, fn(&mut State)) = if super::content::pending_link(s).is_some()
    {
        (("content-link", [400., 220.]), super::content::dismiss_link)
    } else if let Some(dialog) = island_dock::dialog_size(s) {
        (dialog, island_dock::dismiss)
    } else if space::confirming_delete(s) {
        (("space-delete", [400., 220.]), space::dismiss_delete)
    } else if s.mail.confirming() {
        (("mail-confirm", [400., 220.]), mail::dismiss_confirm)
    } else {
        (bot_details::side_dialog(s)?, bot_details::dismiss_dialog)
    };
    Some(Prompt {
        name,
        size,
        dismiss,
    })
}

pub(super) fn in_prompt(s: &State) -> bool {
    s.popouts.width.get().is_some() && prompt(s).is_some()
}

pub(super) fn has_sheet(s: &State) -> bool {
    panel(s).is_some()
}

/// Whether the open page is a card in its own window. A dialog of the rail is then drawn in the
/// workbench, as taking the card's place would lose what was typed there.
pub(super) fn card_apart(s: &State) -> bool {
    s.popouts.has_panel() && sheet_panel(s).is_some()
}

/// Whether a card or a menu is drawn over the workbench. A card in its own window is not.
pub(super) fn covers_main(s: &State) -> bool {
    (s.panel.is_some() && !card_apart(s)) || (s.stage.open.is_some() && !s.popouts.has_stage())
}

fn panel(s: &State) -> Option<&str> {
    prompt(s)
        .map(|dialog| dialog.name)
        .or_else(|| sheet_panel(s))
}

/// Both inline and native cards keep the reader beneath its menu. A missing
/// menu trigger must never turn the menu into a freestanding dialog.
pub(super) fn sheet_panel(s: &State) -> Option<&str> {
    sheet(s, s.panel.as_deref()?)
}

/// The card shown while `panel` is open. A menu has none of its own.
pub(super) fn sheet<'a>(s: &'a State, panel: &'a str) -> Option<&'a str> {
    match panel {
        context_menu::PANEL | connector_widget::pull::BOT_MENU => s.menu_over.as_deref(),
        "bot-menu" if !s.bot_menu.deleting => None,
        "message-tools" if !s.message_menu.as_ref().is_some_and(|m| m.confirm_delete) => None,
        "bot-add"
        | sidebar::OWNER_MENU
        | "composer-tools"
        | super::repositories::PICKER
        | "composer-model"
        | super::bot_details::APPROVAL_MENU
        | conversation::THREAD_MENU
        | conversation::MORE_MENU
        | conversation::SEND_MENU
        | island_dock::MENU
        | space::MENU
        | space::ADD
        | space::CRUMBS
        | space::BATCH_MOVE
        | mail::FOLDERS_MENU
        | connector_widget::MENU
        | connector_widget::TEAM_MENU => None,
        page => Some(page),
    }
}

fn stage_name(s: &State) -> Option<&'static str> {
    let page = s.stage.open?;
    stage::available(s).then_some(if page == stage::MARKET {
        stage::MARKET_CARD
    } else {
        stage::CARD
    })
}

pub(crate) fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    if !cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    )) || rune::quitting()
        || (s.fixture && rune::tooling::is_headless())
    {
        return false;
    }
    if !crate::controller::workbench_visible(s) {
        let had = s.popouts.top().is_some();
        s.popouts = Cards::default();
        return had;
    }
    if tx.window_key().is_some_and(|key| menu_turn(s, key)) {
        return false;
    }
    // Native restore can outlive the menu that requested it. Keep the idle
    // workbench awake briefly, and never replay a failed restore much later.
    let settings = match s.popouts.settings_on_main.take() {
        Some(start) if start.elapsed() < std::time::Duration::from_secs(3) => {
            if s.fixture || crate::desktop::window_open() {
                desktop_settings(s);
                true
            } else {
                s.popouts.settings_on_main = Some(start);
                tx.wake_after(std::time::Duration::from_millis(32));
                false
            }
        }
        _ => false,
    };
    observe(s, tx.window_key());
    let mut changed = if !crate::desktop::shown() || s.island_dock.has_pending_window_work() {
        super::island_dock::poll_windows(s, tx)
    } else {
        false
    };
    changed |= settings;
    let stage = stage_name(s);
    if needs_window(s, &s.popouts.stage, stage) {
        s.popouts.stage = stage.map(|page| open(s, true, page, tx));
        changed = true;
    }
    let page = panel(s);
    let fullscreen = page
        .and_then(card_window::get)
        .is_some_and(|card| card.fullscreen);
    let new_opener = s.popouts.panel.as_ref().is_some_and(|host| {
        s.popouts.source.as_deref().is_some_and(|source| {
            s.island_dock.by_key(source).is_some()
                && host
                    .owner
                    .as_ref()
                    .is_none_or(|owner| owner.key() != source)
        })
    });
    if new_opener
        || (settings && s.popouts.panel.as_ref().is_some_and(|h| h.owner.is_some()))
        || needs_window(s, &s.popouts.panel, page)
    {
        s.popouts.panel = page.map(|page| open(s, false, page, tx));
        changed = true;
    }
    if settings && let Some(host) = &s.popouts.panel {
        tx.focus_window(host.window.key().to_owned());
    }
    if let Some(host) = &mut s.popouts.panel
        && fullscreen
        && host.full != s.card_full
    {
        host.full = s.card_full;
        host.window.zoom();
    }
    if changed && s.popouts.top().is_none() && !s.fixture && !crate::desktop::shown() {
        connector_widget::trim_for_background(s);
    }
    changed
}

fn needs_window(s: &State, slot: &Option<Host>, page: Option<&str>) -> bool {
    slot.as_ref().map(|h| h.name.as_ref()) != page.map(|p| host_name(s, p))
}

fn centered_on(anchor: rune::WindowPlacement, size: (f32, f32)) -> rune::WindowPlacement {
    let scale = anchor.scale;
    let content_size = (
        (f64::from(size.0) * scale).round() as u32,
        (f64::from(size.1) * scale).round() as u32,
    );
    let center = |start: i32, outer: u32, inner: u32| {
        start.saturating_add(((i64::from(outer) - i64::from(inner)) / 2) as i32)
    };
    let position = (
        center(
            anchor.content_position.0,
            anchor.content_size.0,
            content_size.0,
        ),
        center(
            anchor.content_position.1,
            anchor.content_size.1,
            content_size.1,
        ),
    );
    rune::WindowPlacement {
        position,
        content_position: position,
        content_size,
        scale,
        ..Default::default()
    }
}

fn open(s: &State, stage_slot: bool, page: &str, tx: &mut Tx) -> Host {
    let card = card_window::get(page);
    let base = card.map(|card| card.geometry(s));
    let name = base.map_or(page, |(name, _)| name);
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("card-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let zoom = crate::theme::zoom(s);
    let [w, h] = base
        .map(|(_, size)| size)
        .or_else(|| prompt(s).map(|d| d.size))
        .unwrap_or_else(|| {
            let k = crate::theme::with_system(s, false);
            let (w, h, _, _) = super::sheet_rect(s, &k, page, [1180., 800.], false);
            [w, if page == "search" { h.max(500.) } else { h }]
        });
    let [mw, mh] = if let Some(card) = card {
        card.min
    } else if page == "bot-avatar" {
        [w.min(360.), super::bot_avatar::MEME_HEIGHT]
    } else {
        [w.min(360.), h.min(240.)]
    };
    let title = if stage_slot {
        stage::title(s)
    } else if prompt(s).is_some() {
        "Genmubot".to_owned()
    } else {
        super::sheet_title(s, page)
    };
    let primary = crate::desktop::main_window();
    // Any window can poll first. Prefer the input origin over the polling window.
    let origin = s.popouts.source.as_deref();
    let widget = origin.and_then(|k| s.island_dock.by_key(k));
    let previous = s.popouts.by_key(origin);
    let owner = widget.or_else(|| {
        let host = previous?;
        if !stage_slot && live(&s.popouts.stage).is_some_and(|w| Some(w.key()) == origin) {
            Some(&host.window)
        } else {
            host.owner.as_ref().filter(|w| !w.is_closed())
        }
    });
    let source = widget
        .or_else(|| previous.map(|h| &h.window))
        .or(primary.as_ref());
    let anchor = source.and_then(WindowHandle::placement);
    let area = source
        .and_then(WindowHandle::display)
        .map(|d| d.work_area());
    let (xmax, ymax) = match (anchor, area) {
        (Some(a), Some((_, (width, height)))) => (
            width as f32 / a.scale as f32,
            height as f32 / a.scale as f32,
        ),
        _ => (f32::INFINITY, f32::INFINITY),
    };
    let saved = base.and_then(|(key, _)| s.popouts.frames.get(key));
    let (w, h) = saved
        .map(|frame| frame.logical_content_size())
        .unwrap_or_else(|| {
            let width = if matches!(name, "settings" | "bot-settings") {
                w.max(880.)
            } else {
                w
            };
            (width * zoom, h * zoom)
        });
    let size = (w.min(xmax), h.min(ymax));
    let mut options = frameless().min_size(((mw * zoom).min(size.0), (mh * zoom).min(size.1)));
    // Restoring an AppKit window can finish after the new card has focus.
    // Keep Settings above its own workbench without pinning it above other apps.
    let parent = owner.or_else(|| {
        primary
            .as_ref()
            .filter(|_| cfg!(target_os = "macos") && name == "settings")
    });
    if let Some(parent) = parent {
        options = options.transient_for(parent.clone());
    }
    let mut spec = shared_window(key, title, size, view)
        .options(options)
        .compositor(crate::liquid::Liquid::default())
        .centered()
        .on_placement(placed)
        .on_close_request(close_request)
        .on_open_failed(|s, _, tx| {
            // Keep the workbench hidden. The origin offers a retry without
            // resubmitting the action or discarding a draft.
            if let Some(owner) = s
                .popouts
                .by_key(tx.window_key())
                .and_then(|h| h.owner.as_ref())
            {
                owner.focus();
            }
        });
    let mut frame = None;
    if let Some(anchor) = anchor {
        let mut placement = centered_on(anchor, size);
        let (pos, content_size, scale) =
            (placement.position, placement.content_size, placement.scale);
        let position = area.map_or(pos, |(origin, bounds)| {
            let saved = saved.filter(|f| {
                widget.is_none()
                    && (f.scale - scale).abs() < 0.001
                    && fit(f.position, (1, 1), origin, bounds) == f.position
            });
            fit(
                saved.map_or(pos, |f| f.position),
                content_size,
                origin,
                bounds,
            )
        });
        placement.position = position;
        placement.content_position = position;
        frame = Some(placement);
        spec = spec.window_placement(placement);
    }
    Host {
        // Keep the original size key even when the next page has a different width.
        name: base.map_or_else(
            || Cow::Owned(page.to_owned()),
            |(key, _)| Cow::Borrowed(key),
        ),
        window: tx.open_shared_window(spec),
        owner: owner.cloned(),
        full: false,
        over_main: overlaps_main(frame, crate::desktop::main_placement()),
    }
}

/// A failed OS window has a closed handle but still owns its navigation slot.
/// Only the opener can retry it. Primary-window failures render inline as usual.
pub(super) fn retry_layer(s: &State, k: &rune_kit::Kit, key: Option<&str>) -> Option<El> {
    use crate::theme::{Button, tr};
    let host = s.popouts.child_host(key).filter(|h| h.window.is_closed())?;
    let stage_slot = s
        .popouts
        .stage
        .as_ref()
        .is_some_and(|h| h.window.key() == host.window.key());
    let retry = Button::new(tr("重试"))
        .compact()
        .on_press(move |s: &mut State| {
            let slot = if stage_slot {
                &mut s.popouts.stage
            } else {
                &mut s.popouts.panel
            };
            if slot.as_ref().is_some_and(|h| h.window.is_closed()) {
                s.popouts.source = slot
                    .take()
                    .and_then(|h| h.owner.as_ref().map(|w| w.key().to_owned()));
            }
        })
        .build(k)
        .key("card-retry");
    Some(
        super::parts::toast_toned(
            k,
            "card-load-error",
            &tr("加载失败"),
            true,
            Some(retry),
            move |s| {
                if stage_slot {
                    stage::close(s);
                } else {
                    dismiss_panel(s);
                }
            },
        )
        .pin(Some(8.), None, Some(8.), Some(10.)),
    )
}

fn send_escape(tx: &mut Tx) {
    tx.send_key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: Default::default(),
    });
}

fn close_request(s: &mut State, tx: &mut Tx) -> rune::CloseResponse {
    if rune::quitting() || s.popouts.by_key(tx.window_key()).is_none() {
        return rune::CloseResponse::Close;
    }
    if let Some(child) = s.popouts.child(tx.window_key()) {
        child.focus();
    } else if !s.popouts.has_panel()
        && stage::shows(s, stage::MARKET)
        && s.panel.is_none()
        && !context_menu::standard_open_in(s, tx.window_key())
        && super::panels::connections::has_detail(s)
    {
        // An app detail is a page, not a dialog. Native close leaves the
        // market; a pending confirmation still takes precedence.
        if !panels::step_back(s) {
            stage::close(s);
        }
    } else if s
        .popouts
        .top()
        .is_some_and(|w| Some(w.key()) == tx.window_key())
    {
        // Let Rune's modal scope and the focused control dismiss the innermost
        // question first, including a busy dialog which may veto dismissal.
        send_escape(tx);
    } else {
        dismiss(s, tx);
    }
    rune::CloseResponse::Defer
}

fn dismiss(s: &mut State, tx: &mut Tx) {
    if live(&s.popouts.stage).is_some_and(|w| Some(w.key()) == tx.window_key()) {
        stage::close(s);
    } else if s
        .popouts
        .panel()
        .is_some_and(|w| Some(w.key()) == tx.window_key())
    {
        dismiss_panel(s);
    }
}

fn dismiss_panel(s: &mut State) {
    if let Some(dialog) = prompt(s) {
        (dialog.dismiss)(s);
    } else {
        super::dismiss_sheet(s);
    }
}

fn escape(s: &mut State, tx: &mut Tx) {
    if super::has_active_preedit(s) {
        return;
    }
    if let Some(child) = s.popouts.child(tx.window_key()) {
        child.focus();
        return;
    }
    if !s
        .popouts
        .top()
        .is_some_and(|w| Some(w.key()) == tx.window_key())
    {
        return;
    }
    let event = rune::KeyEvent {
        key: rune::Key::Escape,
        mods: Default::default(),
    };
    if (s.popouts.has_panel() && s.panel.is_none()) || !super::window_key(s, &event, tx) {
        dismiss(s, tx);
    }
}

/// A question's window opens at one size. Large text, a long name or an error that comes later
/// would push the keys out of it, so it grows with its words like the card in the app. The
/// settings window grows the same way for a pay page.
pub(super) fn grow_to(s: &State, body: El, [w, h]: [f32; 2], need: f32) -> El {
    let zoom = crate::theme::zoom(s);
    // As tall as the words need, so its layout changes when they do.
    let ruler = el().key("grows").absolute(0., 0.).size(0., need);
    body.child(ruler.on_layout_tx(move |_: &mut State, _, tx| {
        if need > h + 1.0 {
            tx.resize_window_instant((w * zoom, need * zoom));
        }
        tx.live_only();
    }))
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let key = cx.window_key();
    let Some(host) = s.popouts.by_key(key) else {
        return el();
    };
    let is_stage = live(&s.popouts.stage).is_some_and(|w| Some(w.key()) == key);
    let Some(page) = (if is_stage { stage_name(s) } else { panel(s) }) else {
        return el();
    };
    if host_name(s, page) != host.name {
        return el();
    }
    let (width, height) = cx.window_size();
    let zoom = crate::theme::zoom(s);
    let size = [width / zoom, height / zoom];
    let [w, h] = size;
    crate::theme::observe(s, cx);
    let k = crate::theme::with_system(s, cx.system_dark());
    let _ask_cat = super::notice::scope_ask_cat(sidebar::can_ask_cat(s));
    super::lens::begin(s, key);
    panels::begin_reply_models();
    crate::art::sharpness(s, cx.env().scale * zoom);
    s.popouts.width.set(Some(w));
    let standalone_prompt = !is_stage && in_prompt(s);
    let body = if is_stage {
        s.stage.card.set([0., 0., w, h]);
        stage::page(s, &k, false).unwrap_or_else(el)
    } else if standalone_prompt {
        el().absolute(0., 0.)
    } else {
        let body = super::sheet_body(s, &k, page, w, w, false);
        if matches!(page, "bot-menu" | conversation::CLOSE_THREAD_PANEL) {
            let (_, need, ..) = super::sheet_rect(s, &k, page, [1180., 800.], false);
            grow_to(s, body, size, need)
        } else if s.hooks.navigation().account_pay_open(s) {
            grow_to(s, body, size, card_window::PAY_HEIGHT)
        } else {
            body
        }
    };
    let body = if s.popouts.child(key).is_some() {
        body.inert()
    } else {
        body
    };
    let canvas = col()
        .key("card-canvas")
        .absolute(0., 0.)
        .size(w, h)
        .origin(0., 0.)
        .scale(zoom);
    // A prompt is a single sheet. Painting a miniature workspace underneath it
    // would repeat the wallpaper and the corner lights behind its controls.
    let canvas = if standalone_prompt && crate::theme::uses_glass(s) {
        canvas
            .fill(crate::theme::sheet(s, &k))
            .child(crate::theme::page_probe(s).key("page"))
    } else {
        crate::theme::desktop_canvas(canvas, s, &k, size)
    }
    .radius(crate::theme::corner(s, 5))
    .clip_rounded(crate::theme::corner(s, 5));
    // Move only client-painted content. Native readers must stay aligned
    // with their host, and a standalone prompt has its own entrance.
    let body = body.w_full().h_full().window_drag();
    let body = if standalone_prompt || card_window::get(page).is_some_and(|card| card.pinned) {
        body
    } else {
        body.sequence(super::motion::page_arrival())
    };
    let mut canvas = canvas.child(body);
    if s.popouts.child(key).is_some() {
        canvas = canvas.child(panels::modal_shade(s, &k, Some("child-shade"), size));
    }
    let menu = owns_menu(s, key)
        .then(|| super::menu_layer(s, &k, size, zoom, [0., 0.], cx, false))
        .flatten();
    if s.popouts.top().is_some_and(|win| Some(win.key()) == key)
        && s.popouts.child_host(key).is_none()
    {
        canvas = super::sheet_layers(canvas, s, &k, size, menu, cx.is_reduced_motion());
        if s.selection.is_some() {
            canvas = canvas.children(super::selection_bar::layer(
                s,
                &k,
                size,
                &cx.selection_rects(),
            ));
        }
    } else {
        canvas = canvas.children(menu);
    }
    canvas = canvas.children(retry_layer(s, &k, key));
    canvas = canvas.children(super::lens::glass(s, &k, [0., 0.], zoom));
    canvas = canvas.children(context_menu::text_layer(s, &k, size, zoom, [0., 0.], key));
    canvas = canvas.children(super::icon_key::name_layer(
        s,
        &k,
        size,
        zoom,
        [0., 0.],
        key,
    ));
    s.popouts.width.set(None);
    resizable(
        el().key("card-window")
            .on_escape(escape)
            .w_full()
            .h_full()
            .on_selection_change(|s: &mut State, change, _| super::selection_bar::heard(s, change))
            .on_window_focus(|s: &mut State, focused, _| {
                if !focused {
                    s.selection = None
                }
            })
            .child(canvas),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::hooks::*;
    use rune::{App, AppSpec, Env, Key, KeyEvent, Runtime};

    #[test]
    fn settings_center_uses_the_restored_content_and_its_display_scale() {
        for scale in [1., 1.25, 2.] {
            let main = rune::WindowPlacement {
                position: (-1730, 24),
                content_position: (-1724, 54),
                content_size: (1500, 930),
                scale,
                ..Default::default()
            };
            let card = centered_on(main, (732., 490.));
            for (origin, span, at, size) in [
                (-1724, 1500, card.position.0, card.content_size.0),
                (54, 930, card.position.1, card.content_size.1),
            ] {
                assert!((2 * origin + span - (2 * at + size as i32)).abs() <= 1);
            }
        }
    }

    fn runtime(setup: fn(&mut State)) -> Runtime<State> {
        let size = (1180., 800.);
        let mut spec = AppSpec::new(
            "Main",
            size,
            || State {
                fixture: true,
                ready: true,
                ..Default::default()
            },
            crate::view::view,
        );
        spec.poll = Some(poll);
        let mut rt = App::new(spec)
            .in_window_popup_menus(true)
            .turn_scope_with_key(enter, leave)
            .headless_runtime(size, Env::new(false, 1.));
        rt.frame(0.);
        rt.update(|s, _| setup(s));
        rt.frame(0.);
        rt
    }

    #[test]
    fn bot_deletion_starts_on_cancel_not_on_the_file_toggle() {
        let mut rt = runtime(|s| {
            s.bots = vec![serde_json::json!({"id":"two","name":"Two"})];
            crate::view::bot_menu::open(s, "two");
            s.bot_menu.deleting = true;
        });
        let window = check(&mut rt, "bot-delete-cancel");
        rt.with_window(&window, |w| {
            w.window_focus(true);
            w.frame(0.);
            let focus = w.elements().into_iter().find(|e| e.focused);
            assert_eq!(
                focus.and_then(|e| e.key).as_deref(),
                Some("bot-delete-cancel")
            );
            w.key(KeyEvent::from(Key::Text(" ".into())));
            w.frame(0.);
            assert!(!w.state.bot_menu.delete_files);
        })
        .unwrap();
    }

    fn native_close(rt: &mut Runtime<State>, key: &str) {
        rt.request_close_window(key);
        rt.with_window(key, |w| w.frame(0.)).unwrap();
    }

    fn escape(rt: &mut Runtime<State>) {
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        rt.frame(0.);
    }

    fn check(rt: &mut Runtime<State>, element: &str) -> String {
        let key = rt
            .state
            .popouts
            .top()
            .unwrap_or_else(|| panic!("no card host for {element}"))
            .key()
            .to_owned();
        assert!(rt.find(element).is_none(), "duplicate {element}");
        rt.with_window(&key, |w| {
            w.frame(0.);
            w.settle_all();
            w.frame(0.);
            assert!(
                w.find(element).is_some(),
                "missing {element} in {key} panel={:?} stage={:?} {:?}",
                w.state.panel,
                w.state.stage.open,
                w.elements()
                    .into_iter()
                    .filter_map(|e| e.key)
                    .take(10)
                    .collect::<Vec<_>>()
            );
            assert!(w.find("modal-shade").is_none());
        })
        .unwrap();
        key
    }

    #[test]
    fn a_held_settings_tab_lifts_only_in_its_window_and_can_slide_to_another_tab() {
        for (mode, size) in ["flow", "solid", "clay"]
            .into_iter()
            .flat_map(|mode| [80., 100., 130.].map(|size| (mode, size)))
        {
            let mut rt = runtime(|s| {
                fixtures::settings(s);
                s.panel = Some("appearance".into());
            });
            rt.update(|s, _| {
                s.glass_mode = mode.into();
                s.ui_size = size;
            });
            let key = check(&mut rt, "settings-modal");
            rt.with_window(&key, |w| {
                // Keep the detail pane visible even at the largest interface size.
                w.set_viewport((1180., 800.), 1.);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let (x, y) = w.find("glass-mode-flow").unwrap();
                w.pointer_down(x, y);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let (r, _) = w.presented("tab-lens").expect("lifted tab in settings");
                assert!((r[0] + r[2] * 0.5 - x).abs() < 2., "{mode} at {size}%");
                assert!((r[1] + r[3] * 0.5 - y).abs() < 2., "{mode} at {size}%");
                assert!(r[3] > w.presented("glass-mode-flow").unwrap().0[3]);
                assert!(w.find("selection-glass-material").is_none());
            })
            .unwrap();
            rt.frame(0.);
            assert!(rt.presented("tab-lens").is_none());
            rt.with_window(&key, |w| {
                let (x, y) = w.find("glass-mode-solid").unwrap();
                w.pointer_move(x, y);
                w.frame(0.);
                assert_eq!(w.state.glass_mode, mode);
                w.pointer_up(x, y);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                assert_eq!(w.state.glass_mode, "solid");
                assert!(w.presented("tab-lens").is_none());
                assert!(w.presented("selection-glass-material").is_some());
            })
            .unwrap();
        }
    }

    #[test]
    fn a_vertical_page_drag_tracks_the_detached_column_and_only_commits_on_release() {
        for (mode, size) in [("flow", 80.), ("solid", 100.), ("clay", 130.)] {
            let mut rt = runtime(|s| {
                fixtures::settings(s);
                s.panel = Some("settings".into());
            });
            rt.update(|s, _| {
                s.glass_mode = mode.into();
                s.ui_size = size;
            });
            let key = check(&mut rt, "settings-modal");
            rt.with_window(&key, |w| {
                w.set_viewport((1180., 800.), 1.);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let (x, y) = w.find("settings-settings").unwrap();
                let (px, py) = w.find("settings-appearance").unwrap();
                w.pointer_down(x, y);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let (r, _) = w.presented("tab-lens").expect("lifted page");
                assert!((r[0] + r[2] * 0.5 - x).abs() < 2.);
                assert!((r[1] + r[3] * 0.5 - y).abs() < 2.);
                assert!(r[3] > w.presented("settings-settings").unwrap().0[3]);
                assert!(w.find("selection-nav-settings").is_none());
                // Even a pause exactly between pages keeps the same lens.
                w.pointer_move(x, (y + py) * 0.5);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                assert_eq!(w.presented("tab-lens").unwrap().0, r);
                assert!(w.presented("selection-nav-settings").is_none());
                w.pointer_move(px, py);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let (r, _) = w.presented("tab-lens").expect("next page");
                assert!((r[1] + r[3] * 0.5 - py).abs() < 2.);
                assert_eq!(w.state.panel.as_deref(), Some("settings"));
            })
            .unwrap();
            rt.frame(0.);
            assert!(rt.presented("tab-lens").is_none());
            rt.with_window(&key, |w| {
                let (x, y) = w.find("settings-appearance").unwrap();
                w.pointer_up(x, y);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                assert_eq!(w.state.panel.as_deref(), Some("appearance"));
                assert!(w.presented("tab-lens").is_none());
                assert!(w.find("selection-nav-settings").is_some());
                // Releasing over a different control must not navigate or toggle it.
                let mode = w.state.glass_mode.clone();
                let (x, y) = w.find("settings-settings").unwrap();
                let (off_x, off_y) = w.find("glass-mode-solid").unwrap();
                w.pointer_down(x, y);
                w.pointer_move(off_x, off_y);
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                assert!(w.presented("tab-lens").is_none());
                assert!(w.presented("selection-nav-settings").is_none());
                w.pointer_up(off_x, off_y);
                w.frame(0.);
                assert_eq!(w.state.panel.as_deref(), Some("appearance"));
                assert_eq!(w.state.glass_mode, mode);
                assert!(w.state.lens.is_none());
                assert!(w.presented("selection-nav-settings").is_some());
            })
            .unwrap();
        }
    }

    #[test]
    fn desktop_cards_arrive_once_and_settings_switches_only_the_content() {
        for reduced in [false, true] {
            let mut rt = runtime(|s| {
                fixtures::settings(s);
                s.panel = Some("settings".into());
            });
            let key = rt.state.popouts.top().unwrap().key().to_owned();
            rt.with_window(&key, |w| {
                w.set_system_reduced_motion(reduced);
                w.frame(0.);
                w.frame(0.04);
                let (opening, opacity) = w.presented("settings-modal").unwrap();
                w.frame(0.20);
                let (sheet, _) = w.presented("settings-modal").unwrap();
                let nav = w.presented("settings-navigation").unwrap();
                let page = w.presented("settings-page-settings").unwrap().0;
                let (x, y) = w.find("settings-appearance").unwrap();
                w.pointer_down(x, y);
                w.pointer_up(x, y);
                w.frame(0.);
                w.frame(0.04);
                let (switching, ink) = w.presented("settings-page-appearance").unwrap();
                assert_eq!(ink, 1.);
                assert_eq!(w.presented("settings-navigation").unwrap(), nav);
                assert!(w.find("settings-page-settings").is_none());
                assert_eq!(switching[1] > page[1], !reduced, "{switching:?} {page:?}");
                assert_eq!(opacity, 1.);
                assert_eq!(opening[1] > sheet[1], !reduced, "{opening:?} {sheet:?}");
                w.settle_all();
                w.frame(0.);
                assert_eq!(w.presented("settings-modal").unwrap().0, sheet);
                assert_eq!(w.presented("settings-page-appearance").unwrap().0, page);
            })
            .unwrap();
        }
    }

    #[test]
    fn desktop_settings_return_to_the_workbench_and_reuse_the_card() {
        let mut rt = runtime(|s| {
            fixtures::settings(s);
            s.panel = None;
        });
        rt.window_focus(false);
        rt.update(|s, _| {
            main_focused(s);
            request_settings(s);
        });
        rt.frame(0.);
        let key = check(&mut rt, "settings-navigation");
        assert!(rt.find("popout-shade").is_some());
        rt.update(|s, _| {
            main_focused(s);
            request_settings(s);
        });
        rt.frame(0.);
        assert_eq!(check(&mut rt, "settings-navigation"), key);
        assert!(rt.find("popout-shade").is_some());
    }

    #[test]
    fn detached_cards_only_soften_their_own_background() {
        let mut rt = runtime(|s| {
            fixtures::settings(s);
            s.panel = Some("settings".into());
        });
        let key = check(&mut rt, "settings-navigation");
        rt.window_focus(false);
        rt.with_window(&key, |w| {
            w.window_focus(true);
            w.frame(0.);
        })
        .unwrap();
        rt.frame(0.);
        assert!(rt.find("popout-shade").is_some());
        rt.window_focus(true);
        rt.frame(0.);
        assert!(rt.find("popout-shade").is_none());
        // A click on the desktop or in another app leaves the card behind the workbench.
        // The app, not the scene, passes the workbench's own focus on.
        rt.update(|s, _| main_focused(s));
        rt.window_focus(false);
        rt.frame(0.);
        assert!(rt.find("popout-shade").is_none());
        let card_focus = |rt: &mut rune::Runtime<State>, on| {
            rt.with_window(&key, |w| {
                w.window_focus(on);
                w.frame(0.);
            })
            .unwrap();
            rt.frame(0.);
        };
        card_focus(&mut rt, false);
        card_focus(&mut rt, true);
        assert!(rt.find("popout-shade").is_some());
        // The card still lies over the workbench when the keyboard goes to another app.
        card_focus(&mut rt, false);
        assert!(rt.find("popout-shade").is_some());
        rt.with_window(&key, escape).unwrap();
        rt.frame(0.);
        assert!(rt.shared_window_keys().is_empty());
        assert!(rt.find("popout-shade").is_none());
    }

    #[test]
    fn release_notes_soften_the_workbench_before_any_click() {
        let mut rt = runtime(|s| {
            s.release_notes = Some((
                "1.0.0".into(),
                vec![serde_json::json!({"zh":"一","ja":"一","en":"One"})],
            ));
        });
        let key = check(&mut rt, "release-notes-close");
        // The updater starts the app behind whatever is in front: no window has the keyboard.
        rt.window_focus(false);
        rt.with_window(&key, |w| {
            w.window_focus(false);
            w.frame(0.);
        })
        .unwrap();
        rt.frame(0.);
        assert!(rt.find("popout-shade").is_some());
        rt.window_focus(true);
        rt.frame(0.);
        assert!(rt.find("popout-shade").is_some());
        rt.update(|s, _| s.release_notes = None);
        rt.frame(0.);
        rt.frame(0.);
        assert!(rt.find("popout-shade").is_none());
    }

    #[test]
    fn side_by_side_or_minimized_windows_leave_chat_clear() {
        let main = rune::WindowPlacement {
            content_position: (-1200, 0),
            content_size: (1200, 800),
            ..Default::default()
        };
        let mut card = rune::WindowPlacement {
            content_position: (0, 200),
            content_size: (900, 650),
            ..Default::default()
        };
        assert!(!overlaps_main(Some(card), Some(main)));
        card.content_position = (-400, 800);
        assert!(!overlaps_main(Some(card), Some(main)));
        card.content_position = (-400, 400);
        assert!(overlaps_main(Some(card), Some(main)));
        assert!(overlaps_main(Some(card), None));
        card.minimized = true;
        assert!(!overlaps_main(Some(card), Some(main)));
        assert!(!overlaps_main(Some(card), None));
        assert!(!overlaps_main(None, Some(card)));
    }

    #[test]
    fn settings_share_one_host_and_do_not_capture_escape_in_the_chat() {
        let mut rt = runtime(|s| {
            fixtures::settings(s);
            s.panel = Some("settings".into())
        });
        let key = check(&mut rt, "settings-navigation");
        escape(&mut rt);
        assert_eq!(rt.state.panel.as_deref(), Some("settings"));
        rt.update(|s, _| s.panel = Some("providers".into()));
        rt.frame(0.);
        assert_eq!(check(&mut rt, "settings-sheet"), key);
        assert_eq!(rt.shared_window_keys(), [key.as_str()]);
        rt.with_window(&key, escape).unwrap();
        rt.frame(0.);
        assert!(rt.state.panel.is_none());
        assert!(rt.shared_window_keys().is_empty());
    }

    #[test]
    fn a_menu_in_the_workbench_leaves_a_card_open_in_its_own_window() {
        fn settings(s: &mut State) {
            fixtures::shelf(s);
            s.panel = Some("appearance".into());
            s.glass_mode = "solid".into();
            s.edits
                .insert("custom-solid".into(), rune::TextEdit::new("#123456"));
        }
        for (setup, card) in [
            (settings as fn(&mut State), "theme-grid"),
            (
                |s| {
                    fixtures::shelf(s);
                    let pull = serde_json::json!({"repo": "example/studio", "number": 21});
                    connector_widget::pull::open(s, "fixture-github", &pull);
                },
                "pull-card",
            ),
        ] {
            let mut rt = runtime(setup);
            let window = check(&mut rt, card);
            let page = rt.state.panel.clone();
            for trigger in [
                "island-bookmark-fixture-mail",
                conversation::MORE_MENU,
                "composer-model",
            ] {
                let (x, y) = rt
                    .find(trigger)
                    .unwrap_or_else(|| panic!("missing {trigger} beside {card}"));
                if trigger.starts_with("island-") {
                    rt.secondary_down(x, y);
                    rt.secondary_up(x, y);
                } else {
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                }
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                assert!(rt.find("workbench-menu").is_some(), "{trigger}");
                assert_eq!(check(&mut rt, card), window, "{trigger}");
                rt.with_window(&window, |w| assert!(w.find("workbench-menu").is_none()))
                    .unwrap();
                escape(&mut rt);
                assert!(rt.find("workbench-menu").is_none(), "{trigger}");
                assert_eq!(rt.state.panel, page, "{trigger}");
                assert_eq!(check(&mut rt, card), window, "{trigger}");
            }
            // What a menu opens still takes the card's place.
            for (open, name) in [
                (
                    (|s| panels::open(s, "providers", None)) as fn(&mut State),
                    "settings",
                ),
                (|s| stage::open(s, stage::MARKET), stage::MARKET_CARD),
            ] {
                rt.update(|s, _| s.panel = Some(conversation::MORE_MENU.into()));
                rt.frame(0.);
                assert!(rt.find("workbench-menu").is_some(), "{name}");
                rt.update(|s, _| open(s));
                rt.frame(0.);
                assert!(rt.find("workbench-menu").is_none());
                assert_eq!(rt.shared_window_keys().len(), 1, "{name}");
                assert_eq!(
                    rt.state
                        .popouts
                        .panel
                        .as_ref()
                        .or(rt.state.popouts.stage.as_ref())
                        .map(|h| h.name.as_ref()),
                    Some(name)
                );
            }
        }
    }

    #[test]
    fn a_right_click_menu_opens_in_the_window_that_was_clicked() {
        let mut rt = runtime(|s| {
            fixtures::shelf(s);
            let file = serde_json::json!({"id": "sample", "bot_id": "fixture-main", "filename": "sample.csv"});
            s.messages
                .push(serde_json::json!({"id": "sample", "role": "file", "file": file}));
            let pull = serde_json::json!({"repo": "example/studio", "number": 21});
            connector_widget::pull::open(s, "fixture-github", &pull);
        });
        let card = check(&mut rt, "pull-card");
        fn right_click(rt: &mut Runtime<State>, key: &str) {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
            rt.frame(0.);
        }
        let menu = |rt: &mut Runtime<State>| {
            rt.frame(0.);
            let inside = rt.with_window(&card, |w| {
                w.frame(0.);
                w.find("workbench-menu").is_some()
            });
            (rt.find("workbench-menu").is_some(), inside.unwrap())
        };
        right_click(&mut rt, "file-card-sample");
        assert_eq!(menu(&mut rt), (true, false));
        escape(&mut rt);
        assert_eq!(menu(&mut rt), (false, false));
        rt.with_window(&card, |w| right_click(w, "pull-card-title"))
            .unwrap();
        assert_eq!(menu(&mut rt), (false, true));
        assert_eq!(rt.state.popouts.top().unwrap().key(), card);
    }

    #[test]
    fn a_menu_beside_a_card_still_receives_the_list_it_waits_for() {
        let mut rt = runtime(|s| {
            fixtures::shelf(s);
            s.boot = serde_json::json!({"connectors": [{"id": "github", "status": "connected"}]});
            s.panel = Some("settings".into());
        });
        let window = rt.state.popouts.top().unwrap().key().to_owned();
        rt.update(|s, _| crate::view::repositories::open_picker(s));
        rt.frame(0.);
        rt.update(|s, tx| {
            let Some(crate::model::Action::ReadRepositories(read)) = s.actions.pop() else {
                panic!("no repository read");
            };
            // Replies arrive between turns, with the card's page back in place.
            leave(s, tx.window_key());
            assert_eq!(s.panel.as_deref(), Some("settings"));
            let names = serde_json::json!([{"name": "example/studio"}]);
            assert!(crate::view::repositories::apply(s, read, Ok(names)));
            enter(s, tx.window_key());
        });
        rt.frame(0.);
        assert!(rt.find("repository-example/studio").is_some());
        assert_eq!(rt.state.popouts.top().unwrap().key(), window);
    }

    #[test]
    fn a_card_that_is_done_goes_away_beside_an_open_menu() {
        let mut rt = runtime(|s| {
            fixtures::shelf(s);
            s.panel = Some("new-bot".into());
        });
        assert_eq!(rt.shared_window_keys().len(), 1);
        rt.update(|s, _| s.panel = Some(conversation::MORE_MENU.into()));
        rt.frame(0.);
        rt.update(|s, tx| {
            leave(s, tx.window_key());
            // The reply says that the Bot is there.
            assert_eq!(s.panel.take().as_deref(), Some("new-bot"));
            enter(s, tx.window_key());
        });
        rt.frame(0.);
        assert!(rt.shared_window_keys().is_empty());
        assert!(rt.find("workbench-menu").is_some());
        escape(&mut rt);
        assert!(rt.state.panel.is_none());
    }

    #[test]
    fn settings_chosen_from_a_menu_come_forward_when_they_are_already_open() {
        let mut rt = runtime(|s| {
            fixtures::shelf(s);
            s.panel = Some("settings".into());
        });
        let window = rt.state.popouts.top().unwrap().key().to_owned();
        rt.window_focus(true);
        assert_eq!(rt.focused_window_key(), Some("main"));
        for key in ["settings-entry", "owner-menu-settings"] {
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
        }
        assert_eq!(rt.state.popouts.top().unwrap().key(), window);
        assert_eq!(rt.focused_window_key(), Some(window.as_str()));
    }

    #[test]
    fn a_reader_over_connectors_returns_to_the_same_market_window() {
        let mut rt = runtime(fixtures::github_connector);
        let market = check(&mut rt, "market-sheet");
        rt.with_window(&market, |w| {
            w.update(|s, _| s.open_search());
            w.frame(0.);
        })
        .unwrap();
        rt.frame(0.);
        let search = check(&mut rt, "search-modal");
        assert_ne!(search, market);
        native_close(&mut rt, &search);
        rt.frame(0.);
        assert_eq!(check(&mut rt, "market-sheet"), market);
        assert_eq!(rt.shared_window_keys(), [market.as_str()]);
        native_close(&mut rt, &market);
        rt.frame(0.);
        assert!(rt.state.stage.open.is_none());
        assert!(rt.shared_window_keys().is_empty());
    }

    /// Its keys and lists have the focus of their own window, whatever is being typed in the
    /// other. Escape in the main window still closes what floats over the chat.
    #[test]
    fn a_card_in_its_own_window_keeps_its_focus_beside_a_half_typed_message() {
        let mut rt = runtime(|s| {
            fixtures::settings(s);
            s.panel = Some("providers".into());
        });
        let key = check(&mut rt, "vendor-add-trigger");
        let tap = |w: &mut Runtime<State>, key: &str| {
            let (x, y) = w.find(key).unwrap();
            w.pointer_down(x, y);
            w.pointer_up(x, y);
            w.frame(0.);
        };
        tap(&mut rt, "composer-input/scroll/input");
        assert!(rt.state.composer.focused);
        let focused = |w: &Runtime<State>| w.elements().into_iter().find(|e| e.focused)?.key;
        rt.with_window(&key, |w| {
            w.on_key = Some(crate::view::window_key);
            tap(w, "vendor-add-trigger");
            assert!(w.state.edits.contains_key(crate::view::SELECT_OPEN));
            escape(w);
            w.settle_all();
            w.frame(0.);
            assert_eq!(focused(w).as_deref(), Some("vendor-add-trigger"));
        })
        .unwrap();
        let mut rt = runtime(fixtures::mail_letter);
        let key = check(&mut rt, "mail-archive");
        tap(&mut rt, "composer-input/scroll/input");
        rt.with_window(&key, |w| {
            tap(w, "mail-archive");
            assert!(focused(w).is_some());
        })
        .unwrap();
        rt.on_key = Some(crate::view::window_key);
        rt.set_viewport((800., 760.), 1.);
        rt.update(|s, _| s.chat_side = true);
        rt.frame(0.);
        assert!(rt.find("chat-side").is_some());
        escape(&mut rt);
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("chat-side").is_none());
        assert!(rt.state.popouts.top().is_some());
    }

    #[test]
    fn native_close_leaves_the_connector_open_after_dismissing_a_menu_or_confirmation() {
        for (fixture, control, step, overlay) in [
            (
                fixtures::apple_connector as fn(&mut State),
                "connection-field-issuer_id",
                None,
                "standard-text-menu",
            ),
            (
                fixtures::github_connector,
                "connection-more-trigger",
                None,
                "connection-disconnect",
            ),
            (
                fixtures::github_connector,
                "connection-more-trigger",
                Some("connection-disconnect"),
                "connection-disconnect-cancel",
            ),
        ] {
            let mut rt = runtime(fixture);
            rt.update(|s, _| {
                s.fixture = false;
                s.backend_session = Some(7);
            });
            let market = check(&mut rt, control);
            rt.with_window(&market, |w| {
                w.window_focus(true);
                let (x, y) = w.find(control).unwrap();
                if overlay == "standard-text-menu" {
                    w.secondary_down(x, y);
                    w.secondary_up(x, y);
                } else {
                    w.pointer_down(x, y);
                    w.pointer_up(x, y);
                }
                w.frame(0.);
                if let Some(next) = step {
                    let (nx, ny) = w.find(next).unwrap();
                    w.pointer_down(nx, ny);
                    w.pointer_up(nx, ny);
                    w.frame(0.);
                }
            })
            .unwrap();
            rt.frame(0.);
            assert_eq!(check(&mut rt, overlay), market);
            native_close(&mut rt, &market);
            rt.frame(0.);
            assert_eq!(check(&mut rt, control), market);
            rt.with_window(&market, |w| assert!(w.find(overlay).is_none()))
                .unwrap();
        }
    }

    #[test]
    fn text_menu_in_a_shared_editor_closes_before_the_draft() {
        let mut rt = runtime(fixtures::mail_compose);
        let card = check(&mut rt, "mail-card");
        rt.with_window(&card, |w| {
            w.window_focus(true);
            let (x, y) = w.find("mail-draft-subject-fixture-mail").unwrap();
            w.secondary_down(x, y);
            w.secondary_up(x, y);
            w.frame(0.);
        })
        .unwrap();
        rt.frame(0.);
        assert_eq!(check(&mut rt, "standard-text-menu"), card);
        native_close(&mut rt, &card);
        rt.frame(0.);
        assert!(!context_menu::is_standard_open(&rt.state));
        assert_eq!(check(&mut rt, "mail-draft-subject-fixture-mail"), card);
    }

    #[test]
    fn closing_a_window_dismisses_its_innermost_dialog_first() {
        for native in [true, false] {
            for (setup, reader, dialog) in [
                (
                    fixtures::notion_page_delete as fn(&mut State),
                    "notion-card",
                    "notion-delete",
                ),
                (
                    |s| {
                        fixtures::mail_letter(s);
                        let scope = s.mail.scope().unwrap();
                        s.mail.confirmation =
                            Some(crate::mail_operations::Confirmation::MakeBot(scope));
                    },
                    "mail-card",
                    "mail-confirmation",
                ),
                (
                    |s| {
                        fixtures::space_page(s, false);
                        s.space.deleting = Some(serde_json::json!({"path": "docs"}));
                    },
                    "space-card-body",
                    "space-delete",
                ),
            ] {
                let mut rt = runtime(setup);
                let parent = check(&mut rt, reader);
                assert_eq!(check(&mut rt, dialog), parent);
                if native {
                    native_close(&mut rt, &parent);
                } else {
                    rt.with_window(&parent, escape).unwrap();
                }
                rt.frame(0.);
                assert_eq!(check(&mut rt, reader), parent, "{dialog}, native={native}");
                rt.with_window(&parent, |w| assert!(w.find(dialog).is_none()))
                    .unwrap();
                native_close(&mut rt, &parent);
                rt.frame(0.);
                assert!(rt.shared_window_keys().is_empty(), "{reader}");
            }
        }
    }

    /// The card is not over the chat, so the side panel that floats there closes first.
    #[test]
    fn escape_closes_the_side_panel_of_a_narrow_window_beside_a_card() {
        for setup in [
            fixtures::mail_letter as fn(&mut State),
            fixtures::github_connector,
        ] {
            let mut rt = runtime(setup);
            assert!(rt.state.popouts.top().is_some());
            rt.on_key = Some(crate::view::window_key);
            rt.set_viewport((800., 700.), 1.);
            rt.update(|s, _| {
                s.chat_side = true;
                s.composer.focused = true;
                s.queue_reply(1, crate::composition::ReplyFrom::Bot, "hello", None);
            });
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find("chat-side").is_some());
            let quoted = |s: &State| s.selected_references().reply.is_some();
            assert!(quoted(&rt.state));
            escape(&mut rt);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find("chat-side").is_none() && quoted(&rt.state));
            assert!(rt.state.popouts.top().is_some() && rt.state.composer.focused);
            escape(&mut rt);
            assert!(!quoted(&rt.state));
        }
    }

    #[test]
    fn closing_an_obscured_parent_cannot_orphan_its_child() {
        let mut rt = runtime(fixtures::github_connector);
        let market = check(&mut rt, "market-sheet");
        rt.with_window(&market, |w| {
            w.update(|s, _| s.open_search());
            w.frame(0.);
        })
        .unwrap();
        rt.frame(0.);
        let child = check(&mut rt, "search-modal");
        rt.with_window(&market, |w| {
            w.frame(0.);
            let (x, y) = w.find("stage-close").expect("parent close control");
            w.pointer_down(x, y);
            w.pointer_up(x, y);
            w.frame(0.);
            assert!(w.state.stage.open.is_some());
        })
        .unwrap();
        native_close(&mut rt, &market);
        rt.frame(0.);
        assert_eq!(check(&mut rt, "search-modal"), child);
        assert!(rt.state.popouts.has_stage());
        native_close(&mut rt, &child);
        rt.frame(0.);
        assert_eq!(check(&mut rt, "market-sheet"), market);
    }

    #[test]
    fn a_failed_card_retries_from_its_widget_without_resetting_the_editor() {
        let mut rt = runtime(fixtures::mail_inbox);
        let id = "fixture-mail";
        rt.update(|s, tx| island_dock::fixture_detach(s, id, tx));
        rt.frame(0.);
        let widget = island_dock::menu_window(&rt.state, id).unwrap().to_owned();
        let click = |rt: &mut Runtime<State>, button: &str| {
            rt.with_window(&widget, |w| {
                w.frame(0.);
                w.settle_all();
                w.frame(0.);
                let (x, y) = w.find(button).expect(button);
                w.pointer_down(x, y);
                w.pointer_up(x, y);
                w.frame(0.);
            })
            .unwrap();
            rt.frame(0.);
        };
        click(&mut rt, "mail-write");
        rt.state.mail.compose_mut().unwrap().subject.text = "Keep this draft".into();
        // Ask a retired host to open the editor. This returns a real failed handle;
        // closing a headless window normally only removes it from the window list.
        let size = (400., 500.);
        let app = App::new(AppSpec::new("Retired", size, State::default, view));
        let retired = app.handle();
        drop(app.headless_runtime(size, Env::new(false, 1.)));
        let host = rt.state.popouts.panel.as_mut().unwrap();
        let key = host.window.key().to_owned();
        host.window.close();
        host.window =
            retired.open_shared_window(shared_window(key.clone(), "Editor".into(), size, view));
        assert!(host.window.is_closed() && host.window.failure().is_some());
        rt.frame(0.);
        assert!(rt.find("mail-card").is_none());
        assert!(rt.state.popouts.panel().is_none());
        click(&mut rt, "card-retry");
        let next = check(&mut rt, "mail-draft-subject-fixture-mail");
        assert_ne!(next, key);
        assert_eq!(rt.state.popouts.child(Some(&widget)).unwrap().key(), next);
        assert_eq!(
            rt.state.mail.compose().unwrap().subject.text,
            "Keep this draft"
        );
    }

    #[test]
    fn a_widget_link_has_a_visible_cancel_path_without_a_main_window() {
        let mut rt = runtime(fixtures::github_widget);
        let id = "fixture-github";
        rt.update(|s, tx| island_dock::fixture_detach(s, id, tx));
        rt.frame(0.);
        let widget = island_dock::menu_window(&rt.state, id).unwrap().to_owned();
        rt.with_window(&widget, |w| {
            w.update(|s, _| {
                s.island_dock.feedback.entry(id.into()).or_default().link =
                    Some("https://example.org/".into());
            });
            w.frame(0.);
        })
        .unwrap();
        let window = check(&mut rt, "content-link-cancel");
        assert_eq!(rt.state.popouts.child(Some(&widget)).unwrap().key(), window);
        native_close(&mut rt, &window);
        rt.with_window(&widget, |w| w.frame(0.)).unwrap();
        assert_eq!(rt.shared_window_keys(), [widget.as_str()]);
        assert!(super::super::content::pending_link(&rt.state).is_none());
    }

    #[test]
    fn the_avatar_prompt_uses_quiet_paper_without_a_second_flow_background() {
        let mut rt = runtime(|s| {
            fixtures::chat_gallery(s);
            crate::view::chat_side::open(s);
            s.glass_mode = "flow".into();
            s.colour_theme = "#c63535".into();
            let bot = s
                .bots
                .iter()
                .find(|bot| bot["id"].as_str() == s.selected.as_deref())
                .unwrap()
                .clone();
            bot_details::edit_avatar(s, &bot);
        });
        assert!(rt.find("aurora-0").is_some());
        let key = check(&mut rt, "bot-avatar-dialog");
        for (style, group) in [
            ("meme", "memes"),
            ("portrait", "portraits"),
            ("felt", "robots"),
        ] {
            rt.with_window(&key, |w| {
                let (x, y) = w.find(&format!("bot-avatar-material-{style}")).unwrap();
                w.pointer_down(x, y);
                w.pointer_up(x, y);
                w.frame(0.);
                assert!(w.find(&format!("bot-avatar-{group}")).is_some());
                assert!(w.find("aurora").is_none());
                assert!(w.find("page").is_some());
                assert!(w.find("bot-avatar-cancel").is_some());
            })
            .unwrap();
            rt.frame(0.);
            assert_eq!(check(&mut rt, "bot-avatar-dialog"), key);
            let height = prompt(&rt.state).unwrap().size[1];
            match style {
                "meme" => assert_eq!(height, 220.),
                "portrait" => assert!((262.0..550.0).contains(&height)),
                _ => assert_eq!(height, 550.),
            }
        }
        native_close(&mut rt, &key);
        rt.frame(0.);
        assert!(rt.shared_window_keys().is_empty());
        assert!(rt.find("aurora-0").is_some());
    }

    #[test]
    fn widget_dialogs_use_their_own_cancel_rules_without_a_second_backdrop() {
        for (setup, element) in [
            (
                island_dock::open_new_widget as fn(&mut State),
                "island-popup",
            ),
            (fixtures::mail_confirm, "mail-confirm-cancel"),
            (
                |s| s.space.deleting = Some(serde_json::json!({"path":"docs"})),
                "space-delete",
            ),
        ] {
            let mut rt = runtime(setup);
            let key = check(&mut rt, element);
            rt.with_window(&key, |w| {
                assert!(
                    w.elements()
                        .iter()
                        .any(|e| (e.role == "dialog" || e.role == "alertdialog")
                            && !e.label.as_deref().unwrap_or_default().is_empty()),
                    "{element}"
                );
            })
            .unwrap();
            native_close(&mut rt, &key);
            rt.frame(0.);
            assert!(rt.shared_window_keys().is_empty(), "{element}");
            assert!(prompt(&rt.state).is_none());
        }
    }

    #[test]
    fn a_question_grows_its_window_before_its_keys_leave_it() {
        use super::super::{bot_details, bot_menu};
        use crate::mail_operations::Confirmation;
        use serde_json::json;
        const WORDS: &str =
            "The account has changed, so nothing was deleted. Read it again first. ";
        fn mailbox(s: &mut State) {
            s.ui_size = 80.;
            fixtures::mail_inbox(s);
            mail::delete_mailbox(s, "fixture-mail");
        }
        fn bots(s: &mut State) {
            s.ui_size = 80.;
            s.font_size = 18.;
            // With a Bot list there is Kitty, whose key stands in the row of an error.
            s.bots_loaded = true;
            s.bots = vec![
                json!({"id":"one","name":"One"}),
                json!({"id":"two","name":"Two"}),
            ];
            s.select_bot("one".into());
        }
        fn delete_bot(s: &mut State) {
            bots(s);
            bot_menu::open(s, "two");
            s.bot_menu.deleting = true;
        }
        fn close_chat(s: &mut State) {
            bots(s);
            s.threads = vec![json!({"id":"saved","title":"Saved"})];
            s.thread = Some("saved".into());
            s.closing_thread = s.composition_scope();
            s.panel = Some(conversation::CLOSE_THREAD_PANEL.into());
        }
        fn beside_the_chat(s: &mut State) {
            bots(s);
            s.chat_side = true;
            s.bot_details.bot = Some("one".into());
            s.bot_details.confirm = Some(bot_details::Confirmation::FullAccess);
        }
        type Set = fn(&mut State);
        let longer: [(Set, [&str; 2], &[Set]); 4] = [
            (
                mailbox,
                ["mail-confirm-cancel", "mail-confirm-accept"],
                &[
                    // An address of many lines in any font, then what stopped it.
                    |s| {
                        if let Some(Confirmation::DeleteMailbox(scope)) = &mut s.mail.confirmation {
                            scope.address =
                                Some(format!("{}@example.invalid", "owner.".repeat(50)));
                        }
                    },
                    |s| s.mail.error = Some("邮箱账号已变化，请重新读取后操作。".into()),
                ],
            ),
            (
                delete_bot,
                ["bot-delete-cancel", "bot-delete-confirm"],
                &[|s| s.bot_menu.error = Some(WORDS.repeat(4))],
            ),
            (
                close_chat,
                ["thread-close-cancel", "thread-close-confirm"],
                &[|s| s.error = Some(WORDS.repeat(4))],
            ),
            (
                beside_the_chat,
                ["bot-confirm-cancel", "bot-confirm-accept"],
                &[|s| {
                    let name = "studio.".repeat(60);
                    let ask = bot_details::Confirmation::MoveComputer(None, name, true);
                    s.bot_details.confirm = Some(ask);
                }],
            ),
        ];
        for (setup, keys, longer) in longer {
            let mut rt = runtime(setup);
            let key = check(&mut rt, keys[1]);
            let grows = |w: &mut Runtime<State>| {
                w.frame(0.);
                w.frame(0.);
                // A headless window leaves the size it asks for to whoever drives it.
                let asked = w.host.window_frame.take().and_then(|frame| frame.size);
                if let Some(size) = asked {
                    w.set_viewport(size, 1.);
                    w.frame(0.);
                    w.frame(0.);
                    assert!(w.host.window_frame.is_none(), "it asks once");
                }
                let bottom = |key: &str| {
                    let [_, y, _, h] = w.presented(key).unwrap().0;
                    y + h
                };
                for key in keys {
                    assert!(bottom(key) < bottom("card-window"), "{key}");
                }
                asked.is_some()
            };
            rt.with_window(&key, |w| {
                assert!(!grows(w), "ordinary words fit: {keys:?}");
                for longer in longer {
                    w.update(|s, _| longer(s));
                    assert!(grows(w), "{keys:?}");
                }
            })
            .unwrap();
        }
    }

    /// An edition with a pay page, which drops what was typed when its pages are left.
    struct Paying;
    impl ClientHooks for Paying {
        fn session(&self) -> &dyn SessionHooks {
            self
        }
        fn navigation(&self) -> &dyn NavigationHooks {
            self
        }
        fn decorators(&self) -> &dyn DecoratorHooks {
            &NoopClientHooks
        }
        fn runtime(&self) -> &dyn RuntimeHooks {
            &NoopClientHooks
        }
    }
    impl SessionHooks for Paying {
        fn account_reset(&self, s: &mut State) {
            s.edits.remove("typed");
        }
    }
    impl NavigationHooks for Paying {
        fn account_pay_open(&self, s: &State) -> bool {
            s.panel.as_deref() == Some("account")
        }
        fn team_cards_put_away(&self, s: &mut State) {
            s.edits.remove("typed");
        }
    }

    #[test]
    fn a_menu_in_the_workbench_leaves_the_page_beside_it_as_it_was() {
        for page in ["account", panels::OWNED_TEAMS_PAGE] {
            let mut rt = runtime(fixtures::shelf);
            rt.update(|s, _| {
                s.hooks = std::sync::Arc::new(Paying);
                s.panel = Some(page.into());
                s.edits.insert("typed".into(), rune::TextEdit::new("words"));
                s.edits
                    .insert("settings-mobile-reading".into(), Default::default());
            });
            rt.frame(0.);
            check(&mut rt, "settings-modal");
            let (x, y) = rt.find(conversation::MORE_MENU).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.);
            assert!(rt.find("workbench-menu").is_some(), "{page}");
            assert!(rt.state.edits.contains_key("typed"), "{page}");
            escape(&mut rt);
            rt.update(|s, _| sidebar::open_new_bot(s));
            assert!(!rt.state.edits.contains_key("typed"), "{page}");
        }
    }

    #[test]
    fn settings_grow_their_window_for_a_pay_page() {
        let mut rt = runtime(|s| {
            fixtures::settings(s);
            s.hooks = std::sync::Arc::new(Paying);
            s.panel = Some("settings".into());
        });
        let key = check(&mut rt, "settings-modal");
        rt.with_window(&key, |w| {
            // A headless window leaves the size it asks for to whoever drives it.
            let asked = |w: &mut Runtime<State>| {
                w.frame(0.);
                w.frame(0.);
                w.host.window_frame.take().and_then(|frame| frame.size)
            };
            assert_eq!(asked(w), None);
            w.update(|s, _| s.panel = Some("account".into()));
            assert_eq!(asked(w), Some((880., 760.)));
            w.set_viewport((880., 760.), 1.);
            assert_eq!(asked(w), None, "it asks once");
        })
        .unwrap();
    }

    #[test]
    fn readers_use_their_original_body_and_close_on_session_reset() {
        for (setup, element) in [
            (fixtures::notion_page as fn(&mut State), "notion-card"),
            (fixtures::mail_letter, "mail-card"),
            (|s| fixtures::space_page(s, false), "space-card-body"),
        ] {
            let mut rt = runtime(setup);
            check(&mut rt, element);
            rt.update(|s, _| s.fatal = Some("session ended".into()));
            rt.frame(0.);
            assert!(rt.shared_window_keys().is_empty());
        }
    }
}
