//! Desktop integration is optional and is never initialized for a headless fixture.
//! Closing a Rune window is handled by `.keep_running().release_gpu_when_closed()`;
//! explicit Quit uses the handle, and returns from the event loop before shutdown.
#[cfg(any(target_os = "macos", target_os = "windows"))]
use crate::model::JsonExt;
use crate::model::State;
use rune::{AppHandle, Tx};
use serde_json::Value;
use std::{
    cell::RefCell,
    path::Path,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod accounts;
#[cfg(target_os = "macos")]
pub mod applications;
pub mod autostart;
pub mod configuration;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod content;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub mod content {
    pub use crate::content_host::Request;

    pub(crate) fn receipt_route(id: i64) -> Result<String, String> {
        crate::hooks::default_hooks()
            .decorators()
            .receipt_route(id)
            .ok_or_else(|| "暂不支持预览此附件。".into())
    }
}
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) mod anywhere;
pub mod downloads;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) mod edge;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod instance;
pub mod notifications;
#[cfg(updates)]
mod release_notes;
#[cfg(any(updates, target_os = "ios", target_os = "android"))]
#[cfg_attr(not(updates), allow(dead_code))]
mod signed;
#[cfg(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "ios",
    target_os = "android"
))]
pub(crate) mod speech;
#[cfg(any(updates, target_os = "ios", target_os = "android"))]
#[cfg_attr(not(updates), allow(dead_code))]
pub mod text;
#[cfg(updates)]
pub(crate) mod updater;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) mod window_size;
#[cfg(windows)]
pub(crate) mod windows_chrome;

// These tests install an overlay in the process-wide dictionary.
#[cfg(test)]
pub(crate) static TEXT_OVERLAY_TEST_LOCK: Mutex<()> = Mutex::new(());

/// A desktop shortcut has no console. Give Rune's native diagnostics a local
/// destination without replacing stderr explicitly supplied by a parent process.
#[cfg(all(windows, not(test)))]
pub fn log_window_startup() -> std::io::Result<()> {
    use std::{
        fs::{self, OpenOptions},
        io::{self, Write},
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, IntoRawHandle},
        },
        path::PathBuf,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::FILE_SHARE_READ,
        System::Console::{GetStdHandle, STD_ERROR_HANDLE, SetStdHandle},
    };

    // SAFETY: this runs on the main thread before the app starts any workers.
    let stderr = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if !stderr.is_null() && stderr != INVALID_HANDLE_VALUE {
        return Ok(());
    }
    let Some(directory) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return Ok(());
    };
    let directory = directory.join("Genmubot Rune");
    fs::create_dir_all(&directory)?;
    let mut log = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .share_mode(FILE_SHARE_READ)
        .open(directory.join("startup.log"))?;
    writeln!(log, "Genmubot Rune starting")?;
    // SAFETY: a successful call needs this file handle for the rest of the process.
    if unsafe { SetStdHandle(STD_ERROR_HANDLE, log.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _ = log.into_raw_handle();
    Ok(())
}

#[cfg(windows)]
#[path = "window_icon.rs"]
mod window_icon;
#[cfg(windows)]
pub use window_icon::set_window_icon;

struct Desktop {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    tray: Tray,
    _handle: AppHandle<State>,
    autostart: autostart::Autostart,
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    accounts: accounts::Accounts,
    /// The window moved to another account, whose worker is yet to start.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    arriving: bool,
    #[cfg(updates)]
    pending_start: Option<configuration::Configuration>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    next_usage: Instant,
    /// The CLI jobs last seen finished: a new one reads the usage limits at once.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    finished_jobs: String,
    #[cfg(updates)]
    updater: updater::Updater,
    #[cfg(updates)]
    next_update: Instant,
    /// The start found tasks an earlier run left going: it neither waits for the update check
    /// nor installs, which would stop them. The update follows once nothing runs.
    #[cfg(updates)]
    left_working: bool,
    /// Started in the tray at login: the updated app reopens there too.
    #[cfg(updates)]
    background: bool,
    #[cfg(target_os = "linux")]
    hidden_since: Option<std::time::Instant>,
    /// A hidden start shows its window once when the startup update fails.
    #[cfg(updates)]
    gate_revealed: bool,
    /// The exact backend session retired for an automatic install still eligible to quit.
    #[cfg(updates)]
    auto_install: Option<u32>,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
struct Tray {
    icon: tray_icon::TrayIcon,
    open: tray_icon::menu::MenuItem,
    quit: tray_icon::menu::MenuItem,
    /// In the menu while tasks run or may run: quitting alone lets them finish.
    stop: tray_icon::menu::MenuItem,
    /// Tasks run in the window's account, or an earlier app left some going in any.
    working: bool,
    stoppable: bool,
    #[cfg(updates)]
    update: Option<tray_icon::menu::MenuItem>,
    #[cfg(updates)]
    update_phase: Option<updater::Phase>,
    usage: Value,
    language: &'static str,
}

thread_local! {
    static DESKTOP: RefCell<Option<Desktop>> = const { RefCell::new(None) };
    static NATIVE_WINDOW: RefCell<Option<rune::WindowHandle>> = const { RefCell::new(None) };
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    static EDGE: RefCell<Option<edge::Bar>> = const { RefCell::new(None) };
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    static ANYWHERE: RefCell<Option<anywhere::Bar>> = const { RefCell::new(None) };
    #[cfg(updates)]
    static NEXT_INSTALL: RefCell<Option<updater::InstallRequest>> = const { RefCell::new(None) };
}
static LIVE: AtomicBool = AtomicBool::new(false);
static FOCUSED: AtomicBool = AtomicBool::new(true);
/// The main workbench window itself is focused (excludes secondary popup windows).
#[cfg(any(target_os = "macos", target_os = "windows"))]
static MAIN_FOCUSED: AtomicBool = AtomicBool::new(false);
/// Whether the workbench is on screen, including the phone's foreground state.
static SHOWN: AtomicBool = AtomicBool::new(true);

#[derive(Default)]
struct Monitor {
    session: Option<u32>,
    observer: notifications::Observer,
}

fn monitor() -> &'static Mutex<Monitor> {
    static MONITOR: OnceLock<Mutex<Monitor>> = OnceLock::new();
    MONITOR.get_or_init(|| Mutex::new(Monitor::default()))
}

fn notification_error() -> &'static Mutex<Option<String>> {
    static ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    ERROR.get_or_init(|| Mutex::new(None))
}

/// The usage bar and selection toolbar hold no native window or GPU resources until shown.
/// Install them on the event loop thread before it runs, for a real profile only.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn install_edge(app: &mut rune::App<State>, handle: AppHandle<State>, profile: &Path) {
    let picker = anywhere::install(app, handle.clone(), profile);
    ANYWHERE.with(|slot| *slot.borrow_mut() = Some(picker));
    let bar = edge::install(app, handle, profile);
    EDGE.with(|slot| *slot.borrow_mut() = Some(bar));
}

/// The usage bar over a scene's live window, to look at it with the scene's sample limits.
#[cfg(all(feature = "fixtures", any(target_os = "macos", target_os = "windows")))]
pub fn install_scene_edge(app: &mut rune::App<State>, handle: AppHandle<State>) {
    let profile = std::env::temp_dir().join("genmubot-scene-edge");
    let _ = std::fs::create_dir_all(&profile);
    let bar = edge::install(app, handle, &profile);
    EDGE.with(|slot| *slot.borrow_mut() = Some(bar));
}

/// The main conversation of a member's private team Bot is the shared one.
fn open_tab(bot: &Value, tab: Option<String>) -> Option<String> {
    let shared = bot["team"]["private"] == true && bot["team"]["role"] != "admin";
    if shared && tab.as_deref() == Some("") {
        return Some(crate::composition::SHARED_CHAT_THREAD.into());
    }
    tab
}

/// Sends what was typed into a notification to the conversation it names. Neither the window nor
/// the open conversation changes.
fn reply_to(
    state: &mut State,
    notice: &str,
    target: notifications::Target,
    reply: notifications::Reply,
    text: &str,
) {
    let tab = match state.bots.iter().find(|bot| bot["id"] == target.bot) {
        Some(bot) => open_tab(bot, target.tab),
        None => target.tab,
    };
    let scope = crate::composition::Scope::new(reply.session, target.bot, tab.as_deref());
    crate::view::quick_action::reply(state, notice, scope, reply.question, text);
}

/// Opens the conversation a native notification points at.
fn go_to(state: &mut State, target: notifications::Target) {
    if state.fixture || !state.ready {
        return;
    }
    let Some(bot) = state.bots.iter().find(|bot| bot["id"] == target.bot) else {
        return;
    };
    let tab = open_tab(bot, target.tab);
    state.panel = None;
    crate::view::stage::close(state);
    match tab.as_deref() {
        Some("") => state.select_main(target.bot),
        Some(_) => state.select_bot_in(target.bot, tab),
        None => crate::view::sidebar::select_status_bot(state, &target.bot),
    }
}

