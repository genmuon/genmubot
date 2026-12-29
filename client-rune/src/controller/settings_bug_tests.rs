use super::*;
use crate::bot_operations::{BotAction, BotResult, Effect, Intent, Resource};
use crate::model::{ModelTarget, RoutineChange, UsageUnit};

fn poll_once(state: &mut State) {
    poll(state, 0.0, &mut Tx::default());
}

fn unwrap_action(action: &Action) -> &Action {
    match action {
        Action::Scoped { action, .. } => action,
        other => other,
    }
}

fn prefs_event(session: u32, owner: &str, primary: &str, value: Value) -> Event {
    Event::Preferences {
        session,
        scope: PreferenceScope {
            owner: owner.into(),
            primary: primary.into(),
        },
        connection: primary.into(),
        value,
    }
}

#[test]
fn b1_waits_for_computer_rolls_back_backup_model_and_bot_mutations() {
    let (mut state, commands, _events) = tests::connected();
    state.pending_computer_moves.insert("alpha".into(), 9);
    state.backup_busy = true;
    state.dispatch(Action::ImportBackup {
        path: "/tmp/test.gbak".into(),
        passphrase: None,
    });
    poll_once(&mut state);
    assert!(!state.backup_busy);
    assert!(state.backup_error.is_some());
    assert!(state.error.is_some());
    assert!(commands.try_recv().is_err());

    let target = ModelTarget {
        bot: "alpha".into(),
        thread: None,
    };
    state.error = None;
    state
        .pending_composer_speeds
        .insert(target.clone(), Some("fast".into()));
    state.dispatch(Action::ChooseModel {
        id: "alpha".into(),
        body: json!({"model": "gpt-5"}),
    });
    poll_once(&mut state);
    assert!(!state.pending_composer_speeds.contains_key(&target));
    assert_eq!(
        state.model_changes.get(&target),
        Some(&ModelChangeStatus::Failed)
    );
    assert!(state.error.is_some());
    assert!(commands.try_recv().is_err());

    state.error = None;
    state.bot_details.errors.clear();
    state.dispatch(Action::BotOperation(BotAction::Rename {
        bot: "alpha".into(),
        name: "Renamed".into(),
    }));
    poll_once(&mut state);
    assert!(state.bot_details.errors.contains_key("/bots/alpha"));
    assert!(state.error.is_some());
    assert!(commands.try_recv().is_err());
}

#[test]
fn b3_same_workbench_reconnect_preserves_desktop_widgets_and_shelf_preferences() {
    let (mut state, _commands, events) = tests::connected();
    let initial_widgets = json!({
        "usage": { "mode": "full", "frame": { "position": [10, 20], "size": [400, 500], "scale": 2.0 } }
    });
    let initial_shelf = json!({
        "links": [],
        "stacks": ["work"],
        "front": "usage"
    });
    events
        .send(prefs_event(
            0,
            "owner-1",
            "primary-1",
            json!({
                "desktopWidgets": initial_widgets,
                "shelfPreferences": initial_shelf,
            }),
        ))
        .unwrap();
    poll_once(&mut state);
    assert!(state.island_dock.windows.contains_key("usage"));
    assert_eq!(saved(&state)["shelfPreferences"]["front"], "usage");

    // Simulate live in-memory updates right before a disconnect.
    state
        .island_dock
        .glance
        .restore(&json!({ "links": [], "stacks": ["live"], "front": "space" }));
    state.island_dock.windows.clear();
    state.island_dock.restore_windows(&json!({
        "space": { "mode": "icon", "frame": { "position": [30, 40], "size": [64, 64], "scale": 2.0 } }
    }));

    // Same-workbench SessionReset + reconnect delivers stale on-disk snapshot.
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    events
        .send(prefs_event(
            1,
            "owner-1",
            "primary-1",
            json!({
                "desktopWidgets": initial_widgets,
                "shelfPreferences": initial_shelf,
            }),
        ))
        .unwrap();
    poll_once(&mut state);

    assert!(state.island_dock.windows.contains_key("space"));
    assert!(!state.island_dock.windows.contains_key("usage"));
    assert_eq!(saved(&state)["shelfPreferences"]["front"], "space");

    // Switching to another workbench must load the new workbench's preferences.
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(2)).unwrap();
    events
        .send(prefs_event(
            2,
            "owner-2",
            "primary-2",
            json!({
                "desktopWidgets": initial_widgets,
                "shelfPreferences": initial_shelf,
            }),
        ))
        .unwrap();
    poll_once(&mut state);
    assert!(state.island_dock.windows.contains_key("usage"));
    assert!(!state.island_dock.windows.contains_key("space"));
    assert_eq!(saved(&state)["shelfPreferences"]["front"], "usage");
}

