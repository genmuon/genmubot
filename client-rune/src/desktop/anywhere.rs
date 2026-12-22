//! The selection toolbar over words selected in other apps, as Cherry Studio's selection
//! assistant has it. The system tells us when the mouse lets go of a drag or a double-click; the
//! words are read through the platform's accessibility API and the bar opens under the pointer as
//! a small overlay. Copy and search do what the in-app bar's do; asking a Bot opens a dedicated
//! floating secondary window (with native keyboard focus, CJK IME and wheel scrolling on macOS and
//! Windows) showing the reply and a line to ask more, Genmubot's main window staying where it is.
//! On unless Settings › General turns it off; a Mac needs Accessibility permission first.
use super::edge::{Look, remember};
use crate::model::State;
use crate::view::selection_bar::{self, Answer};
use rune::{App, AppHandle, Cx, El, OverlayHandle, OverlayPlacement, TextEdit, WindowHandle};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
#[path = "anywhere/mac.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "anywhere/windows.rs"]
mod platform;

pub(crate) use platform::ask;

/// The selection bar overlay's window title.
const NAME: &str = "Genmubot selection";
/// The Ask-Bot secondary popup window's title.
const POPUP_NAME: &str = "Genmubot selection popup";
/// The bar's own height, the room its window leaves around it for its shadow, the window's
/// height, and roughly how wide a button is.
const BAR: f32 = 36.0;
const PAD: f32 = 16.0;
const HEIGHT: f32 = BAR + 2.0 * PAD;
const BUTTON: f32 = 96.0;
/// The small window a Bot's reply shows in, with room for its shadow.
const CARD: (f32, f32) = (400.0, 320.0);
/// Spotlight-style Quick-Ask floating popup window size, with room for its shadow.
const QUICK_ASK_CARD: (f32, f32) = (440.0, 340.0);
/// The pointer lets go, then the app gets a moment to settle its selection before it is read.
const SETTLE: Duration = Duration::from_millis(60);

/// Decides independently whether selection-bar hooks and global Quick-Ask hotkey
/// listeners should be active. Selection-bar hooks require Accessibility trust (`trusted`),
/// while native Quick-Ask hotkeys (`RegisterEventHotKey` / `RegisterHotKey`) do not.
/// When both are `false`, all global monitors/hooks/hotkeys stop.
pub(crate) fn should_listen(
    selection_anywhere: bool,
    quick_ask_hotkey: bool,
    ready: bool,
    has_selection_bar: bool,
    trusted: bool,
) -> (bool, bool) {
    let selection = selection_anywhere && ready && has_selection_bar && trusted;
    let quick_ask = quick_ask_hotkey && ready;
    (selection, quick_ask)
}

/// What the platform hears: a press or key anywhere (the bar goes), words let go of at a
/// point, with the area of the display there, both in points from the main display's top left,
/// in which app (its id and name, as [`selection_bar::Rules`] lists them) and whether ⌥ (Alt) was
/// held, or the global Quick-Ask shortcut with the active display's area. Words are only told
/// while no press came after them.
pub(super) enum Heard {
    Away,
    Picked {
        words: String,
        at: [f32; 2],
        area: [f32; 4],
        app: (String, String),
        held: bool,
    },
    QuickAsk {
        area: [f32; 4],
    },
}

/// Live feature flags read by platform hooks so disabling selection bar skips accessibility/UIA
/// selection reads while Quick-Ask stays active (and vice versa).
static SELECTION_ENABLED: AtomicBool = AtomicBool::new(false);
static QUICK_ASK_ENABLED: AtomicBool = AtomicBool::new(false);
static POPUP_OPEN: AtomicBool = AtomicBool::new(false);

pub(super) fn selection_enabled() -> bool {
    SELECTION_ENABLED.load(Ordering::Acquire)
}

pub(super) fn quick_ask_enabled() -> bool {
    QUICK_ASK_ENABLED.load(Ordering::Acquire)
}

/// The rules as last saved, for the platform's thread to check words against.
static RULES: std::sync::Mutex<Option<selection_bar::Rules>> = std::sync::Mutex::new(None);

/// Whether words let go of in `app` get the bar: worth one, and in an app the rules allow.
fn allowed(words: &str, app: &str, held: bool) -> bool {
    selection_bar::worth(words)
        && RULES
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|rules| rules.allow(app, held))
}

/// The selection bar overlay's state: buttons only, never needs keyboard focus.
pub(crate) struct Pick {
    view: State,
    wake: Option<rune::Waker>,
    main: AppHandle<State>,
    handle: Option<OverlayHandle<Pick>>,
    popup_app: AppHandle<Popup>,
    popup_win: WindowHandle,
    words: String,
    /// The app the words are in, which the bar's last button leaves out; none while ⌥ (Alt)
    /// held is what opens the bar, which no list stops.
    app: (String, String),
    leaves_out: bool,
    /// Where the words were let go of and the display there, for the popup window to open by them.
    at: [f32; 2],
    area: [f32; 4],
    /// The overlay window as placed: its left, top and width.
    placed: [f32; 3],
}

/// The Ask-Bot secondary window's state: native Rune `WindowHost` with full keyboard, IME, and
/// mouse-wheel support on both macOS (nonactivating panel) and Windows (borderless
/// transparent always-on-top window). Created windowless and GPU-released when hidden.
pub(crate) struct Popup {
    view: State,
    wake: Option<rune::Waker>,
    main: Option<AppHandle<State>>,
    self_app: Option<AppHandle<Popup>>,
    win: Option<WindowHandle>,
    card: Option<Card>,
    /// The small window's question line.
    edit: TextEdit,
    text_menu: Option<crate::view::context_menu::TextMenu>,
    language: String,
}

impl Popup {
    fn empty() -> Self {
        Self {
            view: State::default(),
            wake: None,
            main: None,
            self_app: None,
            win: None,
            card: None,
            edit: TextEdit::default(),
            text_menu: None,
            language: String::new(),
        }
    }
}

/// The small window: the Bot asked, the words, and what came back.
struct Card {
    id: u64,
    bot: String,
    words: String,
    quick_ask: bool,
    answer: Answer,
    /// Something was asked; until then the window waits for a question.
    sent: bool,
    /// A question on its way (the one in `question`), and why the last one didn't go.
    asking: bool,
    question: String,
    notice: Option<String>,
}

impl Card {
    fn size(&self) -> (f32, f32) {
        if self.quick_ask { QUICK_ASK_CARD } else { CARD }
    }
}