/// Call on Rune's UI thread after its event loop starts, for a real profile only.
/// This creates a tray and installs click routing; it never enables notifications,
/// posts a banner, or registers a login item. Keep an `instance::Instance` separately.
pub fn init(handle: AppHandle<State>, config: &configuration::Configuration) -> Result<(), String> {
    if DESKTOP.with(|slot| slot.borrow().is_some()) {
        return Ok(());
    }
    let profile = config
        .profile()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let autostart = std::env::current_exe()
        .map_err(|error| error.to_string())
        .and_then(|exe| autostart::Autostart::with_port(&profile, &exe, config.port()));
    let (autostart, enabled, startup_error) = match autostart {
        Ok(value) => match value.is_enabled() {
            Ok(enabled) => (value, Some(enabled), None),
            Err(error) => (value, None, Some(error)),
        },
        Err(error) => (autostart::Autostart::disabled(), None, Some(error)),
    };
    let available = enabled.is_some() && autostart.available();
    // A login item keeps the path it was written with; follow the app when it moved. Gatekeeper's
    // temporary copy of an unmoved download is not a path to keep.
    let translocated = std::env::current_exe()
        .is_ok_and(|exe| exe.to_string_lossy().contains("/AppTranslocation/"));
    if enabled == Some(true) && !translocated {
        let _ = autostart.explicit_user_set_enabled(true);
    }
    handle.update(move |state, _| {
        state.autostart_available = available;
        state.autostart = enabled.unwrap_or(false);
        if let Some(error) = startup_error {
            state.error = Some(error);
        }
    });
    #[cfg(updates)]
    let updater = {
        let wake = handle.clone();
        updater::Updater::open(
            &profile,
            config.port(),
            option_env!("GENMUBOT_DESKTOP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
            // The phase lives outside State; commit the view when it changes.
            move || wake.update(|_, _| {}),
        )
    };
    #[cfg(updates)]
    let update_enabled = !matches!(updater.phase(), updater::Phase::Disabled);
    #[cfg(updates)]
    if update_enabled
        && let Some(notes) = release_notes::unseen(
            &profile.join("updates"),
            option_env!("GENMUBOT_DESKTOP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
        )
    {
        handle.update(move |state, _| state.release_notes = Some(notes));
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let tray = make_tray(&handle, &profile, update_enabled)?;
    let click_handle = handle.clone();
    notifications::native::install_click_handler(move |click| {
        use notifications::native::Click;
        if !LIVE.load(Ordering::Acquire) {
            return;
        }
        match click {
            Click::Open { target, token } if target.is_valid() => {
                // A removed Bot can no longer be selected, but its banner still opens the app.
                // Without a token this is open().
                click_handle.activate(token);
                click_handle.update(move |state, _| go_to(state, target));
            }
            Click::Open { .. } => {}
            Click::Reply {
                notice,
                target,
                reply,
                text,
            } => {
                click_handle.update(move |state, _| reply_to(state, &notice, target, reply, &text))
            }
        }
    });
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let accounts = accounts::Accounts::open(config);
    DESKTOP.with(|slot| {
        *slot.borrow_mut() = Some(Desktop {
            #[cfg(updates)]
            left_working: accounts.left_working(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            tray,
            _handle: handle,
            autostart,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            accounts,
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            arriving: false,
            #[cfg(updates)]
            pending_start: Some(config.clone()),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            next_usage: Instant::now(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            finished_jobs: String::new(),
            #[cfg(updates)]
            updater,
            #[cfg(updates)]
            next_update: Instant::now() + Duration::from_secs(60),
            #[cfg(updates)]
            background: config.background(),
            #[cfg(target_os = "linux")]
            hidden_since: config.background().then(std::time::Instant::now),
            #[cfg(updates)]
            gate_revealed: false,
            #[cfg(updates)]
            auto_install: None,
        })
    });
    LIVE.store(true, Ordering::Release);
    #[cfg(updates)]
    DESKTOP.with(|slot| {
        if let Some(desktop) = slot.borrow_mut().as_mut() {
            let startup_updates = crate::hooks::default_hooks()
                .policy()
                .startup_updates_enabled;
            if startup_updates {
                desktop.updater.check();
            }
            // Pre-spawn the bundled local server only when no mandatory cold-start update gate
            // is active (OSS or unpackaged dev builds). Packaged enterprise builds must wait for
            // the startup update check to finish via `take_backend_start` -> `start_account`.
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if should_prespawn_backend(
                startup_updates,
                updates_expected(),
                matches!(desktop.updater.phase(), updater::Phase::Ready(_)),
            ) {
                let hot = desktop
                    .updater
                    .backend()
                    .map(|backend| (backend.build, backend.file));
                let _ = desktop.accounts.start(hot);
            }
        }
    });
    Ok(())
}

pub(crate) fn return_to_window() {
    DESKTOP.with(|slot| {
        if let Some(desktop) = slot.borrow().as_ref() {
            desktop._handle.open();
        }
    });
}

/// Starts the backends of the signed-in accounts and puts the window on its own.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn start_account(desktop: &mut Desktop, state: &mut State) {
    #[cfg(updates)]
    let hot = desktop
        .updater
        .backend()
        .map(|backend| (backend.build, backend.file));
    #[cfg(not(updates))]
    let hot = None;
    let backend = desktop.accounts.start(hot);
    let wake = desktop._handle.clone();
    match crate::controller::start(
        desktop.accounts.profile().to_owned(),
        desktop.accounts.port(),
        backend,
        std::sync::Arc::clone(&state.hooks),
        move || wake.wake(),
    ) {
        Ok(bridge) => state.bridge = Some(bridge),
        Err(error) => {
            state.status = error.clone();
            state.error = Some(error);
        }
    }
    state.accounts = desktop.accounts.others();
    state.signed_out_accounts = desktop.accounts.signed_out();
    state.recovering_account = desktop.accounts.is_signed_out();
}

/// Without an update channel nothing holds the start back.
#[cfg(not(any(updates, target_os = "ios", target_os = "android")))]
pub fn start(state: &mut State) {
    DESKTOP.with(|slot| {
        if let Some(desktop) = slot.borrow_mut().as_mut()
            && state.bridge.is_none()
        {
            start_account(desktop, state);
        }
    });
}

/// Whoever signed in to the window's account, or nobody now.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn account_named(name: Option<&str>) {
    DESKTOP.with(|slot| {
        if let Some(desktop) = slot.borrow().as_ref() {
            desktop.accounts.named(name);
        }
    });
}

/// Update the account's display label from its team profile.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn account_labeled(label: &str) {
    DESKTOP.with(|slot| {
        if let Some(desktop) = slot.borrow().as_ref() {
            desktop.accounts.labeled(label);
        }
    });
}

/// The avatar the window's account has now, for the list of accounts.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn account_pictured(avatar: Option<&str>) {
    DESKTOP.with(|slot| {
        if let Some(desktop) = slot.borrow().as_ref() {
            desktop.accounts.pictured(avatar);
        }
    });
}

/// The window moves to another account. The one it leaves keeps running in the background;
/// nothing of it stays on screen or in the window's state.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn switch_account(state: &mut State) -> bool {
    DESKTOP.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(desktop) = slot.as_mut() else {
            return false;
        };
        if let Some(request) = state.account_request.take()
            && state.bridge.is_some()
        {
            crate::view::quick_action::reset(state);
            crate::controller::flush_preferences(state);
            crate::controller::save_snapshot_if_ready(state);
            let bridge = &mut state.bridge;
            // A backend update its worker never switched to is offered to the account's next.
            #[cfg(updates)]
            if bridge
                .as_ref()
                .is_some_and(crate::controller::Bridge::backend_offered)
            {
                *desktop.accounts.build() = None;
            }
            if let Err(error) = desktop.accounts.switch(request, || {
                bridge.take().and_then(crate::controller::Bridge::release)
            }) {
                state.error = Some(error);
                return true;
            }
            // Each backend counts its own sessions.
            *monitor().lock().unwrap_or_else(|error| error.into_inner()) = Monitor::default();
            notifications::native::withdraw_replies();
            notifications::native::clear_routes();
            content::invalidate();
            downloads::invalidate();
            crate::mail_operations::invalidate();
            #[cfg(updates)]
            {
                desktop.auto_install = None;
            }
            let old = std::mem::take(state);
            *state = State {
                #[cfg(windows)]
                caption_window: old.caption_window,
                autostart: old.autostart,
                autostart_available: old.autostart_available,
                // The words on screen stay in it until the account's own setting loads.
                language: old.language,
                update_notice: old.update_notice,
                dismissed_update: old.dismissed_update,
                update_percent: old.update_percent,
                release_notes: old.release_notes,
                crash_reports: old.crash_reports,
                crash_dir: old.crash_dir,
                usage_stats: old.usage_stats,
                usage_dir: old.usage_dir,
                images: old.images,
                // This computer's setting, not the account's: left out, the bar would read the
                // default as a flip and delete its saved switch.
                usage_edge: old.usage_edge,
                selection_anywhere: old.selection_anywhere,
                selection_rules: old.selection_rules,
                selection_trusted: old.selection_trusted,
                quick_ask_hotkey: old.quick_ask_hotkey,
                onboarding: if matches!(request, crate::model::AccountRequest::Relogin(_)) {
                    crate::onboarding::Onboarding::relogin(desktop.accounts.signed_out_email())
                } else {
                    crate::onboarding::Onboarding::desktop()
                },
                ..State::default()
            };
            crate::controller::restore_look(state, desktop.accounts.profile());
            if matches!(request, crate::model::AccountRequest::Switch(_))
                && !crate::onboarding::first_run(desktop.accounts.profile())
            {
                crate::controller::restore_snapshot(state, desktop.accounts.profile());
            }
            desktop.arriving = true;
        }
        // The account's last worker saves what it was handed before the next one reads it.
        if desktop.arriving && desktop.accounts.settled() {
            desktop.arriving = false;
            start_account(desktop, state);
            return true;
        }
        desktop.arriving
    })
}

