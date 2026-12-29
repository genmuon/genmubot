//! The desktop app: what `GenmubotRune` runs, built into this library so the macOS launcher
//! can load it from its bundle (`launcher` feature) and a development build can call it directly.
#[cfg(any(test, feature = "fixtures"))]
use crate::fixtures;
use crate::{
    app_spec, controller, crashes, desktop, liquid, mail_operations, model, onboarding, usage, view,
};
use desktop::{configuration::Arguments, instance::Claim};
use model::State;
use rune::{Chrome, Tx};

fn can_defer_business_poll(state: &State, time: f64, motion_changed: bool) -> bool {
    if motion_changed
        || state
            .motion
            .should_run_business_poll(time, rune::commit_generation())
    {
        return false;
    }
    let now = std::time::Instant::now();
    if !state.actions.is_empty()
        || state.onboarding.active()
        || state.panel.is_some()
        || state.content.is_some()
        || state.popouts.top().is_some()
        || state.key_name.is_some()
        || state.copied_wake().is_some()
        || state.startup_update
        || state.update_command.is_some()
        || state.account_request.is_some()
        || state.widgets.has_live()
        || !state.mail.effects.is_empty()
        || state.mail.notice.is_some()
        || state.island_dock.has_mail_window(&state.islands)
        || state.island_dock.has_pending_window_work()
        || state.waiting_retry.is_some_and(|(at, _)| now >= at)
    {
        return false;
    }
    if !state.fixture {
        let Some(bridge) = state.bridge.as_ref() else {
            return false;
        };
        if bridge.has_pending_events() || bridge.has_pending_draft_flush() {
            return false;
        }
        if desktop::downloads::has_pending()
            || desktop::content::has_active()
            || desktop::next_wake_delay(state).is_some_and(|delay| delay.is_zero())
        {
            return false;
        }
    }
    true
}

fn poll(state: &mut State, time: f64, tx: &mut Tx) -> bool {
    let motion = view::poll_motion(state, time, tx) | view::markdown::poll_formulas();
    #[cfg(feature = "fixtures")]
    let motion = motion | crate::fixtures::play(state, time, tx);
    if can_defer_business_poll(state, time, motion) {
        // Keep character idle/blink animations on their own internal deadline without running
        // the 20+ business pollers, OS focus queries, or preferences hashing at 15 Hz.
        if let Some(delay) = desktop::next_wake_delay(state) {
            tx.wake_after(delay);
        }
        return crate::art::poll(state, time, tx);
    }
    state
        .motion
        .note_business_poll(time, rune::commit_generation());
    // This work serves the open card, also while a menu stands over the workbench beside it.
    // What ends such a menu here goes through `popout::end_menu`.
    view::popout::leave(state, tx.window_key());
    let data = controller::poll(state, time, tx);
    let cards = view::popout::poll(state, time, tx);
    let content = desktop::content::bind(state, tx)
        && (state.with_runtime(|rt, s| rt.poll_pay(s, tx)) | desktop::content::poll(state, tx));
    let widgets = !state.fixture && view::widget::pump(state, tx);
    let downloads =
        desktop::downloads::poll(state, tx) | desktop::downloads::poll_thumbnails(state, tx);
    let changed =
        desktop::poll(state, tx) || cards || motion || downloads || content || widgets || data;
    view::popout::enter(state, tx.window_key());
    changed
}

fn release_window_caches(state: &mut State) {
    crate::view::clear_render_caches();
    crate::view::markdown::release_formulas();
    crate::art::clear_sprite_cache();
    crate::presentation::clear_gmail_preview_cache();
    {
        let mut artwork = state.artwork.borrow_mut();
        artwork.clear();
        artwork.shrink_to_fit();
    }
    desktop::downloads::clear_thumbs();
    // An independent reader or settings page still needs its live model.
    if state.popouts.top().is_none() {
        view::connector_widget::trim_for_background(state);
    }
}