#[derive(Clone, PartialEq)]
struct Shown {
    look: Look,
    picks: Vec<String>,
    bots: Vec<Value>,
    language: String,
    send_key: String,
}

pub(crate) struct Bar {
    handle: OverlayHandle<Pick>,
    popup_app: AppHandle<Popup>,
    file: PathBuf,
    saved: Option<bool>,
    quick_ask_file: PathBuf,
    quick_ask_saved: Option<bool>,
    rules_file: PathBuf,
    rules_saved: Option<selection_bar::Rules>,
    last: Option<Shown>,
    answered: Option<(u64, Answer)>,
    watch: Option<platform::Watch>,
    watch_mode: (bool, bool),
    checked: Option<Instant>,
}

#[cfg(target_os = "windows")]
fn record_popup_hwnd(win: &WindowHandle) {
    let _ = win.with_raw_handle(|handle| {
        if let rune::raw_window_handle::RawWindowHandle::Win32(raw) = handle.as_raw() {
            platform::set_popup_hwnd(raw.hwnd.get() as usize);
        }
    });
}

pub(crate) fn install(
    app: &mut App<State>,
    main: AppHandle<State>,
    profile: &std::path::Path,
) -> Bar {
    let file = profile.join("selection-anywhere");
    let quick_ask_file = profile.join("quick-ask-hotkey");
    let rules_file = profile.join("selection-rules.json");

    let mut popup_spec = rune::AppSpec::new(POPUP_NAME, CARD, Popup::empty, popup_view);
    // Defer ImageCache allocation until the user actually triggers "Ask Bot".
    popup_spec.setup = Some(|popup, wake| popup.wake = Some(wake));
    popup_spec.fonts = crate::app_spec::fonts();
    popup_spec.families = (crate::app_spec::sans("zh"), crate::app_spec::MONO);
    popup_spec.min_size = Some((0.0, 0.0));

    // Nonactivating panel without `launcher` prewarming: the native window and GPU surface are
    // created lazily on first "Ask Bot" and destroyed immediately when hidden.
    let popup_opts = crate::app_spec::auxiliary_window()
        .visible(false)
        .resizable(false)
        .min_size((0.0, 0.0))
        .always_on_top(!cfg!(target_os = "macos"))
        .macos(|m| m.nonactivating_panel(true).shadow(false));

    let popup_main = main.clone();
    // `App::release_gpu_when_closed` is Rune's App-level GPU release flag (App has no
    // `release_gpu_when_hidden`); for non-launcher windows, Rune's `Host::hide()` also drops
    // the native window, GPU device, and atlases whenever `win.hide()` is called.
    let popup_native = crate::app_spec::desktop_app(popup_spec)
        .windowless()
        .release_gpu_when_closed()
        .in_window_popup_menus(true)
        .on_popup_menu(|popup: &mut Popup, request, _| {
            popup.text_menu = Some(crate::view::context_menu::TextMenu::new(request));
        })
        .init(move || Popup {
            main: Some(popup_main),
            ..Popup::empty()
        })
        .on_close(|popup, _| popup.closed());
    #[cfg(target_os = "windows")]
    let popup_native = popup_native.on_window(record_popup_hwnd);

    let (popup_app, popup_win) =
        app.window(rune::WindowSpec::from_app("selection-popup", popup_native).options(popup_opts));
    let own_popup_app = popup_app.clone();
    let own_popup_win = popup_win.clone();
    popup_app.update(move |popup, _| {
        popup.self_app = Some(own_popup_app);
        popup.win = Some(own_popup_win);
    });

    let spec = rune::OverlaySpec::new(NAME, (BUTTON, HEIGHT), view)
        .edge(rune::ScreenEdge::Top)
        .margin(0.0)
        .align(rune::Align::Start)
        .inset(0.0)
        .interactive(true)
        .options(rune::OverlayOptions {
            input: rune::OverlayInput::Regions,
            ..Default::default()
        })
        .release_gpu_when_hidden()
        // Defer ImageCache until the bar is actually shown over a selection.
        .setup(|pick, wake| pick.wake = Some(wake));
    let handle = app.overlay(
        spec,
        Pick {
            view: State::default(),
            wake: None,
            main,
            handle: None,
            popup_app: popup_app.clone(),
            popup_win,
            words: String::new(),
            app: Default::default(),
            leaves_out: false,
            at: [0.0; 2],
            area: [0.0; 4],
            placed: [0.0; 3],
        },
    );
    let own = handle.clone();
    handle.update(move |pick, _| pick.handle = Some(own));
    Bar {
        handle,
        popup_app,
        file,
        saved: None,
        quick_ask_file,
        quick_ask_saved: None,
        rules_file,
        rules_saved: None,
        last: None,
        answered: None,
        watch: None,
        watch_mode: (false, false),
        checked: None,
    }
}

impl Bar {
    /// Sends the bar and popup away: the main window came forward, so what they were for is behind
    /// it.
    pub(crate) fn dismiss(&self) {
        self.handle.update_if(|pick, _| pick.hide());
        self.popup_app.update_if(|popup, _| popup.hide());
    }