/// Compose with `controller::poll`, including when the window is closed. The timer
/// keeps focus current without a UI redraw, and wakes a parked Rune app to drain IO.
pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    if state.fixture || !LIVE.load(Ordering::Acquire) {
        // A scene's usage bar, when [`install_scene_edge`] put one up.
        #[cfg(all(feature = "fixtures", any(target_os = "macos", target_os = "windows")))]
        EDGE.with(|slot| {
            if let Some(bar) = slot.borrow_mut().as_mut() {
                bar.sync(state);
            }
        });
        return false;
    }
    // Linux has no app-wide focus query: it keeps what Rune's on_focus reports.
    #[cfg(not(target_os = "linux"))]
    FOCUSED.store(notifications::native::app_focused(), Ordering::Release);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let now_visible = visible();
        if !SHOWN.swap(now_visible, Ordering::AcqRel) && now_visible && state.ready {
            crate::view::island_dock::sync(state);
        }
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let mut changed = switch_account(state);
    // Linux has no tray. Give the live list time to load on login, but never
    // leave an unreachable app after a failed start or removal of the last pane.
    #[cfg(target_os = "linux")]
    DESKTOP.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(desktop) = slot.as_mut() else { return };
        if let Some(since) = desktop.hidden_since {
            if desktop._handle.is_visible() {
                desktop.hidden_since = None;
            } else if !state.island_dock.has_live_window()
                && state.popouts.top().is_none()
                && (state.bots_loaded && state.ready && !state.snapshot_preview
                    || state.fatal.is_some()
                    || state.onboarding.active() && !state.onboarding.is_quiet_startup()
                    || since.elapsed() >= Duration::from_secs(15))
            {
                desktop.hidden_since = None;
                desktop._handle.open();
            }
        }
    });
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let mut changed = false;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    DESKTOP.with(|slot| {
        if let Some(desktop) = slot.borrow_mut().as_mut() {
            let language = genmubot_client_core::i18n::current();
            if desktop.tray.language != language {
                desktop.tray.language = language;
                desktop
                    .tray
                    .open
                    .set_text(genmubot_client_core::i18n::t("打开 Genmubot", &[]));
                desktop.tray.set_quit_text();
            }
            // Known limit: whether another account's backend has tasks is not known here, so with
            // several running the item is always there; ask each backend if that is in the way.
            let working = crate::view::tasks_running(state) || desktop.accounts.left_at_work();
            let stoppable = working || !desktop.accounts.alone();
            if (desktop.tray.working, desktop.tray.stoppable) != (working, stoppable) {
                desktop.tray.working = working;
                desktop.tray.stoppable = stoppable;
                desktop.tray.set_quit_text();
                desktop.tray.set_menu();
            }
            let finished = finished_jobs(&state.boot);
            if desktop.finished_jobs != finished {
                desktop.finished_jobs = finished;
                desktop.next_usage = Instant::now();
            }
            if state.ready && Instant::now() >= desktop.next_usage {
                desktop.next_usage = Instant::now() + Duration::from_secs(60);
                state.dispatch(crate::model::Action::ReadPanel(
                    crate::model::USAGE_LIMITS.into(),
                ));
                if state.moves_bots() {
                    state.dispatch(crate::model::Action::ReadPanel("/computers".into()));
                }
                if state.moves_bots() && state.usage_edge_computer.is_some() {
                    state.dispatch(crate::model::Action::ReadPanel(state.edge_limits()));
                }
            }
            let usage = state
                .panel_cache
                .get(crate::model::USAGE_LIMITS)
                .unwrap_or(&Value::Null);
            desktop.tray.set_usage(usage);
            EDGE.with(|slot| {
                if let Some(bar) = slot.borrow_mut().as_mut() {
                    bar.sync(state);
                }
            });
            ANYWHERE.with(|slot| {
                if let Some(bar) = slot.borrow_mut().as_mut() {
                    bar.sync(state);
                }
            });
            #[cfg(updates)]
            {
                if update_due(
                    state.startup_update,
                    matches!(desktop.updater.phase(), updater::Phase::Error(_)),
                    &mut desktop.next_update,
                    Instant::now(),
                ) || genmubot_client_core::api::OUTDATED
                    .swap(false, std::sync::atomic::Ordering::Relaxed)
                {
                    desktop.updater.check();
                }
                if let Some(command) = state.update_command.take() {
                    state.dismissed_update = None;
                    match command {
                        crate::model::UpdateCommand::Check => desktop.updater.retry(),
                        crate::model::UpdateCommand::Restart => {
                            desktop.updater.request_install(false)
                        }
                    }
                }
                if state.startup_update
                    && !desktop.left_working
                    && matches!(desktop.updater.phase(), updater::Phase::Ready(_))
                {
                    desktop.updater.request_install(desktop.background);
                }
                // A downloaded update installs by itself once the window is not in front and the
                // backend, asked by the worker, has closed itself with nothing left to run. A hot
                // UI library waits the same way, then the app opens again on it.
                #[cfg(target_os = "macos")]
                desktop.updater.client_settled();
                if let Some(bridge) = &state.bridge {
                    bridge.hold_for_payment(state.hooks.session().account_in_payment(state));
                    // Known limit: the other accounts' backends are not asked to close, so with
                    // more than one running an update waits for Restart to update or the next
                    // launch; retire them all here if that turns out to matter.
                    let package = matches!(desktop.updater.phase(), updater::Phase::Ready(_));
                    #[cfg(target_os = "macos")]
                    let client = desktop.updater.client_waiting();
                    #[cfg(not(target_os = "macos"))]
                    let client = false;
                    let automatic_ready = !state.startup_update
                        && desktop.accounts.alone()
                        && !focused()
                        && (package || client);
                    bridge.want_install(automatic_ready);
                    if let Some((session, wanted)) = bridge.take_install_retired() {
                        if wanted && automatic_ready && bridge.install_retirement_current(session) {
                            desktop.auto_install = Some(session);
                            bridge.want_install(false);
                            let hidden = !(desktop._handle.is_visible()
                                && NATIVE_WINDOW.with(|slot| {
                                    slot.borrow().as_ref().is_some_and(window_on_screen)
                                }));
                            if package {
                                desktop.updater.request_automatic_install(hidden);
                            } else {
                                #[cfg(target_os = "macos")]
                                desktop.updater.request_relaunch(hidden);
                            }
                        } else {
                            crate::controller::flush_preferences(state);
                            bridge.restart_backend(session);
                        }
                    }
                }
                if let Some(request) = desktop.updater.take_install_request(|| {
                    !state.startup_update
                        && state.bridge.as_ref().is_some_and(|bridge| {
                            desktop
                                .auto_install
                                .is_some_and(|session| bridge.install_retirement_current(session))
                        })
                        && !notifications::native::app_focused()
                }) {
                    NEXT_INSTALL.with(|slot| *slot.borrow_mut() = Some(request));
                    // The backend's program is about to be replaced.
                    genmubot_client_core::server::stop_work_with_app();
                    crate::controller::flush_preferences(state);
                    window_size::save();
                    tx.quit();
                } else if let Some(bridge) = &state.bridge
                    && (focused()
                        || !matches!(desktop.updater.phase(), updater::Phase::Installing(_)))
                    && let Some(session) = desktop.auto_install.take()
                {
                    crate::controller::flush_preferences(state);
                    bridge.restart_backend(session);
                }
                // Started hidden at login, a failed startup update would otherwise wait unseen.
                if state.startup_update
                    && !desktop.gate_revealed
                    && matches!(desktop.updater.phase(), updater::Phase::Error(_))
                {
                    desktop.gate_revealed = true;
                    desktop._handle.open();
                }
                let notice = update_notice(
                    desktop.updater.phase(),
                    state.startup_update || state.update_notice.is_some(),
                );
                if sync_update_notice(state, notice) {
                    changed = true;
                }
                let percent = desktop.updater.percent();
                if state.update_percent != percent {
                    state.update_percent = percent;
                    changed = true;
                }
                desktop.tray.set_update_phase(desktop.updater.phase());
            }
            // A backend downloaded since the start goes to the worker, which waits for idle.
            #[cfg(updates)]
            if let Some(bridge) = &state.bridge {
                let build = desktop.accounts.build();
                match desktop.updater.backend() {
                    Some(backend) if *build != Some(backend.build) => {
                        *build = Some(backend.build);
                        bridge.offer_backend(backend.file);
                    }
                    // Taken down since: one the worker has not switched to yet is dropped.
                    None if build.take().is_some() => bridge.withdraw_backend(),
                    _ => {}
                }
            }
            #[cfg(updates)]
            {
                // Only a known newer version holds the app; an unanswered check lets it open.
                let update_current = matches!(
                    desktop.updater.phase(),
                    updater::Phase::Current
                        | updater::Phase::Unreachable(_)
                        | updater::Phase::KeptPrevious(_)
                );
                let gated = state.startup_update;
                if take_backend_start(
                    &mut desktop.pending_start,
                    &mut state.startup_update,
                    update_current || desktop.left_working,
                )
                .is_some()
                {
                    if gated {
                        changed = true;
                        desktop.next_update = Instant::now() + Duration::from_secs(60);
                    }
                    if state.bridge.is_none() {
                        start_account(desktop, state);
                        changed = true;
                    }
                }
            }
        }
    });
    if let Some(delay) = next_wake_delay_inner(state, Instant::now()) {
        tx.wake_after(delay);
    }
    if let Some(error) = notification_error()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
    {
        state.error = Some(error);
        changed = true;
    }
    changed
}