#[test]
fn b4_switching_usage_range_while_disconnected_does_not_wedge_pending() {
    let mut state = State {
        ready: true,
        backend_session: Some(1),
        ..State::default()
    };
    state.read_usage_report(30);
    assert!(state.usage.pending);
    assert_eq!(state.usage.days, 30);

    // Disconnect and switch range to 7 days.
    state.backend_session = None;
    state.actions.clear();
    state.read_usage_report(7);
    assert_eq!(state.usage.days, 7);
    assert!(!state.usage.pending);
    assert!(state.actions.is_empty());

    // Reconnect and read 7 days again: must dispatch instead of being skipped.
    state.backend_session = Some(2);
    state.read_usage_report(7);
    assert!(state.usage.pending);
    assert!(
        state
            .actions
            .iter()
            .map(unwrap_action)
            .any(|a| matches!(a, Action::ReadPanel(path) if path.contains("days=7")))
    );
}

#[test]
fn b5_preferences_fingerprint_tracks_shelf_preferences_and_desktop_widgets() {
    let mut state = State::default();
    let baseline = preferences_fingerprint(&state);
    assert_eq!(baseline, preferences_fingerprint(&state));

    state
        .island_dock
        .glance
        .restore(&json!({ "links": [], "stacks": ["focus"], "front": "space" }));
    let after_shelf = preferences_fingerprint(&state);
    assert_ne!(after_shelf.0, baseline.0);
    assert_eq!(after_shelf, preferences_fingerprint(&state));

    state.island_dock.restore_windows(&json!({
        "usage": { "mode": "full", "frame": { "position": [12, 34], "size": [420, 640], "scale": 2.0 } }
    }));
    let after_windows = preferences_fingerprint(&state);
    assert_ne!(after_windows.0, after_shelf.0);
    assert_eq!(after_windows, preferences_fingerprint(&state));

    let layout = json!({ "columns": [["bots"]] });
    state.island_dock.layouts.insert("Writing".into(), layout);
    let after_layout = preferences_fingerprint(&state);
    assert_ne!(after_layout.0, after_windows.0);
    assert_eq!(after_layout, preferences_fingerprint(&state));
}

#[test]
fn b6_save_settings_mirrors_currency_stay_online_and_keep_awake_into_boot() {
    let mut state = State {
        backend_session: Some(5),
        boot: json!({
            "currency": "USD",
            "stay_online": false,
            "keep_awake": false,
        }),
        ..State::default()
    };
    let job = MutationJob::from_action(
        Some(&state),
        5,
        Action::SaveSettings(json!({
            "currency": "JPY",
            "stay_online": true,
            "keep_awake": true,
        })),
    );
    assert!(job.surfaces_dispatch_error);

    let reply = json!({
        "currency": "JPY",
        "stay_online": true,
        "keep_awake": true,
    });
    assert!(
        apply_settings_saved(5, None, None, None, None, &reply).run(&mut state, &mut Tx::default())
    );
    assert_eq!(state.boot["currency"], "JPY");
    assert_eq!(state.boot["stay_online"], true);
    assert_eq!(state.boot["keep_awake"], true);

    // Wrong session must not mutate state.boot.
    assert!(
        !apply_settings_saved(4, None, Some("CNY".into()), None, None, &json!({}))
            .run(&mut state, &mut Tx::default())
    );
    assert_eq!(state.boot["currency"], "JPY");
}