    /// Listens while either the selection bar or the global Quick-Ask hotkey is on, the app is
    /// ready and the system allows it; copies what the bar and popup draw when that changed.
    /// Cheap otherwise, so the desktop poll calls it every turn.
    pub(crate) fn sync(&mut self, state: &mut State) {
        remember(&self.file, &mut self.saved, &mut state.selection_anywhere);
        remember(
            &self.quick_ask_file,
            &mut self.quick_ask_saved,
            &mut state.quick_ask_hotkey,
        );
        keep_rules(
            &self.rules_file,
            &mut self.rules_saved,
            &mut state.selection_rules,
        );
        // Asking the system is cheap, but not every frame: once a second even while disabled so
        // Settings never falsely warns about Accessibility permissions when toggled on.
        if self
            .checked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.checked = Some(Instant::now());
            state.selection_trusted = platform::trusted();
        }
        let (selection_listening, quick_ask_listening) = should_listen(
            state.selection_anywhere,
            state.quick_ask_hotkey,
            state.ready,
            !state.selection_bar.is_empty(),
            state.selection_trusted,
        );
        let was_selection = SELECTION_ENABLED.swap(selection_listening, Ordering::AcqRel);
        let was_quick_ask = QUICK_ASK_ENABLED.swap(quick_ask_listening, Ordering::AcqRel);
        let desired = (selection_listening, quick_ask_listening);
        let listening = selection_listening || quick_ask_listening;
        if desired != self.watch_mode {
            self.watch = None;
            self.watch_mode = desired;
            if listening {
                let handle = self.handle.clone();
                self.watch = platform::Watch::start(
                    selection_listening,
                    quick_ask_listening,
                    move |heard| match heard {
                        Heard::Away => handle.update_if(|pick, _| pick.hide()),
                        // Words read for a selection made before Genmubot came forward are left:
                        // the check is on the UI thread, after `desktop::on_focus` set the flag.
                        Heard::Picked {
                            words,
                            at,
                            area,
                            app,
                            held,
                        } => {
                            if !selection_enabled() || !allowed(&words, &app.0, held) {
                                return handle.update_if(|pick, _| pick.hide());
                            }
                            handle.update_if(move |pick, _| {
                                let behind = super::MAIN_FOCUSED.load(Ordering::Acquire);
                                !behind && pick.show(words, at, area, app)
                            })
                        }
                        Heard::QuickAsk { area } => {
                            if !quick_ask_enabled() {
                                return;
                            }
                            handle.update(move |pick, _| pick.toggle_quick_ask(area));
                        }
                    },
                );
            } else {
                self.dismiss();
            }
        }
        if was_selection && !selection_listening {
            self.handle.update_if(|pick, _| pick.hide());
        }
        if was_quick_ask && !quick_ask_listening {
            self.popup_app
                .update_if(|popup, _| popup.hide_if_quick_ask());
        }
        if state.aside.is_none() {
            self.answered = None;
        }
        if !listening {
            return;
        }
        let shown = Shown {
            look: Look::of(state),
            picks: state.selection_bar.clone(),
            bots: state
                .bots
                .iter()
                .filter(|bot| crate::view::selection_bar::askable(bot))
                .cloned()
                .collect(),
            language: state.language.clone(),
            send_key: state.send_key.clone(),
        };
        if self.last.as_ref() != Some(&shown) {
            self.last = Some(shown.clone());
            let bar_shown = shown.clone();
            self.handle.update(move |pick, _| {
                bar_shown.look.apply(&mut pick.view);
                pick.view.selection_bar = bar_shown.picks;
                pick.view.bots = bar_shown.bots;
                pick.view.language = bar_shown.language;
                pick.view.send_key = bar_shown.send_key;
            });
            // Keep the popup dormant until a card is open; `Pick::press` / `toggle_quick_ask`
            // sync `Shown` on demand.
            if state.aside.is_some() || POPUP_OPEN.load(Ordering::Acquire) {
                self.popup_app
                    .update(move |popup, tx| popup.apply_shown(shown, tx));
            }
        }
        // Whether the backend took the window's question.
        if let Some(aside) = &mut state.aside
            && let Some(result) = aside.outcome.take()
        {
            let id = aside.id;
            self.popup_app
                .update(move |popup, _| popup.asked(id, result));
        }
        // The reply as the Bot's chat has it, once that chat is the one open.
        if let Some(aside_id) = state.aside.as_ref().map(|aside| aside.id)
            && let Some(answer) = selection_bar::answer(state)
            && self.answered.as_ref() != Some(&(aside_id, answer.clone()))
        {
            self.answered = Some((aside_id, answer.clone()));
            self.popup_app.update(move |popup, _| {
                if let Some(card) = popup.card.as_mut().filter(|card| card.id == aside_id) {
                    card.answer = answer;
                }
            });
        }
    }
}

/// Where the small window goes: where the bar was, kept on the display.
fn card_spot(at: [f32; 2], area: [f32; 4]) -> [f32; 2] {
    let [left, top, width, height] = area;
    let x = (at[0] - 12.0)
        .min(left + width - CARD.0 - 8.0)
        .max(left + 8.0);
    let y = (at[1] + 14.0)
        .min(top + height - CARD.1 - 8.0)
        .max(top + 8.0);
    [x, y]
}

/// Where the Spotlight-style Quick-Ask popup opens on the active display `area` (`[x, y, w, h]`):
/// horizontally centered and near the upper third (`y + h * 0.22`), clamped cleanly to screen
/// bounds.
pub(crate) fn quick_ask_spot(area: [f32; 4]) -> [f32; 2] {
    let [left, top, width, height] = area;
    let margin = 8.0;
    let max_x = (left + width - QUICK_ASK_CARD.0 - margin).max(left + margin);
    let max_y = (top + height - QUICK_ASK_CARD.1 - margin).max(top + margin);
    let x = (left + (width - QUICK_ASK_CARD.0) * 0.5).clamp(left + margin, max_x);
    let y = (top + height * 0.22).clamp(top + margin, max_y);
    [x, y]
}

/// Where the bar's window goes for words let go of at `at` on a display's `area`: the bar
/// (`PAD` in from the window's edges) just under the pointer, above it near the bottom, the
/// window kept on the display. Its left, top and width.
fn spot(at: [f32; 2], area: [f32; 4], buttons: usize) -> [f32; 3] {
    // Known limit: the width is a guess from the button count; `Pick::fit` widens a bar it cut.
    let wide = 2.0 * PAD + buttons as f32 * BUTTON;
    let [left, top, width, height] = area;
    let x = (at[0] - 8.0 - PAD).min(left + width - wide).max(left);
    let below = at[1] + 18.0 - PAD;
    let y = if below + HEIGHT > top + height {
        (at[1] - 8.0 - BAR - PAD).max(top)
    } else {
        below
    };
    [x, y, wide]
}

/// The rules as kept in `file`: read once, written when they change, and given to the platform's
/// thread. Never written: the defaults, which follow the list as it grows.
fn keep_rules(
    file: &std::path::Path,
    saved: &mut Option<selection_bar::Rules>,
    now: &mut selection_bar::Rules,
) {
    match saved {
        None => {
            if let Some(kept) = std::fs::read(file)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            {
                *now = kept;
            }
        }
        Some(was) if was != now => {
            let _ = std::fs::write(file, serde_json::to_vec(now).unwrap_or_default());
        }
        Some(_) => return,
    }
    *saved = Some(now.clone());
    *RULES.lock().unwrap() = Some(now.clone());
}