fn close(state: &mut State, tx: &mut Tx) {
    if !state.island_dock.has_mail_window(&state.islands)
        && !(state.popouts.has_panel()
            && (state.mail.card.is_some()
                || state.panel.as_deref() == Some("mail")
                || state.mail.confirming()))
    {
        mail_operations::invalidate();
        state.mail.clear_transient();
    }
    controller::flush_preferences(state);
    controller::save_snapshot_if_ready(state);
    desktop::on_close(state, tx);
    release_window_caches(state);
    tx.request_cold_trim();
    // Without a tray the last visible window is the way back into the workbench.
    #[cfg(any(target_os = "linux", feature = "fixtures"))]
    if (state.fixture || (cfg!(target_os = "linux") && state.bridge.is_some()))
        && (state.island_dock.has_live_window() || state.popouts.top().is_some())
    {
        return;
    }
    if state.bridge.is_none() || cfg!(target_os = "linux") {
        tx.quit();
    }
}

/// What the launcher starts: the newest verified hot-updated UI library staged for this
/// version, or else the app in this one.
#[cfg(target_os = "macos")]
pub fn launch() -> i32 {
    if desktop::updater::CLIENT_HOT_PREVIEW {
        desktop::updater::wait_for_previous();
        if let Some(code) = hot() {
            return code;
        }
    }
    main().into()
}