#[test]
fn b7_remote_shared_preferences_language_change_invalidates_cache_and_notifies_worker() {
    let (mut state, commands, events) = tests::connected();
    // Switch ja -> zh so process-global i18n ends on zh for sibling UI tests.
    state.language = "ja".into();
    state.panel = Some("settings".into());
    state
        .panel_cache
        .insert("/settings".into(), json!({"currency": "USD"}));
    state
        .panel_cache
        .insert("/connector-widgets/calendar".into(), json!({"items": []}));
    state
        .bridge
        .as_mut()
        .unwrap()
        .set_preferences_loaded_for_test();

    let expected = saved(&state);
    let mut remote = expected.clone();
    remote["language"] = json!("zh");
    events
        .send(Event::SharedPreferences {
            session: 0,
            expected,
            value: remote,
        })
        .unwrap();
    poll_once(&mut state);

    assert_eq!(state.language, "zh");
    assert!(state.panel_cache.is_empty());
    let sent: Vec<Command> = commands.try_iter().collect();
    assert!(
        sent.iter().any(|cmd| matches!(
            cmd,
            Command::Action(Action::Scoped { session: 0, action })
                if matches!(action.as_ref(), Action::SetLanguage(lang) if lang == "zh")
        )),
        "worker must receive SetLanguage command on remote language change"
    );
    assert!(
        sent.iter().any(|cmd| matches!(
            cmd,
            Command::Action(Action::Scoped { session: 0, action })
                if matches!(action.as_ref(), Action::ReadPanel(path) if path == "/settings")
        )),
        "open settings panel must re-read after language change"
    );
}

#[test]
fn b8_apply_connected_rereads_open_settings_and_bot_details_panels() {
    for (panel, expected_paths) in [
        ("settings", vec!["/settings"]),
        ("about", vec!["/settings"]),
        (
            crate::view::vault::PERSONAL_PAGE,
            vec![crate::view::vault::PERSONAL_PATH],
        ),
        ("providers", vec!["/providers", "/computers"]),
        (
            crate::view::panels::OWNED_TEAMS_PAGE,
            vec![crate::view::panels::OWNED_TEAMS],
        ),
    ] {
        let mut state = State {
            panel: Some(panel.into()),
            ..State::default()
        };
        apply_connected(&mut state, 9);
        assert_eq!(state.backend_session, Some(9));
        for expected in expected_paths {
            assert!(
                state
                    .actions
                    .iter()
                    .map(unwrap_action)
                    .any(|a| matches!(a, Action::ReadPanel(path) if path == expected)),
                "panel={panel} should dispatch ReadPanel({expected})"
            );
        }
    }

    // Bot settings panel refreshes its active tab when connection becomes ready.
    let mut state = State {
        ready: false,
        panel: Some("bot-settings".into()),
        bots: vec![json!({"id": "b1", "name": "Alpha"})],
        ..State::default()
    };
    state.bot_details.bot = Some("b1".into());
    state.bot_details.tab = Some(crate::view::bot_details::Tab::Routines);
    apply_connected(&mut state, 11);
    apply(
        &mut state,
        Event::Status {
            ready: true,
            message: String::new(),
        },
        &mut Tx::default(),
    );
    assert!(
        state
            .actions
            .iter()
            .map(unwrap_action)
            .any(|a| matches!(a, Action::ReadPanel(path) if path == "/bots/b1/routines")),
        "open bot-settings routines tab should re-read when ready"
    );
}

#[test]
fn b9_open_usage_preserves_budget_export_and_storage_state() {
    let mut state = State {
        backend_session: Some(3),
        ..State::default()
    };
    state.usage.days = 7;
    state.usage.unit = UsageUnit::Cost;
    state.usage.storage = true;
    state.usage.budget_editing = true;
    state.usage.budget_busy = true;
    state.usage.budget_error = Some("save failed".into());
    state.usage.export_busy = true;
    state.usage.report = json!({"total_usd": 12.5});

    state.open_usage();

    assert_eq!(state.panel.as_deref(), Some("usage"));
    assert_eq!(state.usage.days, 7);
    assert_eq!(state.usage.unit, UsageUnit::Cost);
    assert!(state.usage.storage);
    assert!(state.usage.budget_editing);
    assert!(state.usage.budget_busy);
    assert_eq!(state.usage.budget_error.as_deref(), Some("save failed"));
    assert!(state.usage.export_busy);
    assert_eq!(state.usage.report["total_usd"], 12.5);
}