impl Pick {
    fn show(&mut self, words: String, at: [f32; 2], area: [f32; 4], app: (String, String)) -> bool {
        let Some(handle) = self.handle.clone() else {
            return false;
        };
        let k = crate::theme::with_system(&self.view, false);
        let count = crate::view::selection_bar::buttons_in::<Pick>(&self.view, &k).len();
        if count == 0 {
            return false;
        }
        self.leaves_out = !app.0.is_empty()
            && RULES
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|rules| !rules.hold);
        // One more to leave this app out, plus one for the dismiss (`×`) button.
        let [x, y, wide] = spot(at, area, count + usize::from(self.leaves_out) + 1);
        if self.view.images.is_none()
            && let Some(wake) = self.wake.clone()
        {
            self.view.images = Some(rune::ImageCache::new(wake));
        }
        self.words = words;
        self.app = app;
        (self.at, self.area) = (at, area);
        self.popup_app.update_if(|popup, _| popup.hide());
        platform::set_bar_visible(true);
        self.placed = [x, y, wide];
        self.place();
        handle.show();
        true
    }

    fn place(&self) {
        let [x, y, width] = self.placed;
        if let Some(handle) = &self.handle {
            handle.set_placement(Some(OverlayPlacement::Rect {
                x,
                y,
                width,
                height: HEIGHT,
            }));
        }
    }

    /// The bar laid out `wide`: a window guessed too narrow for long labels grows to hold it,
    /// leftwards where the display ends.
    fn fit(&mut self, wide: f32) {
        let needed = wide + 2.0 * PAD;
        if needed > self.placed[2] + 0.5 {
            let [left, _, width, _] = self.area;
            self.placed[0] = self.placed[0].min(left + width - needed).max(left);
            self.placed[2] = needed;
            self.place();
        }
    }

    /// Hides the bar; true when it was showing, so the overlay redraws.
    fn hide(&mut self) -> bool {
        platform::set_bar_visible(false);
        if self.words.is_empty() {
            return false;
        }
        self.words.clear();
        self.view.artwork.borrow_mut().clear();
        if let Some(handle) = &self.handle {
            handle.hide();
        }
        true
    }

    fn leave_out(&mut self) {
        let app = self.app.clone();
        self.hide();
        if app.0.is_empty() {
            return;
        }
        self.main
            .update(move |s, _| s.selection_rules.leave_out(app));
    }

    /// Toggles the Spotlight-style Quick-Ask popup on the active display `area`.
    fn toggle_quick_ask(&mut self, area: [f32; 4]) {
        self.hide();
        let shown = Shown {
            look: Look::of(&self.view),
            picks: self.view.selection_bar.clone(),
            bots: self.view.bots.clone(),
            language: self.view.language.clone(),
            send_key: self.view.send_key.clone(),
        };
        self.popup_app.update(move |popup, tx| {
            popup.toggle_quick_ask(shown, area, tx);
        });
    }

    fn press(&mut self, id: &str) {
        let words = std::mem::take(&mut self.words);
        // Sent away by now (Genmubot came forward first): nothing to act on.
        if words.is_empty() {
            return;
        }
        platform::set_bar_visible(false);
        if let Some(handle) = &self.handle {
            handle.hide();
        }
        let id = id.to_owned();
        if matches!(id.as_str(), "copy" | "search") {
            self.main
                .update(move |s, tx| selection_bar::run(s, tx, &id, &words, None));
            return;
        }
        let Some((bot, _)) = selection_bar::target(&self.view, &id) else {
            return;
        };
        let [x, y] = card_spot(self.at, self.area);
        let initial = selection_bar::asked(&id);
        let aside_id = selection_bar::next_aside_id();
        let shown = Shown {
            look: Look::of(&self.view),
            picks: self.view.selection_bar.clone(),
            bots: self.view.bots.clone(),
            language: self.view.language.clone(),
            send_key: self.view.send_key.clone(),
        };
        self.popup_app.update(move |popup, tx| {
            popup.apply_shown(shown, tx);
            popup.open_card(aside_id, bot, words, initial);
        });
        #[cfg(target_os = "windows")]
        record_popup_hwnd(&self.popup_win);
        self.popup_win.place(
            rune::DisplayTarget::Primary,
            OverlayPlacement::Rect {
                x,
                y,
                width: CARD.0,
                height: CARD.1,
            },
        );
        self.popup_win.show();
        self.popup_win.focus();
    }
}

impl Popup {
    fn apply_shown(&mut self, shown: Shown, tx: &mut rune::Tx) {
        shown.look.apply(&mut self.view);
        self.view.selection_bar = shown.picks;
        self.view.bots = shown.bots;
        if self.language != shown.language {
            self.language = shown.language.clone();
            tx.set_font_families(crate::app_spec::sans(&self.language), crate::app_spec::MONO);
        }
        self.view.language = shown.language;
        self.view.send_key = shown.send_key;
    }

    fn open_popup(&mut self, id: u64, bot: String, words: String, quick_ask: bool) {
        if self.view.images.is_none()
            && let Some(wake) = self.wake.clone()
        {
            self.view.images = Some(rune::ImageCache::new(wake));
        }
        self.text_menu = None;
        self.card = Some(Card {
            id,
            bot,
            words,
            quick_ask,
            answer: Answer::default(),
            sent: false,
            asking: false,
            question: String::new(),
            notice: None,
        });
        POPUP_OPEN.store(true, Ordering::Release);
        self.edit = TextEdit::default();
        self.edit.focused = true;
    }

    fn open_card(&mut self, id: u64, bot: String, words: String, initial: Option<String>) {
        self.open_popup(id, bot, words, false);
        if let Some(text) = initial {
            self.ask(text);
        }
    }

    /// Opens the floating popup in Spotlight-style Quick-Ask mode (no selected words required).
    fn open_quick_ask(&mut self, id: u64, bot: String) {
        self.open_popup(id, bot, String::new(), true);
    }

    /// Toggles Quick-Ask mode: closes the popup if Quick-Ask is already open; otherwise opens it
    /// centered near the upper third of `area` with the default askable Bot selected.
    /// Returns `true` when the popup is now open, `false` when closed/skipped.
    fn toggle_quick_ask(&mut self, shown: Shown, area: [f32; 4], tx: &mut rune::Tx) -> bool {
        if self.card.as_ref().is_some_and(|card| card.quick_ask) {
            self.hide();
            return false;
        }
        self.apply_shown(shown, tx);
        let Some((bot, _)) = selection_bar::quick_ask_default_bot(&self.view) else {
            self.hide();
            return false;
        };
        if let Some(prev) = self.card.take()
            && let Some(main) = &self.main
        {
            let prev_id = prev.id;
            main.update(move |s, _| {
                if s.aside.as_ref().is_some_and(|aside| aside.id == prev_id) {
                    s.aside = None;
                }
            });
        }
        let aside_id = selection_bar::next_aside_id();
        self.open_quick_ask(aside_id, bot);
        let [x, y] = quick_ask_spot(area);
        if let Some(win) = &self.win {
            #[cfg(target_os = "windows")]
            record_popup_hwnd(win);
            win.place(
                rune::DisplayTarget::Primary,
                OverlayPlacement::Rect {
                    x,
                    y,
                    width: QUICK_ASK_CARD.0,
                    height: QUICK_ASK_CARD.1,
                },
            );
            win.show();
            win.focus();
        }
        true
    }