struct WakeInputs {
    now: Instant,
    ready: bool,
    settings_open: bool,
    arriving: bool,
    hidden_since: Option<Instant>,
    next_usage: Option<Instant>,
    next_update: Option<Instant>,
    auto_install_active: bool,
}

fn earliest_deadline(inputs: WakeInputs) -> Option<Instant> {
    let mut earliest: Option<Instant> = None;
    let mut push = |at: Instant| {
        earliest = Some(earliest.map_or(at, |curr| curr.min(at)));
    };
    if inputs.arriving {
        push(inputs.now + Duration::from_millis(50));
    }
    if let Some(since) = inputs.hidden_since {
        push(since + Duration::from_secs(15));
    }
    if inputs.ready
        && let Some(usage) = inputs.next_usage
    {
        push(usage);
    }
    if inputs.settings_open {
        push(inputs.now + Duration::from_secs(1));
    }
    if inputs.auto_install_active {
        push(inputs.now + Duration::from_millis(500));
    }
    if let Some(update) = inputs.next_update {
        push(update);
    }
    earliest
}

#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(unused_variables))]
fn next_wake_delay_inner(state: &State, now: Instant) -> Option<Duration> {
    if state.fixture || !LIVE.load(Ordering::Acquire) {
        return None;
    }
    DESKTOP.with(|slot| {
        let borrow = slot.borrow();
        let desktop = borrow.as_ref()?;
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let arriving = desktop.arriving;
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let arriving = false;

        #[cfg(target_os = "linux")]
        let hidden_since = desktop.hidden_since;
        #[cfg(not(target_os = "linux"))]
        let hidden_since = None;

        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let (next_usage, settings_open) = (
            Some(desktop.next_usage),
            state.panel.as_deref() == Some("settings"),
        );
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let (next_usage, settings_open) = (None, false);

        #[cfg(updates)]
        let (next_update, auto_install_active) = {
            let phase = desktop.updater.phase();
            #[cfg(target_os = "macos")]
            let client_waiting = desktop.updater.client_waiting();
            #[cfg(not(target_os = "macos"))]
            let client_waiting = false;
            let auto_install = desktop.auto_install.is_some()
                || matches!(
                    phase,
                    updater::Phase::Ready(_) | updater::Phase::Installing(_)
                )
                || client_waiting;
            let schedule_update = (updates_expected()
                || !matches!(phase, updater::Phase::Disabled))
                && (!state.startup_update || matches!(phase, updater::Phase::Error(_)))
                && !matches!(
                    phase,
                    updater::Phase::Checking
                        | updater::Phase::Downloading(_)
                        | updater::Phase::Installing(_)
                        | updater::Phase::Ready(_)
                );
            (schedule_update.then_some(desktop.next_update), auto_install)
        };
        #[cfg(not(updates))]
        let (next_update, auto_install_active) = (None, false);

        earliest_deadline(WakeInputs {
            now,
            ready: state.ready,
            settings_open,
            arriving,
            hidden_since,
            next_usage,
            next_update,
            auto_install_active,
        })
        .map(|deadline| deadline.saturating_duration_since(now))
    })
}

/// Exact delay until `desktop::poll` next needs to run, or `None` when truly idle (0 Hz).
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub(crate) fn next_wake_delay(state: &State) -> Option<Duration> {
    next_wake_delay_inner(state, Instant::now())
}

/// The ids of CLI installs, sign-ins and upgrades that have finished.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn finished_jobs(boot: &Value) -> String {
    let jobs = boot.list("cli_jobs").iter();
    jobs.filter(|job| job["stage"] == "done")
        .filter_map(|job| job["id"].as_str())
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(any(updates, test))]
fn update_due(
    startup: bool,
    gate_failed: bool,
    next: &mut std::time::Instant,
    now: std::time::Instant,
) -> bool {
    if (startup && !gate_failed) || now < *next {
        return false;
    }
    // A failed startup check tries again every five minutes, so a start at login recovers
    // without anyone at the screen.
    *next = now + Duration::from_secs(if startup { 300 } else { 60 });
    true
}

#[cfg(any(updates, test))]
fn should_prespawn_backend(enterprise: bool, updates_expected: bool, updater_ready: bool) -> bool {
    !(enterprise && updates_expected) && !updater_ready
}

#[cfg(any(updates, test))]
fn take_backend_start(
    pending: &mut Option<configuration::Configuration>,
    startup: &mut bool,
    update_current: bool,
) -> Option<configuration::Configuration> {
    if *startup && !update_current {
        return None;
    }
    let configuration = pending.take()?;
    *startup = false;
    Some(configuration)
}

#[cfg(any(updates, test))]
fn schedule_update_on_focus(
    startup: bool,
    focused: bool,
    next: &mut std::time::Instant,
    now: std::time::Instant,
) -> bool {
    if startup || !focused {
        return false;
    }
    *next = now;
    true
}

#[cfg(any(updates, test))]
pub(crate) fn sync_update_notice(
    state: &mut State,
    notice: Option<crate::model::UpdateNotice>,
) -> bool {
    if state.update_notice == notice {
        return false;
    }
    if state.dismissed_update.as_ref() != notice.as_ref() {
        state.dismissed_update = None;
    }
    state.update_notice = notice;
    true
}

#[cfg(updates)]
fn update_notice(phase: updater::Phase, was_visible: bool) -> Option<crate::model::UpdateNotice> {
    use crate::model::UpdateNotice;
    use updater::Phase;
    match phase {
        Phase::Checking if was_visible => Some(UpdateNotice::Checking),
        Phase::Downloading(version) => Some(UpdateNotice::Downloading(version)),
        Phase::Ready(version) => Some(UpdateNotice::Ready(version)),
        Phase::Installing(version) => Some(UpdateNotice::Installing(version)),
        Phase::Error(message) | Phase::KeptPrevious(message) => Some(UpdateNotice::Failed(message)),
        Phase::Disabled if was_visible => Some(UpdateNotice::Failed(
            "Update configuration is missing or invalid".into(),
        )),
        Phase::Disabled
        | Phase::Idle
        | Phase::Current
        | Phase::Checking
        | Phase::Unreachable(_) => None,
    }
}

/// Use with `App::on_focus`; updates immediately instead of waiting for the timer.
pub fn on_focus(state: &mut State, focused: bool, tx: &mut Tx) {
    if focused {
        crate::view::main_focused(state);
    } else {
        crate::art::pointer(state, None, false);
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        MAIN_FOCUSED.store(focused, Ordering::Release);
        if focused {
            NATIVE_WINDOW.with(|slot| {
                if let Some(window) = slot.borrow().as_ref() {
                    window_size::on_show(window);
                }
            });
            ANYWHERE.with(|slot| {
                if let Some(bar) = slot.borrow().as_ref() {
                    bar.dismiss();
                }
            });
        }
    }
    if !state.fixture {
        FOCUSED.store(focused, Ordering::Release);
        #[cfg(updates)]
        {
            DESKTOP.with(|slot| {
                if let Some(desktop) = slot.borrow_mut().as_mut() {
                    if focused && let Some(bridge) = &state.bridge {
                        bridge.want_install(false);
                        if let Some(session) = desktop.auto_install.take() {
                            crate::controller::flush_preferences(state);
                            bridge.restart_backend(session);
                        }
                    }
                    if schedule_update_on_focus(
                        state.startup_update,
                        focused,
                        &mut desktop.next_update,
                        Instant::now(),
                    ) {
                        tx.wake_after(Duration::ZERO);
                    }
                }
            });
        }
        if focused {
            state.mail.refocused();
            // Resume ambient avatar animation immediately when returning focus to the window.
            tx.wake_after(Duration::ZERO);
        }
        if focused && state.with_hooks(|h, s| h.session().account_refocused(s)) {
            tx.wake_after(Duration::ZERO);
        }
        if focused && crate::view::panels::connections::read_repositories(state) {
            tx.wake_after(Duration::ZERO);
        }
    }
}

pub(crate) fn shown() -> bool {
    SHOWN.load(Ordering::Acquire)
}

pub(crate) fn focused() -> bool {
    LIVE.load(Ordering::Acquire) && FOCUSED.load(Ordering::Acquire)
}