/// Runs a staged hot UI library. One that cannot be loaded is refused at once, and this
/// library's app runs instead; one that never gets going is refused at the next launch.
#[cfg(target_os = "macos")]
fn hot() -> Option<i32> {
    use desktop::updater;
    let arguments = Arguments::parse_from(std::env::args_os().skip(1)).ok()?;
    let tooling = rune::tooling::Args::parse_from(arguments.rune_args().to_vec());
    if tooling.headless() || tooling.scene.is_some() {
        return None;
    }
    let config = controller::configuration(&arguments).ok()?;
    let profile = config.profile();
    let version = option_env!("GENMUBOT_DESKTOP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    let library =
        desktop::instance::before_claim(profile, || updater::staged_client(profile, version))?;
    match crate::loader::entry(&library.file, "genmubot_desktop_run_v1") {
        Ok(run) => Some(run()),
        Err(error) => {
            eprintln!("Hot UI library refused: {error}");
            updater::refuse_client(profile);
            None
        }
    }
}

/// The process's exit code using the currently installed default hooks.
pub fn main() -> u8 {
    main_with_hooks(crate::hooks::default_hooks())
}

/// Runs the desktop application with the provided extension hook bundle.
pub fn main_with_hooks(hooks: std::sync::Arc<dyn crate::hooks::ClientHooks>) -> u8 {
    crate::hooks::install_hooks(std::sync::Arc::clone(&hooks));
    #[cfg(all(windows, not(test)))]
    let _ = desktop::log_window_startup();
    match run_with_hooks(hooks) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn run_with_hooks(hooks: std::sync::Arc<dyn crate::hooks::ClientHooks>) -> Result<(), String> {
    let arguments = Arguments::parse_from(std::env::args_os().skip(1))?;
    let rune_args = arguments.rune_args().to_vec();
    let tooling = rune::tooling::Args::parse_from(rune_args.clone());
    #[cfg(not(any(test, feature = "fixtures")))]
    if tooling.scene.is_some() {
        return Err("Scenes require building with `--features fixtures`.".into());
    }
    let fixture = tooling.headless() || tooling.scene.is_some();
    let configuration = (!fixture).then(|| controller::configuration(&arguments));
    let mut startup_error = configuration
        .as_ref()
        .and_then(|result| result.as_ref().err())
        .cloned();
    #[cfg(all(target_os = "windows", not(test)))]
    if !fixture && let Err(error) = desktop::notifications::native::set_process_identity() {
        startup_error.get_or_insert(error);
    }
    let mut configuration = configuration.and_then(Result::ok);
    let mut spec = app_spec::workbench(poll);
    #[cfg(any(test, feature = "fixtures"))]
    if tooling.scene.is_some() {
        spec.view = fixtures::window;
    }
    // Keep the old size-only setting; native placement is applied when the window exists.
    if let Some(config) = &configuration
        && let Some(size) =
            desktop::window_size::restore(config.profile(), spec.min_size.unwrap_or_default())
    {
        spec.size = size;
    }
    // Linux finds the window's desktop entry by this id, for its icon and its place in the dock:
    // the entry is called that or names it as its StartupWMClass.
    rune::set_app_id("genmubot");
    // Rune ends the process the moment the app quits unless told otherwise; the update
    // installer, the backend's shutdown and the window size all run after `try_run` returns.
    rune::orderly_exit();
    let mut app = app_spec::desktop_app(spec)
        .args(rune_args)
        .turn_scope_with_key(view::popout::enter, view::popout::leave)
        .chrome(Chrome {
            full_size_content: true,
            traffic_lights: Some((22.0, view::TRAFFIC_LIGHT_TOP)),
            drag_regions: true,
        })
        .compositor(liquid::Liquid::default())
        .in_window_popup_menus(true)
        .on_popup_menu(view::context_menu::open_popup);
    let handle = app.handle();
    // macOS hands links over as Apple events, to the running app.
    // A URL event doesn't show a hidden window, so an invite brings it forward.
    app = app.on_open_url(|state, link, _| {
        if state.onboarding.team_link(link) {
            desktop::return_to_window();
        }
    });
    // Claim the canonical, isolated profile before creating any worker or owned server.
    let _instance = if let Some(config) = &configuration {
        let wake = handle.clone();
        // Windows starts a new process with the link: it leaves it in the profile for the
        // window it wakes, or for its own.
        let inbox = config.profile().join("team-link");
        if let Some(link) = arguments.link() {
            let _ = std::fs::write(&inbox, link);
        }
        let take = move |handle: &rune::AppHandle<State>| {
            if let Ok(link) = std::fs::read_to_string(&inbox) {
                let _ = std::fs::remove_file(&inbox);
                handle.update(move |state, _| {
                    state.onboarding.team_link(&link);
                });
            }
        };
        let claim = desktop::instance::claim(config.profile(), {
            let take = take.clone();
            move || {
                wake.open();
                take(&wake);
            }
        });
        if matches!(claim, Ok(Claim::Primary(_))) {
            take(&handle);
        }
        match claim {
            Ok(Claim::Primary(instance)) => Some(instance),
            Ok(Claim::Existing) => return Ok(()),
            Err(error) => {
                startup_error = Some(error);
                configuration = None;
                None
            }
        }
    } else {
        None
    };
    // Once it's the only Genmubot; the moved copy opens after it lets go of the profile.
    #[cfg(target_os = "macos")]
    if let Some(config) = configuration.as_ref().filter(|config| !config.background())
        && _instance.is_some()
        && !arguments.custom_location(&desktop::configuration::Environment::capture())
        && let Some(moved) = desktop::applications::offer(config.profile())
    {
        drop(_instance);
        desktop::applications::reopen(&moved)?;
        return Ok(());
    }
    #[cfg(all(windows, not(test)))]
    if !fixture {
        // Use Rune's Win32 CustomFrame so DWM strips the native titlebar (WM_NCCALCSIZE /
        // WM_NCACTIVATE) while preserving Aero Snap, rounded corners, and native resize edges.
        // Our own caption strip draws the controls alongside the team switcher.
        app = app.titlebar(rune::Titlebar::new(desktop::windows_chrome::HEIGHT).controls(false));
    }
    app = app.window_options(
        rune::WindowOptions::default().visible(
            !configuration
                .as_ref()
                .is_some_and(|config| config.background()),
        ),
    );
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Some(config) = &configuration {
        desktop::install_edge(&mut app, handle.clone(), config.profile());
    }
    #[cfg(all(feature = "fixtures", any(target_os = "macos", target_os = "windows")))]
    if tooling.scene.is_some()
        && !tooling.headless()
        && std::env::var_os("GENMUBOT_SCENE_EDGE").is_some()
    {
        desktop::install_scene_edge(&mut app, handle.clone());
    }
    if configuration.is_some() {
        app = app
            .keep_running()
            .release_gpu_when_closed()
            .on_focus(desktop::on_focus)
            .on_quit(|s, _| controller::flush_preferences(s))
            .on_close(close);
    }
    // Let native scene tests exercise the real close path with no live profile.
    #[cfg(feature = "fixtures")]
    if tooling.scene.is_some()
        && !tooling.headless()
        && arguments
            .rune_args()
            .iter()
            .any(|arg| arg == "--inspect-socket")
    {
        app = app.keep_running().release_gpu_when_closed().on_close(close);
    }
    let startup_update = hooks.policy().startup_updates_enabled
        && desktop::updates_expected()
        && !fixture
        && configuration.is_some();
    let root_profile = configuration
        .as_ref()
        .map(|config| config.profile().to_path_buf());
    let profile = configuration.as_ref().map(desktop::accounts::last);
    let crash_dir = configuration
        .as_ref()
        .map(|config| crashes::dir(config.profile()));
    // Only the official build counts usage. Without a folder for it there is no switch either.
    let usage_dir = configuration
        .as_ref()
        .filter(|_| crashes::default_enabled())
        .map(|config| usage::dir(config.profile()));
    let version = option_env!("GENMUBOT_DESKTOP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    // A debug build's panics are the developer's own.
    if let Some(dir) = crash_dir.clone().filter(|_| !cfg!(debug_assertions)) {
        crashes::install("rune", version, dir.clone());
        std::thread::spawn(move || crashes::upload(&dir, &crashes::report_url()));
    }
    app = app.init(move || {
        genmubot_client_core::i18n::init(None);
        let mut state = State {
            fixture,
            crash_reports: crash_dir.as_deref().is_some_and(crashes::enabled),
            crash_dir,
            usage_stats: usage_dir.as_deref().is_some_and(usage::enabled),
            usage_dir,
            startup_update,
            update_notice: startup_update.then_some(model::UpdateNotice::Checking),
            onboarding: if fixture {
                Default::default()
            } else {
                onboarding::Onboarding::desktop()
            },
            ..State::default()
        };
        if let Some(root) = &root_profile {
            if !fixture
                && let Some(dir) = &state.usage_dir
                && !dir.join("choice").exists()
            {
                // The local server reads the same file, so what the region starts with is written.
                let _ = usage::set_enabled(dir, state.usage_stats);
            }
            if !fixture
                && state.usage_stats
                && let Some(dir) = &state.usage_dir
                && let Some((channel, from_version, to_version, result)) =
                    usage::note_launch_version(dir, root, version)
            {
                usage::track_ui(
                    &state,
                    "app.updated",
                    serde_json::json!({
                        "channel": channel,
                        "from_version": from_version,
                        "to_version": to_version,
                        "result": result,
                    }),
                );
                if result == "rolled_back" {
                    usage::track_ui(
                        &state,
                        "error.user_blocked",
                        serde_json::json!({
                            "category": "update_failed",
                            "provider_id": "updater",
                            "recoverable_shown": true,
                        }),
                    );
                }
            }
        }
        if let Some(profile) = &profile {
            controller::restore_look(&mut state, profile);
            state.onboarding.language_first = !fixture && onboarding::first_run(profile);
            if !fixture && !state.onboarding.language_first && startup_error.is_none() {
                controller::restore_snapshot(&mut state, profile);
            }
        }
        if let Some(error) = startup_error {
            state.status = error.clone();
            state.error = Some(error);
        }
        state
    });
    #[cfg(target_os = "macos")]
    let trial_profile = _instance
        .as_ref()
        .and(configuration.as_ref())
        .map(|config| config.profile().to_path_buf());
    #[cfg(windows)]
    let caption_handle = handle.clone();
    #[cfg(target_os = "linux")]
    let startup = handle.clone();
    let start = move |config: &desktop::configuration::Configuration| {
        match desktop::init(handle.clone(), config) {
            #[cfg(windows)]
            Err(error) => {
                let _ = rfd::MessageDialog::new()
                    .set_title("Genmubot")
                    .set_description(format!(
                        "{}\n{}",
                        genmubot_client_core::i18n::t(&error, &[]),
                        genmubot_client_core::i18n::t("请重新打开应用以重试。", &[])
                    ))
                    .set_level(rfd::MessageLevel::Error)
                    .show();
                handle.update(|_, tx| tx.quit());
            }
            #[cfg(not(windows))]
            Err(error) => {
                handle.open();
                handle.update(move |state, _| {
                    // No updater runs without the desktop, so the gate would never lift.
                    state.startup_update = false;
                    state.status = error.clone();
                    state.error = Some(error);
                });
            }
            // With an update channel the desktop poll starts the backend once the
            // startup check allows it.
            #[cfg(updates)]
            Ok(()) => {}
            #[cfg(not(updates))]
            Ok(()) => {
                handle.update(|state, _| {
                    if !state.fixture {
                        desktop::start(state);
                    }
                });
            }
        }
    };
    // Wayland does not create a hidden main window. Start the same workbench
    // from the event loop before waiting for a window that may never be shown.
    #[cfg(target_os = "linux")]
    if let Some(config) = configuration.clone().filter(|config| config.background()) {
        let background_start = start.clone();
        startup.update(move |_, _| background_start(&config));
        configuration = None;
    }
    let result = app
        .on_window(move |window| {
            #[cfg(windows)]
            {
                desktop::set_window_icon(window);
                if !cfg!(test) && !fixture {
                    desktop::windows_chrome::install(window);
                    let window = window.clone();
                    caption_handle.update(move |state, _| state.caption_window = Some(window));
                }
            }
            if !fixture {
                desktop::on_window(window);
            }
        })
        .on_ready(move |_window| {
            let Some(config) = configuration.clone() else {
                return;
            };
            #[cfg(any(target_os = "macos", windows))]
            desktop::window_size::on_show(_window);
            start(&config);
        })
        .standard_menus()
        .try_run();
    // AppKit can close the native window before Rune delivers the quit hook.
    desktop::window_size::save();
    desktop::shutdown();
    crate::art::set_wake(None);
    crate::art::clear_sprite_cache();
    crate::snapshot::flush_all();
    #[cfg(target_os = "macos")]
    if desktop::updater::CLIENT_HOT_PREVIEW
        && result.is_ok()
        && let Some(profile) = trial_profile
    {
        desktop::updater::client_ran(&profile);
    }
    drop(_instance);
    result?;
    #[cfg(updates)]
    desktop::finish_update()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn release_window_caches_clears_reconstructible_caches_and_keeps_tray_keys() {
        let mut state = State::default();
        let cache = rune::ImageCache::new(Arc::new(|| {}));
        let image = cache.rgba(1, 1, Arc::<[u8]>::from([0, 0, 0, 255]));
        assert_eq!(image.wait(), Ok([1, 1]));
        state
            .artwork
            .borrow_mut()
            .insert("bot-avatar".into(), image);
        desktop::downloads::seed_picture("bot/close-test");
        state
            .panel_cache
            .insert(model::USAGE_LIMITS.into(), json!({"ok": true}));
        state
            .panel_cache
            .insert("/genmu/plan".into(), json!({"tier": "pro"}));
        state
            .panel_cache
            .insert("/storage".into(), json!({"bytes": 999}));
        state
            .panel_cache
            .insert("/market".into(), json!({"items": [1, 2, 3]}));

        release_window_caches(&mut state);

        assert!(state.artwork.borrow().is_empty());
        assert!(desktop::downloads::picture("bot/close-test").is_none());
        assert!(state.panel_cache.contains_key(model::USAGE_LIMITS));
        assert!(state.panel_cache.contains_key("/genmu/plan"));
        assert!(!state.panel_cache.contains_key("/storage"));
        assert!(!state.panel_cache.contains_key("/market"));
    }

    #[test]
    fn a_menu_in_the_workbench_does_not_end_the_remote_screen_in_another_window() {
        let size = (1180.0, 800.0);
        let mut spec = rune::AppSpec::new("Main", size, State::default, view::view);
        spec.poll = Some(poll);
        let mut rt = rune::App::new(spec)
            .turn_scope_with_key(view::popout::enter, view::popout::leave)
            .headless_runtime(size, rune::Env::new(false, 1.0));
        rt.state.fixture = true;
        rt.update(|s, _| fixtures::screen(s));
        rt.frame(0.0);
        let window = rt
            .state
            .popouts
            .panel()
            .expect("screen window")
            .key()
            .to_owned();
        for menu in [None, Some("chat-more".to_owned())] {
            rt.update(|s, _| {
                if menu.is_some() {
                    s.panel = menu.clone();
                }
            });
            rt.frame(0.6);
            rt.frame(0.6);
            assert_eq!(rt.find("workbench-menu").is_some(), menu.is_some());
            rt.with_window(&window, |w| {
                w.frame(0.0);
                assert!(w.find("screen-picture").is_some(), "{menu:?}");
            })
            .unwrap();
        }
    }

    #[test]
    fn aurora_ticks_defer_idle_business_polls_and_wake_on_actions_or_commits() {
        let state = State {
            fixture: true,
            ready: true,
            glass_mode: "flow".into(),
            selected: Some("alpha".into()),
            bots: vec![json!({"id": "alpha", "name": "Alpha", "provider": "codex"})],
            boot: json!({"_rune_fixture_animation": true}),
            ..State::default()
        };
        state.motion.observe(1180.0, true, false);
        let mut rt = rune::Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        // Simulate 15 Hz Flow aurora ticks for 1.0 second while completely idle.
        for step in 0..15 {
            let t = step as f64 / 15.0;
            rt.update_if(move |s, tx| poll(s, t, tx));
        }
        let idle_business_polls = rt.state.motion.business_polls;
        assert!(
            idle_business_polls <= 3,
            "15 Hz idle aurora must defer business pollers to <= 3 runs/sec (2 Hz heartbeat), got {idle_business_polls}"
        );

        // Queuing an Action wakes business pollers immediately on the very next tick.
        rt.state.actions.push(crate::model::Action::Refresh);
        rt.update_if(|s, tx| poll(s, 1.01, tx));
        assert_eq!(
            rt.state.motion.business_polls,
            idle_business_polls + 1,
            "queued Action must bypass aurora deferral immediately"
        );

        // Connected Bridge with loaded preferences skips redundant preferences_fingerprint()
        // hashing on unchanged commits within the 500 ms window.
        let (mut connected, _mock) = controller::test_support::connected();
        connected.glass_mode = "flow".into();
        connected.bots = vec![json!({"id": "alpha", "name": "Alpha", "provider": "codex"})];
        if let Some(bridge) = connected.bridge.as_mut() {
            bridge.set_preferences_loaded_for_test();
        }
        let mut live_rt = rune::Runtime::new(
            connected,
            crate::view::view,
            (1180.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        live_rt.frame(0.0);
        controller::reset_prefs_fingerprint_calls_for_test();
        for step in 0..10 {
            let t = step as f64 / 30.0; // 0.00s..0.30s (< 0.50s), same commit_generation
            live_rt.update_if(move |s, tx| controller::poll(s, t, tx));
        }
        assert_eq!(
            controller::prefs_fingerprint_calls(),
            1,
            "unchanged idle controller::poll ticks within 500 ms must hash preferences only once"
        );
    }
}