#[test]
fn b10_deleted_bot_without_main_fallback_calls_deselect_bot() {
    let mut state = State {
        ready: true,
        backend_session: Some(4),
        selected: Some("solo".into()),
        running: true,
        bots: vec![json!({"id": "solo", "name": "Solo"})],
        ..State::default()
    };
    let action = BotAction::DeleteBot {
        bot: "solo".into(),
        intent: Intent::DeleteBot {
            bot: "solo".into(),
            files: false,
        },
    };
    let result = BotResult {
        resource: Resource::Bot("solo".into()),
        value: json!({}),
        readback: None,
        effect: Effect::DeletedBot("solo".into()),
        refresh_workbench: false,
    };
    apply_bot_operation(&mut state, CapturedBotAction(action), Ok(result), None);

    assert!(state.selected.is_none());
    assert!(state.selection_explicitly_cleared);
    assert!(!state.running);
    assert!(
        state
            .actions
            .iter()
            .map(unwrap_action)
            .any(|a| matches!(a, Action::DeselectBot))
    );
}

#[test]
fn i1_settings_and_management_mutation_rejections_surface_error() {
    let actions = vec![
        Action::SaveSettings(json!({"currency": "JPY"})),
        Action::MoveSpace("/tmp/space".into()),
        Action::AccountSignOut,
        Action::ProviderOperation {
            id: "codex".into(),
            operation: "toggle".into(),
            body: json!({}),
            computer: None,
        },
        Action::SaveVendor {
            id: None,
            body: json!({"name": "Acme"}),
            computer: None,
        },
        Action::DeleteVendor {
            id: "v1".into(),
            computer: None,
        },
        Action::Routine {
            bot_id: "alpha".into(),
            change: RoutineChange::Delete("r1".into()),
        },
        Action::CreateBot {
            name: "Beta".into(),
            emoji: String::new(),
            appearance: serde_json::Map::new(),
            group: None,
            approval: None,
            purpose: "help".into(),
            provider: None,
        },
        Action::SaveBot {
            id: "alpha".into(),
            body: json!({"name": "Alpha2"}),
        },
        Action::BotOperation(BotAction::Rename {
            bot: "alpha".into(),
            name: "Alpha3".into(),
        }),
    ];

    for action in actions {
        let (mut state, commands, _events) = tests::connected();
        state.busy = true;
        state
            .bridge
            .as_mut()
            .unwrap()
            .pending_operations
            .insert(99, PendingOperation::Blocking);
        state.error = None;
        state.dispatch(action);
        poll_once(&mut state);
        assert!(
            state.error.is_some(),
            "busy dispatch rejection must surface error"
        );
        assert!(commands.try_recv().is_err());
    }

    // ExportUsageCsv rejection when disconnected must also surface error.
    let (mut state, _commands, _events) = tests::connected();
    state.backend_session = None;
    state.bridge.as_mut().unwrap().session = None;
    state.usage.export_busy = true;
    state.error = None;
    state.actions.push(Action::ExportUsageCsv { days: 30 });
    poll_once(&mut state);
    assert!(!state.usage.export_busy);
    assert!(state.error.is_some());
}

#[test]
fn i3_failed_import_backup_keeps_selected_file_path_for_retry() {
    let mut state = State {
        backend_session: Some(7),
        backup_busy: true,
        backup_import_confirm: Some("/tmp/chosen.gbak".into()),
        ..State::default()
    };

    assert!(
        apply_backup_mutation(7, true, false, Err("wrong passphrase".into()))
            .run(&mut state, &mut Tx::default())
    );
    assert!(!state.backup_busy);
    assert_eq!(state.backup_error.as_deref(), Some("wrong passphrase"));
    assert_eq!(
        state.backup_import_confirm.as_deref(),
        Some("/tmp/chosen.gbak")
    );

    state.backup_busy = true;
    assert!(apply_backup_mutation(7, true, false, Ok(())).run(&mut state, &mut Tx::default()));
    assert!(!state.backup_busy);
    assert!(state.backup_error.is_none());
    assert!(state.backup_import_confirm.is_none());
}