/// Read receipts follow the workbench window, including the phone shell's lifecycle.
pub(crate) fn chat_focused() -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        shown() && focused() && MAIN_FOCUSED.load(Ordering::Acquire)
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        shown()
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "ios",
        target_os = "android"
    )))]
    {
        shown() && focused()
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn phone_active(active: bool) {
    SHOWN.store(active, Ordering::Release);
}

/// Use with `App::on_close`. The app keeps running and releases GPU resources via Rune.
pub fn on_close(state: &mut State, tx: &mut Tx) {
    state.composer_drag_scroll.reset();
    if !state.fixture {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let size = window_size::save();
        FOCUSED.store(false, Ordering::Release);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        MAIN_FOCUSED.store(false, Ordering::Release);
        if state.popouts.top().is_none() {
            state.with_hooks(|h, s| {
                if h.session().account_active(s) {
                    h.session().account_reset(s);
                }
            });
        }
        // Nobody is at the remote screen of a closed window: its page closes and hands back.
        if !state.popouts.has_panel()
            && state.panel.as_deref() == Some(crate::view::panels::screen::PAGE)
        {
            crate::view::panels::close(state);
        }
        if crate::view::panels::screen::browser_active(state) {
            crate::view::panels::screen::leave_virtual_browser_docked(state);
            state.chat_side_tab = crate::model::ChatSideTab::Overview;
        } else if state.chat_side_tab == crate::model::ChatSideTab::Browser {
            state.chat_side_tab = crate::model::ChatSideTab::Overview;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if state.popouts.top().is_none() {
            content::close_window();
        }
        #[cfg(target_os = "linux")]
        DESKTOP.with(|slot| {
            if let Some(desktop) = slot.borrow_mut().as_mut() {
                desktop.hidden_since = Some(std::time::Instant::now());
            }
        });
        // Reopened from the tray or the Dock, the window is a new one: Rune opens it at the
        // size last asked of it, not the one the user dragged the old one to.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let Some(size) = size {
            tx.resize_window_instant(size);
        }
        tx.wake_after(Duration::ZERO);
    }
}

/// Said once on the computer the primary server left (`moved_to` in the session).
pub fn moved(to: &str) {
    if !LIVE.load(Ordering::Acquire) {
        return;
    }
    let _ = notifications::native::post(&notifications::Notice {
        id: format!("genmubot-moved-{}", std::process::id()),
        title: "Genmubot".into(),
        body: genmubot_client_core::i18n::t("主服务器已换到「{0}」", &[to]),
        // No Bot to open: a click only brings the app forward.
        target: notifications::Target {
            bot: "genmubot".into(),
            tab: None,
        },
        asks: false,
        reply: None,
    });
}

fn mention_notice(
    worker: u64,
    session: u32,
    said: &Value,
    preferences: notifications::Preferences,
) -> notifications::Notice {
    let who = notifications::plain(said["who"].as_str().unwrap_or(""), 120);
    let path = said["path"].as_str().unwrap_or("");
    let file = notifications::plain(path.rsplit('/').next().unwrap_or(path), 120);
    let id = said["id"]
        .as_i64()
        .map(|n| n.to_string())
        .or_else(|| said["id"].as_str().map(str::to_owned))
        .unwrap_or_default();
    notifications::Notice {
        id: format!(
            "genmubot-mention-{}-{worker}-{session}-{id}",
            std::process::id()
        ),
        title: genmubot_client_core::i18n::t("{0} 在「{1}」里提到了你", &[&who, &file]),
        body: if preferences.show_preview {
            notifications::plain(said["text"].as_str().unwrap_or(""), 500)
        } else {
            String::new()
        },
        // No Bot to open: a click only brings the app forward.
        target: notifications::Target {
            bot: "genmubot".into(),
            tab: None,
        },
        asks: false,
        reply: None,
    }
}

pub fn mentioned(worker: u64, session: u32, said: &Value, preferences: notifications::Preferences) {
    if !LIVE.load(Ordering::Acquire) || !preferences.enabled {
        return;
    }
    let _ = notifications::native::post(&mention_notice(worker, session, said, preferences));
}

/// Connect this to the background worker after every complete successful `/bots`
/// response, not to a view render. Pass only the current, owned backend generation.
/// The worker supplies explicit preferences; both default to false.
/// `waiting` reads what the Bots wait on, for a notice that may take an answer.
/// Native submission can be suppressed by the OS and is not a delivery receipt.
pub fn observe(
    session: u32,
    bots: &[Value],
    preferences: notifications::Preferences,
    waiting: impl Fn() -> Value,
) {
    if !LIVE.load(Ordering::Acquire) {
        return;
    }
    let notices = {
        let mut monitor = monitor().lock().unwrap_or_else(|error| error.into_inner());
        if monitor.session != Some(session) {
            // Generations are monotonic within the managed backend lifetime. Do not
            // let a delayed response from an old session reset the newer observer.
            if monitor.session.is_some_and(|current| session < current) {
                return;
            }
            monitor.session = Some(session);
            monitor.observer.reset(session);
            notifications::native::clear_routes();
        }
        // An active desktop widget does not mean the user can see the conversation.
        monitor.observer.set_focused(chat_focused());
        monitor.observer.observe_for(session, bots, preferences)
    };
    for mut notice in notices {
        if let Some(bot) = bots.iter().find(|bot| bot["id"] == notice.target.bot) {
            notifications::offer_answer(&mut notice, session, bot, preferences, &waiting);
        }
        if LIVE.load(Ordering::Acquire) {
            // No logging of previews and no replay on failure. A later task transition
            // may produce a new notice after the person fixes OS notification settings.
            let error = match notifications::native::post(&notice) {
                Ok(notifications::native::Submission::Submitted) => None,
                #[cfg(any(test, not(target_os = "windows")))]
                Ok(notifications::native::Submission::Unavailable) => {
                    Some("系统通知当前不可用，请检查应用安装和系统通知设置。".into())
                }
                Err(error) => Some(error),
            };
            if error.is_some() && LIVE.load(Ordering::Acquire) {
                // Bounded to one diagnostic; never retain private preview text.
                *notification_error()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = error;
            }
        }
    }
}

/// A packaged desktop build checks for updates before it starts its services; a development
/// build run outside a package has no channel and starts at once.
pub fn updates_expected() -> bool {
    #[cfg(updates)]
    return updater::config_location().is_some();
    #[cfg(not(updates))]
    false
}

/// Call on the UI thread after `App::run` returns, before dropping the instance guard.
pub fn shutdown() {
    LIVE.store(false, Ordering::Release);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    content::invalidate();
    FOCUSED.store(true, Ordering::Release);
    notifications::native::withdraw_replies();
    notifications::native::clear_routes();
    *notification_error()
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
    *monitor().lock().unwrap_or_else(|error| error.into_inner()) = Monitor::default();
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        ANYWHERE.with(|slot| *slot.borrow_mut() = None);
        EDGE.with(|slot| *slot.borrow_mut() = None);
    }
    DESKTOP.with(|slot| *slot.borrow_mut() = None);
    NATIVE_WINDOW.with(|slot| *slot.borrow_mut() = None);
}

/// The window's account keeps what its pages store apart from the other accounts'.
#[cfg(windows)]
pub fn webview_context() -> Result<wry::WebContext, String> {
    DESKTOP.with(|slot| {
        let current = slot.borrow();
        let desktop = current.as_ref().ok_or("桌面集成尚未就绪。")?;
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        Ok(wry::WebContext::new(Some(
            desktop.accounts.webview(&executable),
        )))
    })
}

#[cfg(updates)]
pub fn finish_update() -> Result<(), String> {
    let Some(request) = NEXT_INSTALL.with(|slot| slot.borrow_mut().take()) else {
        return Ok(());
    };
    if let Err(error) = request.launch() {
        let _ = rfd::MessageDialog::new()
            .set_title("Genmubot")
            .set_description(format!(
                "{}\n{}",
                genmubot_client_core::i18n::t(&error, &[]),
                genmubot_client_core::i18n::t("请重新打开应用以重试更新。", &[])
            ))
            .set_level(rfd::MessageLevel::Error)
            .show();
        return Err(error.to_string());
    }
    Ok(())
}

pub fn set_autostart(enabled: bool) -> Result<bool, String> {
    DESKTOP.with(|slot| {
        let current = slot.borrow();
        let desktop = current.as_ref().ok_or("桌面集成尚未就绪。")?;
        desktop.autostart.explicit_user_set_enabled(enabled)?;
        desktop.autostart.is_enabled()
    })
}

/// Ordinary close stops ambient animation; it never stops the owned background service.
pub fn visible() -> bool {
    let shown = DESKTOP.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|desktop| desktop._handle.is_visible())
    });
    shown && NATIVE_WINDOW.with(|slot| slot.borrow().as_ref().is_some_and(window_on_screen))
}

/// Whether the workbench window is open and not minimized, even if occluded by another app.
pub fn window_open() -> bool {
    let shown = DESKTOP.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|desktop| desktop._handle.is_visible())
    });
    shown && NATIVE_WINDOW.with(|slot| slot.borrow().as_ref().is_some_and(window_not_minimized))
}

pub(crate) fn on_window(window: &rune::WindowHandle) {
    NATIVE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    #[cfg(any(target_os = "macos", windows))]
    window_size::on_window(window);
}