    /// Switches the target Bot inside Quick-Ask mode. If a previous turn was already sent in this
    /// popup, starts a fresh session for the newly chosen Bot.
    fn select_bot(&mut self, bot: String) {
        let valid = self
            .view
            .bots
            .iter()
            .any(|b| b["id"] == bot.as_str() && selection_bar::askable(b));
        if !valid {
            return;
        }
        let Some(card) = self.card.as_mut() else {
            return;
        };
        if !card.quick_ask || card.asking || card.bot == bot {
            return;
        }
        if card.sent {
            let old_id = card.id;
            if let Some(main) = &self.main {
                main.update(move |s, _| {
                    if s.aside.as_ref().is_some_and(|aside| aside.id == old_id) {
                        s.aside = None;
                    }
                });
            }
            card.id = selection_bar::next_aside_id();
            card.answer = Answer::default();
            card.sent = false;
            card.notice = None;
        }
        card.bot = bot;
        self.edit.focused = true;
    }

    /// Cleans up state when the popup window closes (via UI or OS close).
    fn closed(&mut self) {
        POPUP_OPEN.store(false, Ordering::Release);
        #[cfg(target_os = "windows")]
        platform::set_popup_hwnd(0);
        self.text_menu = None;
        self.view.artwork.borrow_mut().clear();
        self.view.images = None;
        self.view.bots.clear();
        if let Some(card) = self.card.take() {
            self.edit = TextEdit::default();
            if let Some(main) = &self.main {
                let id = card.id;
                main.update(move |s, _| {
                    if s.aside.as_ref().is_some_and(|aside| aside.id == id) {
                        s.aside = None;
                    }
                });
            }
        }
    }

    /// Hides the popup window and clears its card; true when a card was open.
    fn hide(&mut self) -> bool {
        let had = self.card.is_some();
        self.closed();
        if let Some(win) = &self.win {
            win.hide();
        }
        had
    }

    /// Hides the popup only if it is currently showing a Quick-Ask card.
    fn hide_if_quick_ask(&mut self) -> bool {
        self.card.as_ref().is_some_and(|card| card.quick_ask) && self.hide()
    }

    /// Asks the main window to send `text`, quoting the words the first time (when not in
    /// Quick-Ask mode). The line keeps it, and the quote stays owed, until the backend has it:
    /// [`Bar::sync`] brings the answer.
    fn ask(&mut self, text: String) {
        let (Some(card), Some(main), Some(popup_app)) =
            (&mut self.card, &self.main, self.self_app.clone())
        else {
            return;
        };
        if card.asking {
            return;
        }
        card.asking = true;
        card.question = text.clone();
        let (id, bot, words, quote) = (
            card.id,
            card.bot.clone(),
            card.words.clone(),
            !card.quick_ask && !card.sent,
        );
        main.update(move |s, _| {
            // Refused before it went: the controller would have dropped it.
            if let Err(why) = selection_bar::ask_aside(s, id, &bot, &words, &text, quote) {
                popup_app.update(move |popup, _| popup.asked(id, Err(why)));
            }
        });
    }

    /// What became of the question: sent clears the line, failed keeps it there with why.
    fn asked(&mut self, id: u64, result: Result<(), String>) {
        let Some(card) = self.card.as_mut().filter(|card| card.id == id) else {
            return;
        };
        card.asking = false;
        let text = std::mem::take(&mut card.question);
        match result {
            Ok(()) => {
                card.sent = true;
                card.notice = None;
                if self.edit.text.trim() == text {
                    let focused = self.edit.focused;
                    self.edit = TextEdit::default();
                    self.edit.focused = focused;
                }
            }
            Err(why) => {
                card.notice = Some(why);
                if self.edit.text.trim().is_empty() {
                    let focused = self.edit.focused;
                    self.edit = TextEdit::new(text);
                    self.edit.focused = focused;
                }
            }
        }
    }

    /// The question line sent: the first quotes the words, the rest follow on under it.
    fn send(&mut self) {
        let text = self.edit.text.trim().to_owned();
        if !text.is_empty() && self.edit.preedit().is_none() {
            self.ask(text);
        }
    }

    /// The whole chat in Genmubot, for going on there.
    fn open(&mut self) {
        let Some(bot) = self.card.as_ref().map(|card| card.bot.clone()) else {
            return;
        };
        self.hide();
        if let Some(main) = &self.main {
            main.update(move |s, _| s.select_main(bot));
            main.open();
        }
    }

    fn copy(&mut self, text: String) {
        if let Some(main) = &self.main {
            main.update(move |_, tx| tx.copy(text));
        }
    }

    fn open_url(&mut self, url: String) {
        let Some(main) = self.main.clone() else {
            return;
        };
        if let Some(path) = url.strip_prefix("genmubot-space:").map(str::to_owned) {
            self.hide();
            main.update(move |s, _| crate::view::space::go_to(s, &path));
            main.open();
        } else {
            main.update(move |s, _| s.dispatch(crate::model::Action::OpenUrl(url)));
        }
    }

    fn ask_cat(&mut self, question: String) {
        let Some(main) = self.main.clone() else {
            return;
        };
        self.hide();
        main.update(move |s, _| selection_bar::ask_cat(s, question));
        main.open();
    }
}

fn view(pick: &Pick, cx: &mut Cx<Pick>) -> El {
    crate::theme::observe(&pick.view, cx);
    let k = crate::theme::with_system(&pick.view, cx.system_dark());
    let mut items: Vec<El> = crate::view::selection_bar::buttons_in::<Pick>(&pick.view, &k)
        .into_iter()
        .map(|(id, e)| e.on_press(move |pick: &mut Pick| pick.press(&id)))
        .collect();
    if !items.is_empty() {
        if pick.leaves_out {
            items.push(
                selection_bar::leave_out(&k, &pick.app.1)
                    .on_press(|pick: &mut Pick| pick.leave_out()),
            );
        }
        items.push(selection_bar::dismiss(&k).on_press(|pick: &mut Pick| {
            pick.hide();
        }));
    }
    let bar = selection_bar::strip(items)
        .filter(|_| !pick.words.is_empty())
        .map(|bar| {
            face(bar, &pick.view, &k).on_layout(|pick: &mut Pick, [_, _, wide, _]| pick.fit(wide))
        });
    shell(bar)
}

