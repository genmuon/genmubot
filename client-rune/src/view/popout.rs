//! Desktop surfaces share the workbench state, never a second client or connection.
use super::{
    bot_details, card_window, connector_widget, context_menu, conversation, island_dock, mail,
    panels, sidebar, space, stage, update,
};
use crate::model::State;
use rune::{Cx, El, SharedWindowSpec, Tx, WindowHandle, WindowOptions, col, el};
use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn frameless() -> WindowOptions {
    WindowOptions::default()
        .borderless(true)
        .transparent(true)
        .macos(|options| options.accepts_first_mouse(true).shadow(true))
        .windows(|options| options.undecorated_shadow(true))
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
    source: Option<String>,
    text_source: Option<String>,
    text_open: bool,
    /// Only fixed card kinds are remembered. Like inline card sizes these expire on reset.
    frames: std::collections::BTreeMap<&'static str, rune::WindowPlacement>,
    pub(super) width: std::cell::Cell<Option<f32>>,
}

struct Host {
    name: Cow<'static, str>,
    window: WindowHandle,
    full: bool,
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

impl Cards {
    pub(crate) fn panel(&self) -> Option<&WindowHandle> {
        live(&self.panel)
    }
    pub(crate) fn has_panel(&self) -> bool {
        self.panel().is_some()
    }
    pub(super) fn has_stage(&self) -> bool {
        live(&self.stage).is_some()
    }
    pub(crate) fn top(&self) -> Option<&WindowHandle> {
        self.panel().or_else(|| live(&self.stage))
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
}

/// Selecting another item in the same reader should bring that reader forward again.
fn host_name<'a>(s: &State, page: &'a str) -> &'a str {
    card_window::base(s, page).map_or(page, |(key, _)| key)
}

pub(super) fn show(s: &mut State, page: &str) {
    if let Some(host) = &s.popouts.panel
        && host.name == host_name(s, page)
    {
        host.window.focus();
    }
    s.panel = Some(page.to_owned());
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
    false
}

/// A menu uses coordinates in the window that opened it, including controls that do
/// not receive a Tx. Rune calls this hook once after an input turn in that window.
pub(crate) fn leave(s: &mut State, key: Option<&str>) {
    let key = key.filter(|key| *key != "main");
    if s.popouts.observed != s.panel {
        s.popouts.observed.clone_from(&s.panel);
        s.popouts.source = key.map(String::from);
    }
    let text = context_menu::is_standard_open(s);
    if s.popouts.text_open != text {
        s.popouts.text_open = text;
        s.popouts.text_source = key.filter(|_| text).map(String::from);
    }
}

pub(super) fn owns_menu(s: &State, key: Option<&str>) -> bool {
    // A right click may cause layout in the same turn, before the leave hook runs.
    if s.popouts.observed != s.panel {
        return true;
    }
    let nav = s.hooks.navigation();
    if nav.company_active_menu(s).is_some() || nav.team_cards_active_menu(s).is_some() {
        return s.popouts.top().map(WindowHandle::key) == key;
    }
    if nav.team_switcher_active_menu(s).is_some() {
        return key.is_none();
    }
    if s.menu_over.is_some()
        && let Some(card) = s.popouts.panel()
    {
        return key == Some(card.key());
    }
    if let Some(source) = s.popouts.source.as_deref()
        && (s.popouts.by_key(Some(source)).is_some() || s.island_dock.by_key(source).is_some())
    {
        return Some(source) == key;
    }
    key.is_none()
}