pub(crate) fn main_window() -> Option<rune::WindowHandle> {
    window_open()
        .then(|| NATIVE_WINDOW.with_borrow(Clone::clone))
        .flatten()
}

pub(crate) fn main_placement() -> Option<rune::WindowPlacement> {
    main_window()?.placement()
}

/// Use the same frontmost-window test as Rune's native drag routing. An
/// ordinary pointer drag keeps delivering events to its source even when
/// another window covers just the destination row.
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn receives_drop(
    window: &rune::WindowHandle,
    _local: [f32; 2],
    _screen: (i32, i32),
) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::POINT,
            UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint},
        };
        let (x, y) = _screen;
        windows_chrome::with_hwnd(window, |hwnd| {
            // SAFETY: Only compare the live window handles, without dereferencing them.
            unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) == hwnd }
        })
        .unwrap_or(false)
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSView, NSWindow};
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            return false;
        };
        window
            .with_raw_handle(|handle| {
                let rune::raw_window_handle::RawWindowHandle::AppKit(raw) = handle.as_raw() else {
                    return false;
                };
                // SAFETY: Rune lends its live NSView only for this main-thread callback.
                let view = unsafe { raw.ns_view.cast::<NSView>().as_ref() };
                view.window().is_some_and(|window| {
                    let rect = window.contentRectForFrameRect(window.frame());
                    let point = objc2_foundation::NSPoint::new(
                        rect.origin.x + f64::from(_local[0]),
                        rect.origin.y + rect.size.height - f64::from(_local[1]),
                    );
                    NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(point, 0, mtm)
                        == window.windowNumber()
                })
            })
            .unwrap_or(false)
    }
}

fn window_on_screen(window: &rune::WindowHandle) -> bool {
    window_visible_state(window, true)
}

fn window_not_minimized(window: &rune::WindowHandle) -> bool {
    window_visible_state(window, false)
}

fn window_visible_state(window: &rune::WindowHandle, check_occlusion: bool) -> bool {
    #[cfg(target_os = "linux")]
    if window.is_minimized() == Some(true) {
        return false;
    }
    window
        .with_raw_handle(|handle| {
            #[cfg(target_os = "macos")]
            if let rune::raw_window_handle::RawWindowHandle::AppKit(raw) = handle.as_raw() {
                if objc2::MainThreadMarker::new().is_none() {
                    return false;
                }
                // SAFETY: Rune lends its live NSView on the checked main thread. The
                // borrowed view never escapes this callback; AppKit retains its window.
                let view = unsafe { raw.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
                return view.window().is_some_and(|window| {
                    window.isVisible()
                        && !window.isMiniaturized()
                        && (!check_occlusion
                            || window
                                .occlusionState()
                                .contains(objc2_app_kit::NSWindowOcclusionState::Visible))
                });
            }
            #[cfg(windows)]
            if let rune::raw_window_handle::RawWindowHandle::Win32(raw) = handle.as_raw() {
                use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
                let _ = check_occlusion;
                let hwnd = raw.hwnd.get() as windows_sys::Win32::Foundation::HWND;
                // SAFETY: the live HWND is borrowed only for these visibility reads.
                return unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
            }
            let _ = (handle, check_occlusion);
            true
        })
        .unwrap_or(false)
}

#[cfg(test)]
thread_local! {
    static TEST_PRIMARY_POINTER_DOWN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_primary_pointer_down_for_test(down: Option<bool>) {
    TEST_PRIMARY_POINTER_DOWN.with(|slot| slot.set(down));
}

/// Read only: avatar press poses never capture input from their parent controls.
pub(crate) fn primary_pointer_down() -> bool {
    primary_pointer_down_known().unwrap_or(false)
}

/// Hardware primary-button state when OS-level polling is available (`Some(bool)` on macOS and
/// Windows, `None` on Linux/mobile where drag-scroll falls back to pointer-move signals).
pub(crate) fn primary_pointer_down_known() -> Option<bool> {
    #[cfg(test)]
    if let Some(down) = TEST_PRIMARY_POINTER_DOWN.with(std::cell::Cell::get) {
        return Some(down);
    }
    #[cfg(all(any(target_os = "macos", target_os = "windows"), not(test)))]
    {
        if !FOCUSED.load(Ordering::Acquire) {
            return Some(false);
        }
        #[cfg(target_os = "macos")]
        {
            Some(objc2_app_kit::NSEvent::pressedMouseButtons() & 1 != 0)
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::{
                Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
                WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON},
            };
            // SAFETY: these calls only read the OS's primary-button mapping and state.
            unsafe {
                let key = if GetSystemMetrics(SM_SWAPBUTTON) == 0 {
                    VK_LBUTTON
                } else {
                    VK_RBUTTON
                };
                Some(GetAsyncKeyState(i32::from(key)) < 0)
            }
        }
    }
    #[cfg(any(test, not(any(target_os = "macos", target_os = "windows"))))]
    None
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
/// macOS menu bar: the robot as a bare template glyph (no tile), 18pt tall at 2x.
#[cfg(target_os = "macos")]
fn tray_icon_image() -> Result<tray_icon::Icon, String> {
    let (pixels, width) = tray_glyph()?;
    tray_icon::Icon::from_rgba(pixels, width, 36).map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
fn tray_glyph() -> Result<(Vec<u8>, u32), String> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(
        include_bytes!("../assets/tray.svg"),
        &usvg::Options::default(),
    )
    .map_err(|error| error.to_string())?;
    let size = tree.size();
    let scale = 36.0 / size.height();
    let width = (size.width() * scale).round() as u32;
    let mut pixels = tiny_skia::Pixmap::new(width, 36).ok_or("tray icon size")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixels.as_mut(),
    );
    // tiny-skia keeps premultiplied alpha; a black glyph is the same either way.
    Ok((pixels.take(), width))
}

/// Windows tray: the cat alone, no tile behind it.
#[cfg(target_os = "windows")]
fn tray_icon_image() -> Result<tray_icon::Icon, String> {
    let decoded = image::load_from_memory_with_format(
        include_bytes!("../assets/icon-cat.png"),
        image::ImageFormat::Png,
    )
    .map_err(|error| error.to_string())?
    .resize_exact(22, 22, image::imageops::FilterType::Lanczos3)
    .to_rgba8();
    tray_icon::Icon::from_rgba(decoded.into_raw(), 22, 22).map_err(|error| error.to_string())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn make_tray(
    handle: &AppHandle<State>,
    profile: &Path,
    _update_enabled: bool,
) -> Result<Tray, String> {
    use genmubot_client_core::i18n::t;
    use tray_icon::{
        MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem},
    };
    let identity = profile_identity(profile);
    let open = MenuItem::with_id(
        format!("{identity}-open"),
        t("打开 Genmubot", &[]),
        true,
        None,
    );
    let quit = MenuItem::with_id(
        format!("{identity}-quit"),
        t("退出 Genmubot", &[]),
        true,
        None,
    );
    let stop = MenuItem::with_id(
        format!("{identity}-stop"),
        t("停止任务并退出", &[]),
        true,
        None,
    );
    #[cfg(updates)]
    let update = _update_enabled
        .then(|| MenuItem::with_id(format!("{identity}-update"), t("检查更新", &[]), true, None));
    let menu = Menu::new();
    menu.append(&open).map_err(|error| error.to_string())?;
    #[cfg(updates)]
    if let Some(update) = &update {
        menu.append(update).map_err(|error| error.to_string())?;
    }
    menu.append(&quit).map_err(|error| error.to_string())?;
    let icon = tray_icon_image()?;
    let tray = TrayIconBuilder::new()
        .with_id(identity)
        .with_tooltip("Genmubot")
        .with_icon(icon)
        // The macOS glyph is a black silhouette the menu bar recolors for light and dark.
        .with_icon_as_template(cfg!(target_os = "macos"))
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|error| error.to_string())?;
    let open_id = open.id().clone();
    let quit_id = quit.id().clone();
    let stop_id = stop.id().clone();
    #[cfg(updates)]
    let update_id = update.as_ref().map(|item| item.id().clone());
    let menu_handle = handle.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if !LIVE.load(Ordering::Acquire) {
            return;
        }
        if event.id == open_id {
            menu_handle.open();
        } else if event.id == quit_id || event.id == stop_id {
            if event.id == stop_id {
                genmubot_client_core::server::stop_work_with_app();
            }
            menu_handle.update(|state, tx| {
                crate::controller::flush_preferences(state);
                window_size::save();
                tx.quit();
            });
        }
        #[cfg(updates)]
        if update_id.as_ref() == Some(&event.id) {
            menu_handle.update(|_, _| update_clicked());
        }
    }));
    let tray_id = tray.id().clone();
    let click_handle = handle.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if !LIVE.load(Ordering::Acquire) || event.id() != &tray_id {
            return;
        }
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            }
        ) {
            click_handle.open();
        }
    }));
    Ok(Tray {
        icon: tray,
        open,
        quit,
        stop,
        working: false,
        stoppable: false,
        #[cfg(updates)]
        update,
        #[cfg(updates)]
        update_phase: None,
        usage: Value::Null,
        language: genmubot_client_core::i18n::current(),
    })
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Tray {
    fn set_usage(&mut self, board: &Value) {
        if board == &self.usage {
            return;
        }
        self.usage = board.clone();
        self.set_menu();
        let tip = edge::account_tip(board, &board["bars"][0]);
        let tooltip: String = tip
            .as_deref()
            .or_else(|| board["empty"].as_str())
            .filter(|text| !text.is_empty())
            .unwrap_or("Genmubot")
            .chars()
            .take(127)
            .collect();
        let _ = self.icon.set_tooltip(Some(tooltip));
    }

    fn set_quit_text(&self) {
        use genmubot_client_core::i18n::t;
        self.quit.set_text(if self.working {
            t("退出，任务继续做完", &[])
        } else {
            t("退出 Genmubot", &[])
        });
        self.stop.set_text(t("停止任务并退出", &[]));
    }

    fn set_menu(&self) {
        let board = &self.usage;
        use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
        let menu = Menu::new();
        if let Some(groups) = board["groups"]
            .as_array()
            .filter(|groups| !groups.is_empty())
        {
            for group in groups {
                if let Some(name) = group["name"].as_str() {
                    let _ = menu.append(&MenuItem::new(name, false, None));
                }
                for row in group.list("rows") {
                    let label = format!(
                        "{}  {}%  {}",
                        row["label"].as_str().unwrap_or_default(),
                        row["left"],
                        row["reset"].as_str().unwrap_or_default()
                    );
                    let _ = menu.append(&MenuItem::new(label, false, None));
                }
                let _ = menu.append(&PredefinedMenuItem::separator());
            }
        } else if let Some(empty) = board.str_nonempty("empty") {
            let _ = menu.append(&MenuItem::new(empty, false, None));
            let _ = menu.append(&PredefinedMenuItem::separator());
        }
        let _ = menu.append(&self.open);
        #[cfg(updates)]
        if let Some(update) = &self.update {
            let _ = menu.append(update);
        }
        let _ = menu.append(&self.quit);
        if self.stoppable {
            let _ = menu.append(&self.stop);
        }
        self.icon.set_menu(Some(Box::new(menu)));
    }

    #[cfg(updates)]
    fn set_update_phase(&mut self, phase: updater::Phase) {
        use updater::Phase;
        let Some(item) = &self.update else {
            return;
        };
        if self.update_phase.as_ref() == Some(&phase) {
            return;
        }
        #[cfg(windows)]
        if matches!(phase, Phase::Ready(_)) {
            use rune_mac::notify::{Notification, post};
            post(
                &Notification::new("genmubot-update", "Genmubot")
                    .body(genmubot_client_core::i18n::t(
                        "更新已下载，可在应用内重启安装",
                        &[],
                    ))
                    .sound(true),
            );
        }
        item.set_text(update_label(&phase));
        item.set_enabled(!matches!(
            phase,
            Phase::Checking | Phase::Downloading(_) | Phase::Installing(_)
        ));
        self.update_phase = Some(phase);
    }
}