fn face(bar: El, s: &State, k: &rune_kit::Kit) -> El {
    if !crate::theme::native_glass(s) {
        return crate::theme::surface(bar, s, k, 16);
    }
    bar.radius(crate::theme::radius::LG)
        .system_material(rune::SystemMaterial::Glass)
        .fill(crate::theme::sheet(s, k).alpha(0.85))
        .box_shadow(rune::Shadow {
            y: 6.0,
            blur: 18.0,
            color: rune::Color::BLACK.alpha(if k.dark { 0.45 } else { 0.16 }),
            ..Default::default()
        })
}

/// The bar as its window draws it where the system has no glass to give (the system's own
/// can't be drawn into a picture), for the `selection-bar` scene.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene(s: &State, k: &rune_kit::Kit) -> El {
    let items = selection_bar::buttons(s, k)
        .into_iter()
        .map(|(_, e)| e)
        .collect();
    shell(selection_bar::frame(s, k, items))
}

/// The overlay's root is stretched to its window, so the bar is a child of it, as wide as its
/// buttons, with room around it for its shadow.
fn shell(bar: Option<El>) -> El {
    rune::el().children(bar.map(|bar| bar.hit().absolute(PAD, PAD)))
}

fn popup_view(popup: &Popup, cx: &mut Cx<Popup>) -> El {
    crate::theme::observe(&popup.view, cx);
    let k = crate::theme::with_system(&popup.view, cx.system_dark());
    let Some(card) = &popup.card else {
        return rune::row();
    };
    let card_size = card.size();
    let window = selection_bar::Window {
        bot: &card.bot,
        words: &card.words,
        quick_ask: card.quick_ask,
        answer: &card.answer,
        sent: card.sent,
        asking: card.asking,
        edit: &popup.edit,
        size: [card_size.0 - 8.0, card_size.1 - 8.0],
        notice: card.notice.as_deref(),
    };
    let body = selection_bar::window(
        &popup.view,
        &k,
        window,
        |popup: &mut Popup| &mut popup.edit,
        |popup: &mut Popup, what| match what {
            selection_bar::Do::Open => popup.open(),
            selection_bar::Do::Close => {
                popup.hide();
            }
            selection_bar::Do::Send => popup.send(),
            selection_bar::Do::SelectBot(bot) => popup.select_bot(bot),
            selection_bar::Do::Copy(text) => popup.copy(text),
            selection_bar::Do::OpenUrl(url) => popup.open_url(url),
            selection_bar::Do::AskCat(question) => popup.ask_cat(question),
        },
    );
    let menu = popup.text_menu.as_ref().and_then(|menu| {
        menu.layer(
            &popup.view,
            &k,
            [card_size.0, card_size.1],
            menu.at(),
            |p: &mut Popup| {
                p.text_menu = None;
            },
        )
    });
    rune::el()
        .w_full()
        .h_full()
        .child(body.absolute(4.0, 4.0))
        .children(menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ask_popup_copies_a_reply_and_pastes_into_its_question() {
        let mut popup = Popup::empty();
        popup.open_card(1, "b".into(), "selection".into(), None);
        popup
            .card
            .as_mut()
            .unwrap()
            .answer
            .rows
            .push((false, "response".into(), false));
        let clipboard = rune::clipboard::memory();
        let mut rt = rune::Runtime::new(popup, popup_view, CARD, rune::Env::new(false, 1.0));
        rt.set_in_window_popup_menus(true);
        rt.set_on_popup_menu(Some(|popup: &mut Popup, request, _| {
            popup.text_menu = Some(crate::view::context_menu::TextMenu::new(request));
        }));
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);
        let right_click = |rt: &mut rune::Runtime<Popup>, x, y| {
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
            rt.frame(0.0);
            assert!(rt.find("standard-text-menu").is_some());
        };
        let pick = |rt: &mut rune::Runtime<Popup>, key| {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..4 {
                rt.frame(0.0);
            }
            assert!(rt.state.text_menu.is_none());
        };
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("response"))
            .unwrap()
            .rect;
        right_click(&mut rt, x + w.min(16.0) * 0.5, y + h * 0.5);
        pick(&mut rt, "context-item-0");
        assert_eq!(
            clipboard.text().as_deref().map(String::as_str),
            Some("response")
        );

        clipboard.set_text("Follow-up");
        let (x, y) = rt.find("aside-question").unwrap();
        right_click(&mut rt, x, y);
        pick(&mut rt, "context-item-2");
        assert_eq!(rt.state.edit.text, "Follow-up");
        assert!(rt.state.card.is_some());
    }

    #[test]
    fn the_bar_sits_under_the_pointer_and_stays_on_its_display() {
        let display = [0.0, 0.0, 1440.0, 900.0];
        // The bar itself starts 8 left of the pointer and 18 under it, as before.
        assert_eq!(spot([500.0, 300.0], display, 4), [476.0, 302.0, 416.0]);
        // Near the right and bottom edges, it moves left and goes above.
        let [x, y, wide] = spot([1430.0, 890.0], display, 4);
        assert_eq!(x + wide, 1440.0);
        assert_eq!(y + PAD + BAR, 890.0 - 8.0);
        // A second display left of the main one counts from its own edges.
        assert_eq!(
            spot([-1900.0, 40.0], [-1920.0, 0.0, 1920.0, 1080.0], 2)[0],
            -1920.0
        );
    }

    /// The bar was the overlay's root once, stretched to the window and cut off at its right
    /// and bottom edges.
    #[test]
    fn the_bar_is_as_wide_as_its_buttons_inside_its_window() {
        fn view(s: &State, cx: &mut Cx<State>) -> El {
            let k = crate::theme::with_system(s, cx.system_dark());
            let items = selection_bar::buttons_in::<State>(s, &k)
                .into_iter()
                .map(|(_, e)| e)
                .collect();
            shell(selection_bar::strip(items).map(|bar| face(bar, s, &k)))
        }
        let s = State {
            bots: vec![serde_json::json!({"id":"a","name":"小助手"})],
            selection_bar: ["ask", "translate", "explain", "copy"]
                .map(String::from)
                .to_vec(),
            ..State::default()
        };
        let [_, _, wide] = spot([500.0, 300.0], [0.0, 0.0, 1440.0, 900.0], 4);
        let mut rt = rune::Runtime::new(s, view, (wide, HEIGHT), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let bar = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("selection-bar"))
            .unwrap()
            .rect;
        let copy = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("selection-copy"))
            .unwrap()
            .rect;
        assert_eq!([bar[0], bar[1], bar[3]], [PAD, PAD, BAR]);
        // It ends 4 past its last button, well inside the window.
        assert_eq!(bar[0] + bar[2], copy[0] + copy[2] + 4.0);
        assert!(bar[0] + bar[2] <= wide - PAD);
    }

    #[test]
    fn popup_state_machine_clears_asking_on_error_and_ignores_stale_session_outcomes() {
        let mut popup = Popup::empty();
        popup.card = Some(Card {
            id: 7,
            bot: "b".into(),
            words: "相場".into(),
            quick_ask: false,
            answer: Answer::default(),
            sent: false,
            asking: true,
            question: "翻译成中文".into(),
            notice: None,
        });
        // An outcome from an earlier popup session must not touch the current card.
        popup.asked(6, Err("旧的错误".into()));
        assert!(popup.card.as_ref().unwrap().asking);
        assert_eq!(popup.card.as_ref().unwrap().notice, None);

        // Matching session error clears `asking`, shows the notice, and restores the question line.
        popup.asked(7, Err("现在发不出去，稍后再试".into()));
        let card = popup.card.as_ref().unwrap();
        assert!(!card.asking);
        assert!(!card.sent);
        assert_eq!(card.notice.as_deref(), Some("现在发不出去，稍后再试"));
        assert_eq!(popup.edit.text, "翻译成中文");

        // Retrying and succeeding clears the notice and marks `sent`.
        popup.card.as_mut().unwrap().asking = true;
        popup.card.as_mut().unwrap().question = "翻译成中文".into();
        popup.asked(7, Ok(()));
        let card = popup.card.as_ref().unwrap();
        assert!(!card.asking);
        assert!(card.sent);
        assert_eq!(card.notice, None);
        assert!(popup.edit.text.is_empty());
    }

    #[test]
    fn should_listen_gates_selection_on_trust_without_blocking_quick_ask_hotkey() {
        // Quick-Ask listens independently when selection_anywhere is OFF and without Accessibility.
        assert_eq!(
            should_listen(false, true, true, false, false),
            (false, true)
        );
        assert_eq!(should_listen(false, true, true, false, true), (false, true));
        // Selection bar requires both Accessibility trust and a non-empty bar.
        assert_eq!(should_listen(true, true, true, true, false), (false, true));
        assert_eq!(
            should_listen(true, false, true, true, false),
            (false, false)
        );
        assert_eq!(
            should_listen(true, false, true, false, true),
            (false, false)
        );
        assert_eq!(should_listen(true, false, true, true, true), (true, false));
        // Both ON & trusted -> both active.
        assert_eq!(should_listen(true, true, true, true, true), (true, true));
        // Both OFF or not ready -> neither listens.
        assert_eq!(
            should_listen(false, false, true, true, true),
            (false, false)
        );
        assert_eq!(should_listen(true, true, false, true, true), (false, false));
    }

    #[test]
    fn quick_ask_spot_centers_near_upper_third_and_clamps_to_screen_bounds() {
        // Primary 1440x900 display: horizontally centered, y at 22%.
        let [x, y] = quick_ask_spot([0.0, 0.0, 1440.0, 900.0]);
        assert_eq!(x, (1440.0 - QUICK_ASK_CARD.0) * 0.5);
        assert!((y - 900.0 * 0.22).abs() < 0.01, "y={y}");

        // Secondary display to the left with negative x coordinates.
        let [lx, ly] = quick_ask_spot([-1920.0, 0.0, 1920.0, 1080.0]);
        assert_eq!(lx, -1920.0 + (1920.0 - QUICK_ASK_CARD.0) * 0.5);
        assert!((ly - 1080.0 * 0.22).abs() < 0.01, "ly={ly}");

        // Secondary display offset in both x and y.
        let [rx, ry] = quick_ask_spot([1440.0, 200.0, 1920.0, 1080.0]);
        assert_eq!(rx, 1440.0 + (1920.0 - QUICK_ASK_CARD.0) * 0.5);
        assert!((ry - (200.0 + 1080.0 * 0.22)).abs() < 0.01, "ry={ry}");

        // Small monitor narrower/shorter than popup: clamps cleanly without panicking.
        let [sx, sy] = quick_ask_spot([10.0, 20.0, 360.0, 280.0]);
        assert_eq!([sx, sy], [18.0, 28.0]);

        // Tight monitor just larger than popup: stays within bottom/right 8pt margin.
        let [tx, ty] = quick_ask_spot([0.0, 0.0, 460.0, 360.0]);
        assert!(tx >= 8.0 && tx + QUICK_ASK_CARD.0 <= 452.0, "tx={tx}");
        assert!(ty >= 8.0 && ty + QUICK_ASK_CARD.1 <= 352.0, "ty={ty}");
    }

    #[test]
    fn quick_ask_popup_toggles_selects_bots_and_operates_independently_of_selection_bar() {
        // Quick-Ask listens independently when selection_anywhere is OFF (even with empty bar).
        assert_eq!(should_listen(false, true, true, false, true), (false, true));
        // Selection bar listens independently when quick_ask_hotkey is OFF.
        assert_eq!(should_listen(true, false, true, true, true), (true, false));
        // Both OFF -> unhooks completely.
        assert_eq!(
            should_listen(false, false, true, true, true),
            (false, false)
        );
        // Not ready -> neither listens; untrusted -> Quick-Ask still listens, selection waits.
        assert_eq!(should_listen(true, true, false, true, true), (false, false));
        assert_eq!(should_listen(true, true, true, true, false), (false, true));

        let mut popup = Popup::empty();
        let shown = Shown {
            look: Look::of(&State::default()),
            picks: vec!["bot:beta".into()],
            bots: vec![
                serde_json::json!({"id": "alpha", "name": "Alpha", "used": 10}),
                serde_json::json!({"id": "beta", "name": "Beta", "used": 1}),
            ],
            language: "zh".into(),
            send_key: "enter".into(),
        };
        let area = [0.0, 0.0, 1440.0, 900.0];
        let mut tx = rune::Tx::default();

        // First toggle opens Quick-Ask using the configured `bot:beta` pick, focused, no words.
        assert!(popup.toggle_quick_ask(shown.clone(), area, &mut tx));
        let card = popup.card.as_ref().expect("quick-ask card open");
        assert!(card.quick_ask);
        assert_eq!(card.bot, "beta");
        assert!(card.words.is_empty());
        assert!(popup.edit.focused);

        // Switching Bot before sending updates target in place.
        popup.select_bot("alpha".into());
        assert_eq!(popup.card.as_ref().unwrap().bot, "alpha");

        // Switching Bot after a turn was sent starts a fresh session for the new Bot.
        let old_id = popup.card.as_ref().unwrap().id;
        popup.card.as_mut().unwrap().sent = true;
        popup
            .card
            .as_mut()
            .unwrap()
            .answer
            .rows
            .push((false, "reply".into(), false));
        popup.select_bot("beta".into());
        let switched = popup.card.as_ref().unwrap();
        assert_eq!(switched.bot, "beta");
        assert_ne!(switched.id, old_id);
        assert!(!switched.sent);
        assert!(switched.answer.rows.is_empty());

        // Second toggle closes Quick-Ask cleanly.
        assert!(!popup.toggle_quick_ask(shown.clone(), area, &mut tx));
        assert!(popup.card.is_none());

        // Pressing Quick-Ask while a regular selection card is open switches to Quick-Ask mode.
        popup.open_card(99, "alpha".into(), "quoted".into(), None);
        assert!(!popup.card.as_ref().unwrap().quick_ask);
        assert!(popup.toggle_quick_ask(shown, area, &mut tx));
        let replaced = popup.card.as_ref().unwrap();
        assert!(replaced.quick_ask);
        assert!(replaced.words.is_empty());
        assert_eq!(replaced.bot, "beta");
    }

    #[test]
    fn selection_bar_follows_app_theme_and_tints_glass_with_sheet_fill() {
        let mut app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let main = app.handle();
        let popup_spec = rune::AppSpec::new(POPUP_NAME, CARD, Popup::empty, popup_view);
        let (popup_app, popup_win) = app.window(rune::WindowSpec::from_app(
            "test-popup",
            App::new(popup_spec),
        ));
        let pick = Pick {
            view: State {
                theme_mode: "light".into(),
                glass_mode: "flow".into(),
                selection_bar: vec!["copy".into()],
                ..State::default()
            },
            wake: None,
            main,
            handle: None,
            popup_app,
            popup_win,
            words: "selected text".into(),
            app: (String::new(), String::new()),
            leaves_out: false,
            at: [0.0; 2],
            area: [0.0; 4],
            placed: [0.0; 3],
        };
        // System is dark, but App theme is explicitly light: bar must follow App theme!
        let mut rt = rune::Runtime::new(pick, view, (320.0, 96.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let bar = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("selection-bar"))
            .expect("selection-bar rendered");
        let k = crate::theme::with_system(&rt.state.view, true);
        assert!(!k.dark, "explicit light app theme overrides dark system");
        if crate::theme::native_glass(&rt.state.view) {
            let expected = crate::theme::sheet(&rt.state.view, &k).alpha(0.85);
            assert!(
                (bar.fill.a - expected.a).abs() < 0.01
                    && (bar.fill.r - expected.r).abs() < 0.01
                    && (bar.fill.g - expected.g).abs() < 0.01
                    && (bar.fill.b - expected.b).abs() < 0.01,
                "expected 85% light sheet fill {expected:?}, got {:?}",
                bar.fill
            );
        } else {
            assert_eq!(bar.fill, crate::theme::sheet(&rt.state.view, &k));
        }
        rt.set_system_reduced_transparency(true);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let bar = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("selection-bar"))
            .unwrap();
        assert_eq!(bar.fill, crate::theme::sheet(&rt.state.view, &k));
    }

    #[test]
    fn the_ask_popup_follows_the_systems_transparency_setting() {
        let mut popup = Popup::empty();
        popup.open_card(1, "b".into(), "selection".into(), None);
        let mut rt = rune::Runtime::new(popup, popup_view, CARD, rune::Env::new(false, 1.0));
        for on in [true, false] {
            rt.set_system_reduced_transparency(on);
            rt.frame(0.0);
            assert_eq!(crate::theme::system_opaque(&rt.state.view), on);
        }
    }

    #[test]
    fn popup_receives_send_key_and_external_bar_dismiss_does_not_leave_app_out() {
        let mut app = App::new(crate::app_spec::workbench(|_, _, _| false));
        let main = app.handle();
        let popup_spec = rune::AppSpec::new(POPUP_NAME, CARD, Popup::empty, popup_view);
        let (popup_app, popup_win) = app.window(rune::WindowSpec::from_app(
            "test-popup",
            App::new(popup_spec),
        ));

        // 1. `Popup::apply_shown` propagates `send_key = "mod"` into `popup.view.send_key`.
        let popup = Popup::empty();
        let shown = Shown {
            look: Look::of(&State::default()),
            picks: vec!["copy".into()],
            bots: Vec::new(),
            language: "zh".into(),
            send_key: "mod".into(),
        };
        let mut rt_popup = rune::Runtime::new(popup, popup_view, CARD, rune::Env::new(false, 1.0));
        rt_popup.update(|p, tx| p.apply_shown(shown, tx));
        rt_popup.frame(0.0);
        assert_eq!(rt_popup.state.view.send_key, "mod");

        // 2. External bar renders both `selection-dismiss` (labeled "Close") and
        //    `selection-leave-out`; clicking `selection-dismiss` hides without calling leave_out.
        let pick = Pick {
            view: State {
                selection_bar: vec!["copy".into()],
                send_key: "mod".into(),
                ..State::default()
            },
            wake: None,
            main,
            handle: None,
            popup_app,
            popup_win,
            words: "selected text".into(),
            app: ("com.example.Notes".into(), "Notes".into()),
            leaves_out: true,
            at: [0.0; 2],
            area: [0.0, 0.0, 1440.0, 900.0],
            placed: [0.0, 0.0, 400.0],
        };
        let mut rt = rune::Runtime::new(pick, view, (480.0, 96.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("selection-leave-out").is_some());
        let dismiss_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("selection-dismiss"))
            .expect("selection-dismiss button rendered");
        assert_eq!(
            dismiss_el.label.as_deref(),
            Some(crate::theme::tr("关闭面板").as_str())
        );
        let (dx, dy) = rt.find("selection-dismiss").unwrap();
        rt.pointer_down(dx, dy);
        rt.pointer_up(dx, dy);
        rt.frame(0.0);
        assert!(rt.state.words.is_empty(), "dismiss hides bar");
        // Verify initial spot width accounts for the dismiss button (+1).
        let [_, _, w1] = spot([100.0, 100.0], [0.0, 0.0, 1440.0, 900.0], 2);
        let [_, _, w2] = spot([100.0, 100.0], [0.0, 0.0, 1440.0, 900.0], 3);
        assert!(w2 > w1);
    }
}