pub(super) fn owns_text(s: &State, key: Option<&str>) -> bool {
    s.popouts.text_source.as_deref() == key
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
    let ((name, size), dismiss): (_, fn(&mut State)) =
        if let Some(dialog) = island_dock::dialog_size(s) {
            (dialog, island_dock::dismiss)
        } else if s
            .space
            .deleting
            .as_ref()
            .is_some_and(|item| item["path"].is_string())
        {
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

/// Menus stay with their control. A menu opened from a PR or content card keeps
/// the underlying window alive and the reader at the same scroll position.
fn panel(s: &State) -> Option<&str> {
    if let Some(dialog) = prompt(s) {
        return Some(dialog.name);
    }
    match s.panel.as_deref()? {
        context_menu::PANEL | connector_widget::pull::BOT_MENU => s.menu_over.as_deref(),
        "bot-menu" if !s.bot_menu.deleting => None,
        "message-tools" if !s.message_menu.as_ref().is_some_and(|m| m.confirm_delete) => None,
        "bot-add"
        | sidebar::OWNER_MENU
        | "composer-tools"
        | "composer-model"
        | super::bot_details::APPROVAL_MENU
        | "composer-speed"
        | conversation::THREAD_MENU
        | conversation::MORE_MENU
        | conversation::CONTEXT_MENU
        | conversation::ROOM_MODE_MENU
        | conversation::ROOM_SUMMARIZE_MENU
        | conversation::SEND_MENU
        | island_dock::MENU
        | space::MENU
        | space::ADD
        | space::CRUMBS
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
    if s.startup_update || s.fatal.is_some() || s.onboarding.active() || s.snapshot_preview {
        let had = s.popouts.top().is_some();
        s.popouts = Cards::default();
        return had;
    }
    let mut changed = false;
    let stage = stage_name(s);
    if needs_window(s, &s.popouts.stage, stage) {
        s.popouts.stage = stage.map(|page| open(s, true, page, tx));
        changed = true;
    }
    let page = panel(s);
    if needs_window(s, &s.popouts.panel, page) {
        s.popouts.panel = page.map(|page| open(s, false, page, tx));
        changed = true;
    }
    if let Some(host) = &mut s.popouts.panel
        && matches!(host.name.as_ref(), "content" | space::CARD | "space-wide")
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

fn open(s: &State, stage_slot: bool, page: &str, tx: &mut Tx) -> Host {
    let base = card_window::base(s, page);
    let name = base.map_or(page, |(name, _)| name);
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("card-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let zoom = crate::theme::zoom(s);
    let [w, h] = base
        .map(|(_, size)| size)
        .or_else(|| prompt(s).map(|d| d.size))
        .unwrap_or_else(|| {
            let k = crate::theme::with_system(s, false);
            let (w, h, _, _) = super::sheet_rect(s, &k, page, [1180., 800.], 0., false);
            [w, if page == "search" { h.max(500.) } else { h }]
        });
    let [mw, mh] = if base.is_some() {
        card_window::floor(page)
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
    let source = tx
        .window_key()
        .and_then(|key| s.island_dock.by_key(key))
        .or_else(|| {
            s.popouts
                .source
                .as_deref()
                .and_then(|key| s.island_dock.by_key(key))
        })
        .or_else(|| live(&s.popouts.panel))
        .or_else(|| live(&s.popouts.stage))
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
            let width = if name == "settings" { w.max(880.) } else { w };
            (width * zoom, h * zoom)
        });
    let size = (w.min(xmax), h.min(ymax));
    let options = frameless().min_size(((mw * zoom).min(size.0), (mh * zoom).min(size.1)));
    let mut spec = SharedWindowSpec::new(key, title, size, view)
        .options(options)
        .compositor(crate::liquid::Liquid::default())
        .centered()
        .poll(poll)
        .on_placement(placed)
        .on_key(key_event)
        .on_close_request(close_request)
        .on_open_failed(|s, _, _| {
            // Leave navigation intact so inline rendering takes over if the OS refused a host.
            if !s.fixture {
                crate::desktop::return_to_window();
            }
        });
    if let Some(anchor) = anchor {
        let scale = anchor.scale;
        let (aw, ah) = anchor.logical_content_size();
        let pos = (
            anchor.position.0 + ((aw - size.0) as f64 * scale * 0.5).round() as i32,
            anchor.position.1 + ((ah - size.1) as f64 * scale * 0.5).round() as i32,
        );
        let content_size = (
            (size.0 as f64 * scale).round() as u32,
            (size.1 as f64 * scale).round() as u32,
        );
        let position = area.map_or(pos, |(origin, bounds)| {
            let saved = saved.filter(|f| {
                (f.scale - scale).abs() < 0.001
                    && fit(f.position, (1, 1), origin, bounds) == f.position
            });
            fit(
                saved.map_or(pos, |f| f.position),
                content_size,
                origin,
                bounds,
            )
        });
        spec = spec.window_placement(rune::WindowPlacement {
            position,
            content_size,
            scale,
            ..Default::default()
        });
    }
    Host {
        // Keep the original size key even when the next page has a different width.
        name: base.map_or_else(
            || Cow::Owned(page.to_owned()),
            |(key, _)| Cow::Borrowed(key),
        ),
        window: tx.open_shared_window(spec),
        full: false,
    }
}

fn close_request(s: &mut State, tx: &mut Tx) -> rune::CloseResponse {
    if rune::quitting() || s.popouts.by_key(tx.window_key()).is_none() {
        return rune::CloseResponse::Close;
    }
    dismiss(s, tx);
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
        if let Some(dialog) = prompt(s) {
            (dialog.dismiss)(s);
        } else {
            super::dismiss_sheet(s);
        }
    }
}

fn key_event(s: &mut State, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if event.key != rune::Key::Escape || super::has_active_preedit(s) {
        return false;
    }
    if !s
        .popouts
        .top()
        .is_some_and(|w| Some(w.key()) == tx.window_key())
    {
        return false;
    }
    if s.popouts.has_panel() && s.panel.is_none() {
        dismiss(s, tx);
        return true;
    }
    if super::window_key(s, event, tx) {
        return true;
    }
    dismiss(s, tx);
    true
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
    let k = crate::theme::with_system(s, cx.system_dark());
    let _ask_cat = super::notice::scope_ask_cat(sidebar::can_ask_cat(s));
    panels::begin_reply_models();
    crate::art::sharpness(s, cx.env().scale * zoom);
    s.popouts.width.set(Some(w));
    let body = if is_stage {
        s.stage.card.set([0., 0., w, h]);
        stage::page(s, &k, false).unwrap_or_else(el)
    } else if in_prompt(s) {
        el().absolute(0., 0.)
    } else {
        super::sheet_body(s, &k, page, w, w, false)
    };
    let mut canvas = col()
        .key("card-canvas")
        .absolute(0., 0.)
        .size(w, h)
        .origin(0., 0.)
        .scale(zoom)
        .child(body.w_full().h_full().window_drag());
    let menu = owns_menu(s, key)
        .then(|| super::menu_layer(s, &k, size, zoom, [0., 0.], cx.is_reduced_motion(), false))
        .flatten();
    if s.popouts.top().is_some_and(|win| Some(win.key()) == key) {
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
    if owns_text(s, key) {
        canvas = canvas.children(context_menu::text_layer(s, &k, size, zoom, [0., 0.]));
    }
    s.popouts.width.set(None);
    resizable(
        el().key("card-window")
            .w_full()
            .h_full()
            .clip_rounded(crate::theme::corner(s, 5))
            .fill(k.c.page)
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
    use rune::{App, AppSpec, Env, Key, KeyEvent, Runtime};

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
            .turn_scope_with_key(|_, _| {}, leave)
            .headless_runtime(size, Env::new(false, 1.));
        rt.frame(0.);
        rt.update(|s, _| setup(s));
        rt.frame(0.);
        rt
    }

    fn escape(rt: &mut Runtime<State>) {
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        rt.frame(0.);
    }

    fn check(rt: &mut Runtime<State>, element: &str) -> String {
        let key = rt.state.popouts.top().expect("card host").key().to_owned();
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
        rt.request_close_window(&search);
        rt.frame(0.);
        assert_eq!(check(&mut rt, "market-sheet"), market);
        assert_eq!(rt.shared_window_keys(), [market.as_str()]);
        rt.request_close_window(&market);
        rt.frame(0.);
        assert!(rt.state.stage.open.is_none());
        assert!(rt.shared_window_keys().is_empty());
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
            rt.request_close_window(&key);
            rt.frame(0.);
            assert!(rt.shared_window_keys().is_empty(), "{element}");
            assert!(prompt(&rt.state).is_none());
        }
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