#[cfg(updates)]
fn update_label(phase: &updater::Phase) -> String {
    use genmubot_client_core::i18n::t;
    use updater::Phase;
    match phase {
        Phase::Disabled => t("更新通道未配置", &[]),
        Phase::Checking => t("正在检查更新…", &[]),
        Phase::Downloading(_) => t("正在下载更新…", &[]),
        Phase::Installing(_) => t("正在安装更新…", &[]),
        Phase::Current => t("已是最新版，重新检查", &[]),
        Phase::Error(_) | Phase::Unreachable(_) | Phase::KeptPrevious(_) => {
            t("更新失败，重试", &[])
        }
        Phase::Ready(version) => t("重启更新到 {0}", &[version]),
        Phase::Idle => t("检查更新", &[]),
    }
}

#[cfg(updates)]
pub(crate) fn update_clicked() {
    use genmubot_client_core::i18n::t;
    DESKTOP.with(|slot| {
        let current = slot.borrow();
        let Some(desktop) = current.as_ref() else {
            return;
        };
        if matches!(desktop.updater.phase(), updater::Phase::Ready(_)) {
            let choice = rfd::MessageDialog::new()
                .set_title("Genmubot")
                .set_description(t("重启更新？本设备上运行中的任务会停止。", &[]))
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show();
            if choice == rfd::MessageDialogResult::Ok {
                desktop.updater.request_install(false);
            }
        } else {
            desktop.updater.retry();
        }
    });
}

fn profile_identity(profile: &Path) -> String {
    // Stable across process restarts, independent of randomized std hash seeds.
    let hash = crate::fnv1a_64(profile.as_os_str().as_encoded_bytes());
    format!("genmubot-rune-{hash:016x}")
}

// Rune's ordinary opener logs the target on OS errors. Hosted URLs can contain credentials.
pub fn open_private_url(url: &url::Url) -> Result<(), String> {
    open_browser(url, false)
}

/// `safari`: in Safari on a Mac, whatever the default browser is.
#[cfg(not(test))]
pub fn open_browser(url: &url::Url, safari: bool) -> Result<(), String> {
    launch(url.as_str().as_ref(), safari)
        .then_some(())
        .ok_or_else(|| genmubot_client_core::i18n::t("无法打开系统浏览器。", &[]))
}

/// A file just saved, in whatever the system opens it with. Says whether that started.
#[cfg(not(any(test, target_os = "ios", target_os = "android")))]
pub(crate) fn open_file(path: &Path) -> bool {
    launch(path.as_os_str(), false)
}

/// Hands a URL or a file's path to the system.
#[cfg(not(test))]
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
fn launch(target: &std::ffi::OsStr, safari: bool) -> bool {
    #[cfg(target_os = "windows")]
    let opened = {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let wide: Vec<_> = target.encode_wide().chain([0]).collect();
        // SAFETY: the string is NUL terminated and lives until the call returns; the other
        // pointer arguments are documented as optional (null).
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            ) as usize
                > 32
        }
    };
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    let opened = {
        use std::process::{Command, Stdio};
        let opener = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        let mut command = Command::new(opener);
        #[cfg(target_os = "macos")]
        if safari {
            command.args(["-a", "Safari"]);
        }
        command
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|mut child| {
                std::thread::spawn(move || {
                    let _ = child.wait();
                })
            })
            .is_ok()
    };
    #[cfg(not(any(
        target_os = "windows",
        all(unix, not(any(target_os = "ios", target_os = "android")))
    )))]
    let opened = false;
    opened
}