#[test]
fn a_backup_that_went_through_is_told_on_its_page_and_in_the_chat_once_that_is_closed() {
    let done = |s: &mut State| {
        assert!(apply_backup_mutation(7, false, true, Ok(())).run(s, &mut Tx::default()));
    };
    let mut state = State {
        fixture: true,
        ready: true,
        backend_session: Some(7),
        ..State::default()
    };
    crate::view::panels::open(&mut state, crate::view::panels::storage::PAGE, None);
    let mut rt = rune::Runtime::new(
        state,
        crate::view::view,
        (1180.0, 800.0),
        rune::Env::new(false, 1.0),
    );
    rt.update(|s, _| done(s));
    rt.frame(0.0);
    assert!(rt.find("backup-notice").is_some() && rt.state.notice.is_none());
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find("backup-create").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.backup_busy && rt.state.backup_notice.is_none());
    rt.update(|s, _| {
        done(s);
        crate::view::panels::close(s);
        assert!(s.backup_notice.is_none() && s.notice.is_none());
        done(s);
    });
    assert!(rt.state.backup_notice.is_none() && rt.state.notice.is_some());
}

#[test]
fn i5_cmd_comma_toggles_settings_and_escape_cancels_docked_budget_editing() {
    let mut state = State {
        ready: true,
        ..State::default()
    };
    let mut tx = Tx::default();
    let cmd_comma: rune::KeyEvent = rune::Key::Command(',').into();

    // Opens Settings when no panel is open.
    assert!(crate::view::window_key(&mut state, &cmd_comma, &mut tx));
    assert_eq!(state.panel.as_deref(), Some("settings"));

    // Closes Settings when a settings page is open.
    state.panel = Some("appearance".into());
    assert!(crate::view::window_key(&mut state, &cmd_comma, &mut tx));
    assert!(state.panel.is_none());

    // Escape cancels docked usage budget editing.
    let esc: rune::KeyEvent = rune::Key::Escape.into();
    state.usage.budget_editing = true;
    state.usage.budget_error = Some("invalid".into());
    assert!(crate::view::window_key(&mut state, &esc, &mut tx));
    assert!(!state.usage.budget_editing);
    assert!(state.usage.budget_error.is_none());

    // Escape while budget_busy is consumed without cancelling editing.
    state.usage.budget_editing = true;
    state.usage.budget_busy = true;
    assert!(crate::view::window_key(&mut state, &esc, &mut tx));
    assert!(state.usage.budget_editing);
}

#[test]
fn i6_and_a1_sidebar_settings_highlight_and_unified_open_clear_error() {
    use rune::{Env, Runtime};

    // Desktop owner bar highlights settings, account, and screen entries accurately,
    // and clicking settings clears stale chat error via unified open_panel -> panels::open.
    let mut desktop_state = State {
        fixture: true,
        ready: true,
        boot: json!({
            "capabilities": { "remote_screen": true }
        }),
        bots: vec![json!({"id": "b1", "name": "Alpha"})],
        owner_bar: vec!["screen".into(), "account".into(), "settings".into()],
        error: Some("stale chat error".into()),
        ..State::default()
    };
    desktop_state.selected = Some("b1".into());
    desktop_state.island_dock.collapsed = true;
    let mut rt = Runtime::new(
        desktop_state,
        crate::view::view,
        (1280.0, 800.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("settings-key").is_some());
    let fill_of = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} rendered"))
            .fill
    };
    let idle_settings_fill = fill_of(&rt, "settings-key");
    let idle_screen_fill = fill_of(&rt, "screen-entry");

    rt.click("settings-key");
    rt.frame(0.0);
    assert_eq!(rt.state.panel.as_deref(), Some("settings"));
    assert!(rt.state.error.is_none());
    let active_settings_fill = fill_of(&rt, "settings-key");
    assert_ne!(
        active_settings_fill, idle_settings_fill,
        "settings-key should be highlighted when settings panel is open"
    );

    rt.update(|s, _| s.panel = Some(crate::view::panels::screen::PAGE.into()));
    rt.frame(1.0);
    assert_ne!(
        fill_of(&rt, "screen-entry"),
        idle_screen_fill,
        "screen-entry should be highlighted when screen panel is open"
    );
    assert_ne!(
        fill_of(&rt, "settings-key"),
        active_settings_fill,
        "settings-key must not stay highlighted when screen panel is open"
    );

    // Mobile tab-me highlights exclusively when a settings page is active and clears stale error.
    let mobile_state = State {
        fixture: true,
        ready: true,
        bots: vec![json!({"id": "b1", "name": "Alpha"})],
        error: Some("stale mobile chat error".into()),
        ..State::default()
    };
    let mut mobile_rt = Runtime::new(
        mobile_state,
        crate::view::view,
        (390.0, 820.0),
        Env::new(false, 1.0),
    );
    mobile_rt.frame(0.0);
    assert!(mobile_rt.find("tab-me").is_some());
    mobile_rt.click("tab-me");
    mobile_rt.frame(0.0);
    assert_eq!(mobile_rt.state.panel.as_deref(), Some("settings"));
    assert!(mobile_rt.state.error.is_none());
    assert!(
        !mobile_rt
            .state
            .edits
            .contains_key("settings-mobile-reading")
    );
}