#[cfg(test)]
pub fn open_browser(_: &url::Url, _: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
pub(crate) fn open_file(_: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn menu_bar_glyph_has_no_tile_and_a_see_through_face() {
        let (pixels, width) = tray_glyph().unwrap();
        let alpha = |x: u32, y: u32| pixels[((y * width + x) * 4 + 3) as usize];
        assert_eq!((width, pixels.len() as u32), (32, 32 * 36 * 4));
        for (x, y) in [(0, 0), (width - 1, 0), (0, 35), (width - 1, 35)] {
            assert_eq!(alpha(x, y), 0, "corner {x},{y}");
        }
        assert_eq!(alpha(width / 2, 4), 255, "antenna ball");
        assert_eq!(alpha(width / 2, 33), 255, "head");
        assert_eq!(alpha(width / 2, 23), 0, "face");
    }
    #[test]
    fn automatic_update_checks_run_on_start_then_once_a_minute() {
        let now = std::time::Instant::now();
        let mut next = now;
        assert!(update_due(false, false, &mut next, now));
        for seconds in [0, 1, 30, 59] {
            assert!(!update_due(
                false,
                false,
                &mut next,
                now + Duration::from_secs(seconds)
            ));
        }
        assert!(update_due(
            false,
            false,
            &mut next,
            now + Duration::from_secs(60)
        ));
        assert!(!update_due(
            false,
            false,
            &mut next,
            now + Duration::from_secs(60)
        ));
        // Returning to the window schedules the existing checker immediately.
        assert!(schedule_update_on_focus(
            false,
            true,
            &mut next,
            now + Duration::from_secs(61)
        ));
        assert!(update_due(
            false,
            false,
            &mut next,
            now + Duration::from_secs(61)
        ));
    }

    #[test]
    fn a_startup_gate_retries_only_after_a_failure_and_every_five_minutes() {
        let now = std::time::Instant::now();
        let mut next = now;
        for seconds in [0, 60, 3600] {
            let later = now + Duration::from_secs(seconds);
            assert!(!update_due(true, false, &mut next, later));
            assert!(!schedule_update_on_focus(true, true, &mut next, later));
            assert_eq!(next, now);
        }
        assert!(!schedule_update_on_focus(false, false, &mut next, now));
        assert!(update_due(true, true, &mut next, now));
        assert!(!update_due(
            true,
            true,
            &mut next,
            now + Duration::from_secs(299)
        ));
        assert!(update_due(
            true,
            true,
            &mut next,
            now + Duration::from_secs(300)
        ));
    }

    fn pending_configuration() -> (configuration::Configuration, tempfile::TempDir) {
        let profile = tempfile::tempdir().unwrap();
        let config = configuration::Configuration::resolve(
            &configuration::Arguments::default(),
            configuration::Environment {
                home: Some(profile.path().as_os_str().to_owned()),
                real_home: Some(profile.path().to_owned()),
                ..Default::default()
            },
            |path, _| Ok(path),
        )
        .unwrap();
        (config, profile)
    }

    #[test]
    fn startup_retains_the_backend_configuration_until_current_then_consumes_once() {
        let (config, _profile) = pending_configuration();
        let mut pending = Some(config);
        let mut gate = true;
        for _ in 0..5 {
            assert!(take_backend_start(&mut pending, &mut gate, false).is_none());
            assert!(gate && pending.is_some());
        }
        assert!(take_backend_start(&mut pending, &mut gate, true).is_some());
        assert!(!gate);
        assert!(pending.is_none());
        assert!(take_backend_start(&mut pending, &mut gate, true).is_none());
    }

    #[test]
    fn an_ungated_pending_configuration_is_consumed_only_once() {
        let (config, _profile) = pending_configuration();
        let mut pending = Some(config);
        let mut gate = false;
        assert!(take_backend_start(&mut pending, &mut gate, false).is_some());
        assert!(take_backend_start(&mut pending, &mut gate, false).is_none());
    }

    #[test]
    fn packaged_enterprise_startup_update_gate_never_prespawns_local_backends() {
        // When the mandatory cold-start update gate is active (`enterprise && updates_expected`),
        // `desktop::init()` must never pre-spawn local backends while the updater is `Checking`
        // (or in any other phase) before `take_backend_start` releases the gate.
        assert!(!should_prespawn_backend(true, true, false));
        assert!(!should_prespawn_backend(true, true, true));

        // Without the mandatory update gate (OSS or unpackaged dev builds), pre-spawning is
        // allowed unless a downloaded update is already `Ready` to install.
        assert!(should_prespawn_backend(false, true, false));
        assert!(should_prespawn_backend(true, false, false));
        assert!(should_prespawn_backend(false, false, false));
        assert!(!should_prespawn_backend(false, true, true));
        assert!(!should_prespawn_backend(true, false, true));
    }

    #[test]
    fn tray_identity_is_stable_and_profile_specific() {
        assert_eq!(
            profile_identity(Path::new("/fixture/a")),
            profile_identity(Path::new("/fixture/a"))
        );
        assert_ne!(
            profile_identity(Path::new("/fixture/a")),
            profile_identity(Path::new("/fixture/b"))
        );
    }

    #[test]
    fn notification_opens_the_pending_thread_and_honors_an_explicit_reply_target() {
        use serde_json::json;
        let mut s = State {
            ready: true,
            selected: Some("alpha".into()),
            bots: vec![
                json!({"id":"alpha"}),
                json!({"id":"beta","pending_actions":1}),
            ],
            waiting: vec![
                json!({"id":"closed","home":"beta","thread":"closed","status":"answered"}),
                json!({"id":"private","home":"beta","thread":"other","can_decide":false}),
                json!({"id":"ask","home":"beta","thread":"review","connector":"question"}),
            ],
            ..State::default()
        };
        s.thread_of.insert("beta".into(), "old".into());
        let target = |tab: Option<&str>| notifications::Target {
            bot: "beta".into(),
            tab: tab.map(str::to_owned),
        };
        go_to(&mut s, target(None));
        assert_eq!(s.selected.as_deref(), Some("beta"));
        assert_eq!(s.thread.as_deref(), Some("review"));
        go_to(&mut s, target(Some("reply")));
        assert_eq!(s.thread.as_deref(), Some("reply"));
        go_to(&mut s, target(Some("")));
        assert_eq!(s.thread, None);
        s.bots[1]["team"] = json!({"private":true, "role":"member"});
        go_to(&mut s, target(Some("")));
        assert_eq!(
            s.thread.as_deref(),
            Some(crate::composition::SHARED_CHAT_THREAD)
        );
        // A reply goes where the click would, from wherever the person is.
        s.backend_session = Some(4);
        s.select_main("alpha".into());
        s.actions.clear();
        let reply = notifications::Reply {
            session: 4,
            question: None,
        };
        reply_to(&mut s, "notice", target(Some("")), reply, "ok");
        assert_eq!(s.selected.as_deref(), Some("alpha"));
        assert!(
            matches!(&s.actions[..], [crate::model::Action::Send { bot, thread, .. }]
            if bot == "beta" && thread.as_deref() == Some(crate::composition::SHARED_CHAT_THREAD))
        );
    }

    #[test]
    fn mention_notice_sanitizes_control_chars_and_scopes_id_by_worker_and_session() {
        let prefs = notifications::Preferences {
            enabled: true,
            show_preview: true,
        };
        let said = serde_json::json!({
            "id": 7,
            "who": "鈴木\x07\0",
            "path": "営業/契約\x1b.md",
            "text": "確認\x00\x07お願いします\n次行"
        });
        let a = mention_notice(1, 2, &said, prefs);
        let b = mention_notice(2, 2, &said, prefs);
        let c = mention_notice(1, 3, &said, prefs);
        assert_ne!(a.id, b.id);
        assert_ne!(a.id, c.id);
        assert!(!a.title.chars().any(char::is_control), "{:?}", a.title);
        assert!(
            !a.body
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t')),
            "{:?}",
            a.body
        );
        assert_eq!(a.body, "確認お願いします\n次行");
    }

    #[test]
    fn idle_wake_deadline_is_none_when_idle_and_picks_earliest_active_deadline() {
        let now = Instant::now();
        // Truly idle (not ready / no updates / no transition / no hidden timer): 0 Hz (None).
        assert_eq!(
            earliest_deadline(WakeInputs {
                now,
                ready: false,
                settings_open: false,
                arriving: false,
                hidden_since: None,
                next_usage: Some(now + Duration::from_secs(60)),
                next_update: None,
                auto_install_active: false,
            }),
            None
        );
        // Ready personal workbench without updates wakes only on next_usage (60s), never 500ms.
        let usage_at = now + Duration::from_secs(60);
        assert_eq!(
            earliest_deadline(WakeInputs {
                now,
                ready: true,
                settings_open: false,
                arriving: false,
                hidden_since: None,
                next_usage: Some(usage_at),
                next_update: None,
                auto_install_active: false,
            }),
            Some(usage_at)
        );
        // Active auto-install / arriving / hidden_since pick earliest active deadline.
        let update_at = now + Duration::from_secs(30);
        assert_eq!(
            earliest_deadline(WakeInputs {
                now,
                ready: true,
                settings_open: false,
                arriving: false,
                hidden_since: None,
                next_usage: Some(usage_at),
                next_update: Some(update_at),
                auto_install_active: false,
            }),
            Some(update_at)
        );
        let hidden_since = now - Duration::from_secs(10);
        assert_eq!(
            earliest_deadline(WakeInputs {
                now,
                ready: true,
                settings_open: false,
                arriving: false,
                hidden_since: Some(hidden_since),
                next_usage: Some(usage_at),
                next_update: Some(update_at),
                auto_install_active: false,
            }),
            Some(hidden_since + Duration::from_secs(15))
        );
        assert_eq!(
            earliest_deadline(WakeInputs {
                now,
                ready: true,
                settings_open: false,
                arriving: false,
                hidden_since: None,
                next_usage: Some(usage_at),
                next_update: Some(update_at),
                auto_install_active: true,
            }),
            Some(now + Duration::from_millis(500))
        );
        assert_eq!(
            earliest_deadline(WakeInputs {
                now,
                ready: true,
                settings_open: false,
                arriving: true,
                hidden_since: None,
                next_usage: Some(usage_at),
                next_update: Some(update_at),
                auto_install_active: true,
            }),
            Some(now + Duration::from_millis(50))
        );
    }
}

/// macOS draws a window's outer rim from the app's appearance: a dark one gets a black hairline.
/// Following Genmubot's own light or dark (or the system's, unset) keeps a light window from
/// wearing a dark system's rim.
#[cfg(all(target_os = "macos", not(test)))]
pub(crate) fn follow_theme(mode: &str) {
    use objc2::{msg_send, runtime::AnyClass, runtime::AnyObject};
    thread_local!(static SET: RefCell<Option<String>> = const { RefCell::new(None) });
    if objc2::MainThreadMarker::new().is_none()
        || SET.with(|set| set.borrow().as_deref() == Some(mode))
    {
        return;
    }
    let (Some(app), Some(appearance)) = (
        AnyClass::get(c"NSApplication"),
        AnyClass::get(c"NSAppearance"),
    ) else {
        return;
    };
    let name = match mode {
        "light" => Some("NSAppearanceNameAqua"),
        "dark" => Some("NSAppearanceNameDarkAqua"),
        _ => None,
    };
    // SAFETY: AppKit calls on the checked main thread; a nil appearance follows the system.
    unsafe {
        let app: *mut AnyObject = msg_send![app, sharedApplication];
        let chosen: *mut AnyObject = match name {
            Some(name) => {
                let name = objc2_foundation::NSString::from_str(name);
                msg_send![appearance, appearanceNamed: &*name]
            }
            None => std::ptr::null_mut(),
        };
        let _: () = msg_send![app, setAppearance: chosen];
    }
    SET.with(|set| *set.borrow_mut() = Some(mode.to_owned()));
}