#[test]
fn reconnecting_keeps_what_is_typed_in_bot_settings() {
    use crate::view::bot_details::Tab;
    let typed = |tab| {
        let mut state = State {
            ready: true,
            backend_session: Some(1),
            panel: Some("bot-settings".into()),
            bots: vec![json!({"id": "b1", "name": "Alpha"})],
            ..State::default()
        };
        state.bot_details.bot = Some("b1".into());
        state.bot_details.tab = Some(tab);
        state.bot_details.name = TextEdit::new("Half a na");
        state.bot_details.renaming = true;
        state
            .edits
            .insert("bot-skill-search".into(), TextEdit::new("notes"));
        state
    };
    let ready = |state: &mut State, ready| {
        let message = String::new();
        apply(state, Event::Status { ready, message }, &mut Tx::default());
    };

    // Two failed list reads, then one that works: the session is the same.
    let mut state = typed(Tab::Memory);
    state.bot_details.avatar_editing = true;
    state
        .edits
        .insert("bot-avatar-body-custom".into(), TextEdit::new("a fox"));
    ready(&mut state, false);
    ready(&mut state, true);
    assert!(state.bot_details.renaming);
    assert_eq!(state.bot_details.name.text, "Half a na");
    assert!(state.bot_details.avatar_editing);
    assert_eq!(state.edits["bot-avatar-body-custom"].text, "a fox");
    assert_eq!(state.edits["bot-skill-search"].text, "notes");
    assert!(
        state
            .actions
            .iter()
            .any(|a| matches!(unwrap_action(a), Action::ReadPanel(_)))
    );

    // The backend started again: a new session.
    let mut state = typed(Tab::Profile);
    apply(&mut state, Event::SessionReset, &mut Tx::default());
    apply(&mut state, Event::Connected(2), &mut Tx::default());
    ready(&mut state, true);
    assert!(state.bot_details.renaming);
    assert_eq!(state.bot_details.name.text, "Half a na");
}

#[test]
fn a_language_changed_elsewhere_reads_the_open_storage_page_again() {
    let (mut state, commands, events) = tests::connected();
    // Ends on zh, as the tests beside this one expect.
    state.language = "ja".into();
    state.panel = Some("usage".into());
    state.usage.storage = true;
    state
        .panel_cache
        .insert(USAGE_STORAGE.into(), json!({"kinds": []}));
    state
        .bridge
        .as_mut()
        .unwrap()
        .set_preferences_loaded_for_test();
    let expected = saved(&state);
    let mut value = expected.clone();
    value["language"] = json!("zh");
    events
        .send(Event::SharedPreferences {
            session: 0,
            expected,
            value,
        })
        .unwrap();
    poll_once(&mut state);
    assert!(!state.panel_cache.contains_key(USAGE_STORAGE));
    assert!(state.usage.storage_pending);
    let reads = commands
        .try_iter()
        .filter(|command| {
            matches!(command, Command::Action(Action::Scoped { action, .. })
                if matches!(action.as_ref(), Action::ReadPanel(path) if path == USAGE_STORAGE))
        })
        .count();
    assert_eq!(reads, 1);
}
