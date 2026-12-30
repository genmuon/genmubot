use super::*;

#[test]
fn onboarding_telemetry_does_not_replay_setup_after_opt_in() {
    let home = tempfile::tempdir().unwrap();
    let mut state = State {
        usage_dir: Some(crate::usage::dir(home.path())),
        usage_stats: false,
        ..State::default()
    };
    state.onboarding.models_done();
    state.onboarding.completing_setup = true;
    state.onboarding.finished(Ok(()), &mut rune::Tx::default());
    crate::usage::toggle(&mut state);
    assert!(state.usage_stats);
    assert!(state.onboarding.take_telemetry(false, "light").is_empty());

    state.onboarding.completing_setup = true;
    state.onboarding.finished(Ok(()), &mut rune::Tx::default());
    let events = state.onboarding.take_telemetry(false, "light");
    assert_eq!(events[0].0, "onboarding.completed");
}

#[test]
fn onboarding_telemetry_drops_pending_events_outside_personal_sessions() {
    for (usage_stats, fixture, boot) in [
        (false, false, Value::Null),
        (true, true, Value::Null),
        (true, false, json!({"team": {}})),
    ] {
        let mut state = State {
            usage_stats,
            fixture,
            boot,
            ..State::default()
        };
        state.onboarding.phase = Phase::Models;
        state.onboarding.take_telemetry(false, "light");
        state.onboarding.models_done();
        state.onboarding.telemetry_auto_model = true;
        assert!(!state.onboarding.telemetry_events.is_empty());
        crate::controller::poll(&mut state, 0.0, &mut rune::Tx::default());
        assert!(state.onboarding.telemetry_events.is_empty());
        assert!(state.onboarding.telemetry_started_at.is_none());
        assert_eq!(state.onboarding.telemetry_seen_steps, 0);
        assert!(!state.onboarding.telemetry_auto_model);
    }
}

#[test]
fn onboarding_telemetry_keeps_the_first_run_flag_after_language_selection() {
    let mut o = Onboarding {
        phase: Phase::Login,
        language_first: true,
        ..Onboarding::default()
    };
    let welcome = o.take_telemetry(false, "light");
    assert_eq!(welcome[0].1["is_returning_device"], false);
    o.language_chosen();
    o.session(Some(3), Ok(json!({"configured":true})), false);
    let auth = o.take_telemetry(false, "light");
    assert_eq!(auth[0].1["step"], "auth");
    assert_eq!(auth[0].1["is_returning_device"], false);
}

#[test]
fn signing_in_with_a_primary_set_up_opens_it_without_the_setup_pages() {
    let mut o = Onboarding {
        session: Some(3),
        ..Onboarding::desktop()
    };
    o.signed_in(&json!({"account":{"genmu_id":"me"}}));
    assert!(o.quiet);
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            call: Call::Session,
            ..
        })
    ));
    o.reply(
        Kind::Session,
        Ok(json!({"account":{"genmu_id":"me"},"primary":{"id":"mac"}})),
    );
    assert!(o.quiet);
    assert!(matches!(
        o.take_request(),
        Some(Request::Call { call: Call::Select(Some(id)), .. }) if id == "mac"
    ));
    // The primary's Bots open the workbench: no model or Bot steps.
    o.reply(
        Kind::Select,
        Ok(json!({"bots":[{"id":"main","main":true}]})),
    );
    assert!(matches!(o.take_request(), Some(Request::Complete { .. })));
    o.finished(Ok(()), &mut rune::Tx::default());
    assert!(o.completed.is_none(), "a restored session is not setup");
}

#[test]
fn a_first_run_picks_the_language_before_the_sign_in_card() {
    let home = tempfile::tempdir().unwrap();
    assert!(first_run(home.path()));
    let scope = genmubot_client_core::PreferenceScope {
        owner: "gen12345678".into(),
        primary: "primary".into(),
    };
    genmubot_client_core::Preferences::load(Some(home.path()))
        .unwrap()
        .save_snapshot(&scope, &json!({"theme": "dark"}))
        .unwrap();
    assert!(!first_run(home.path()));

    // Set at launch, it outlasts the backend's first answer, which leads to signing in.
    let mut onboarding = Onboarding {
        language_first: true,
        ..Onboarding::desktop()
    };
    onboarding.session(Some(3), Ok(json!({"configured": true})), false);
    assert!(onboarding.phase == Phase::Login && onboarding.language_first);
    assert!(onboarding.take_request().is_none());
    let mut rt = team_runtime(onboarding);
    assert!(rt.find("onboarding-email").is_none());
    // The language alone: the look step has the themes.
    for choice in ["theme-grid", "colour-theme-teal"] {
        assert!(rt.find(choice).is_none(), "{choice}");
    }
    // The current language sits in a select_menu glass popover holding all fifteen.
    assert!(rt.find("option2").is_none());
    assert!(rt.find("onboarding-language-content").is_none());
    press(&mut rt, "onboarding-language-trigger");
    assert!(rt.find("onboarding-language-content").is_some());
    assert!(rt.find("onboarding-language-scrim").is_some());
    press(&mut rt, "option2");
    assert!(matches!(
        rt.state.actions.last(),
        Some(crate::model::Action::SetLanguage(code)) if code == "en"
    ));
    assert!(rt.find("option2").is_none());
    assert!(rt.find("onboarding-language-content").is_none());
    assert!(rt.find("onboarding-language-continue").unwrap().1 < 760.0);
    press(&mut rt, "onboarding-language-continue");
    assert!(rt.find("onboarding-email").is_some());
    assert!(rt.state.onboarding.look_edits.is_empty());
}

#[test]
fn the_email_key_asks_for_the_tick_before_sending_a_code() {
    let mut o = Onboarding {
        session: Some(3),
        phase: Phase::Login,
        ..Onboarding::desktop()
    };
    o.email = TextEdit::new("new@example.com");
    o.submit_email();
    assert!(o.take_request().is_none() && o.error.is_some());
    o.terms = true;
    o.submit_email();
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            call: Call::Start { .. },
            ..
        })
    ));
}

#[test]
fn a_saved_team_is_reopened_by_id_and_failure_offers_the_servers() {
    for result in [Err("Offline".into()), Ok(json!({"bots":[]}))] {
        let mut onboarding = Onboarding::desktop();
        onboarding.session(
            Some(7),
            Ok(json!({
                "account":{"genmu_id":"gen12345678"}, "active_team":{"id":"a","host":null}
            })),
            true,
        );
        assert!(matches!(
            onboarding.take_request(),
            Some(Request::Call { session: 7, call: Call::ResumeOwnedTeam(Some(team)) }) if team == "a"
        ));
        onboarding.reply(Kind::SelectOwnedTeam, result);
        assert!(onboarding.phase == Phase::Servers);
        assert!(onboarding.error.is_some());
        let mut rt = team_runtime(onboarding);
        for refresh in [false, true] {
            if refresh {
                press(&mut rt, "onboarding-refresh");
            }
            assert!(matches!(
                rt.state.onboarding.take_request(),
                Some(Request::Call {
                    session: 7,
                    call: Call::Hosts
                })
            ));
            rt.update(|s, _| {
                s.onboarding.reply(
                    Kind::Hosts,
                    Ok(json!({
                        "hosts":[{"id":"mac","online":true}],"primary":{"id":"mac"},
                        "owned_teams":{"teams":[{"id":"b","name":"B","host":{"online":true}}]}
                    })),
                );
            });
            rt.frame(0.0);
            assert!(rt.state.onboarding.take_request().is_none());
        }
        press(&mut rt, "owned-team-open-b");
        assert!(matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Call { session: 7, call: Call::ResumeOwnedTeam(Some(team)) }) if team == "b"
        ));
    }
}

#[test]
fn fresh_install_with_single_online_team_and_no_primary_enters_team_automatically() {
    let mut onboarding = Onboarding::default();
    onboarding.session(
        Some(9),
        Ok(json!({
            "configured": true,
            "account": {"genmu_id": "owner-1"},
            "primary": null,
            "owned_teams": {"teams": [
                {"id": "nas-team", "name": "Studio", "host": {"id": "h1", "online": true}}
            ]}
        })),
        true,
    );
    assert!(matches!(
        onboarding.take_request(),
        Some(Request::Call { session: 9, call: Call::ResumeOwnedTeam(Some(id)) })
            if id == "nas-team"
    ));
}

#[test]
fn fresh_install_with_primary_and_online_team_stops_on_server_picker() {
    let mut onboarding = Onboarding::default();
    onboarding.session(
        Some(11),
        Ok(json!({
            "configured": true,
            "account": {"genmu_id": "owner-1"},
            "primary": {"id": "personal-pc"},
            "owned_teams": {"teams": [
                {"id": "nas-team", "name": "Studio", "host": {"id": "h1", "online": true}}
            ]}
        })),
        true,
    );
    assert!(onboarding.phase == Phase::Servers);
    assert!(matches!(
        onboarding.take_request(),
        Some(Request::Call {
            session: 11,
            call: Call::Hosts
        })
    ));
    onboarding.reply(
        Kind::Hosts,
        Ok(json!({
            "hosts": [{"id": "personal-pc", "online": true}],
            "primary": {"id": "personal-pc"},
            "owned_teams": {"teams": [
                {"id": "nas-team", "name": "Studio", "host": {"id": "h1", "online": true}}
            ]}
        })),
    );
    assert!(
        onboarding.take_request().is_none(),
        "must not silently auto-connect to personal primary when an online owned team exists"
    );
}

#[test]
fn the_server_page_offers_the_teams_an_account_already_has() {
    let mut onboarding = Onboarding {
        session: Some(7),
        phase: Phase::Servers,
        ..Onboarding::default()
    };
    let hosts = json!({
        "hosts":[],
        "owned_teams":{"teams":[
            {"id":"online","name":"A","host":{"online":true}},
            {"id":"unbound","name":"B"},
            {"id":"offline","name":"C","host":{"online":false}}
        ]}
    });
    onboarding.reply(Kind::Hosts, Ok(hosts.clone()));
    let mut rt = team_runtime(onboarding);
    let (x, y) = rt.find("onboarding-refresh").unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    redraw(&mut rt);
    assert!(
        rt.state
            .key_name
            .as_ref()
            .is_some_and(|name| name.0 == tr("刷新"))
    );
    assert!(rt.state.onboarding.take_request().is_none());
    assert!(rt.find("onboarding-team-create").is_none());
    // A greyed Connect says why in the row, not only in a tooltip.
    assert!(shown(&rt, "未连接服务器") && shown(&rt, "团队服务器不在线"));
    assert!(!shown(&rt, "在线"));
    for id in ["unbound", "offline"] {
        assert!(rt.find(&format!("owned-team-settings-{id}")).is_none());
        press(&mut rt, &format!("owned-team-open-{id}"));
        assert!(rt.state.onboarding.take_request().is_none());
    }
    press(&mut rt, "owned-team-open-online");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call { session: 7, call: Call::ResumeOwnedTeam(Some(team)) }) if team == "online"
    ));
}

#[test]
fn the_server_page_retries_deletion_when_the_only_team_returns_online() {
    let mut onboarding = Onboarding {
        session: Some(7),
        phase: Phase::Servers,
        ..Onboarding::default()
    };
    let hosts = |online| {
        json!({
            "hosts":[],
            "owned_teams":{"teams":[
                {"id":"office","name":"Office","deleting":true,"host":{"online":online}}
            ]}
        })
    };
    onboarding.reply(Kind::Hosts, Ok(hosts(false)));
    let mut rt = team_runtime(onboarding);
    let retry = "owned-team-retry-deletion-office";
    assert!(rt.find("owned-team-open-office").is_none());
    assert!(rt.find("owned-team-settings-office").is_none());
    press(&mut rt, retry);
    assert!(rt.state.onboarding.take_request().is_none());
    press(&mut rt, "onboarding-team-delete-cancel");
    assert!(rt.state.onboarding.take_request().is_none());

    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Ok(hosts(true))));
    rt.frame(0.0);
    for reply in [
        json!({"id":"office","deleting":true,"warning":"Cleanup failed"}),
        json!({"id":"office"}),
    ] {
        let pending = reply["deleting"] == true;
        press(&mut rt, retry);
        assert!(matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Call {
                session: 7,
                call: Call::RetryTeamDeletion { id, erase_nas: true }
            }) if id == "office"
        ));
        rt.update(|s, _| s.onboarding.reply(Kind::RetryTeamDeletion, Ok(reply)));
        rt.frame(0.0);
        assert_eq!(rt.state.onboarding.error.is_some(), pending);
    }
    assert!(rt.find(retry).is_none());
}

#[test]
fn removing_a_pending_offline_team_requires_separate_confirmation() {
    let mut onboarding = Onboarding {
        session: Some(7),
        phase: Phase::Servers,
        ..Onboarding::default()
    };
    onboarding.reply(
        Kind::Hosts,
        Ok(json!({
            "hosts":[],
            "owned_teams":{"teams":[
                {"id":"office","name":"Office","deleting":true,"host":{"online":false}}
            ]}
        })),
    );
    let mut rt = team_runtime(onboarding);
    let retry = "owned-team-retry-deletion-office";
    press(&mut rt, retry);
    assert!(rt.state.onboarding.take_request().is_none());
    press(&mut rt, "onboarding-team-delete-confirm");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 7,
            call: Call::RetryTeamDeletion { id, erase_nas: false }
        }) if id == "office"
    ));
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::RetryTeamDeletion,
            Ok(json!({"id":"office","warning":"Cleanup was not confirmed"})),
        );
    });
    rt.frame(0.0);
    assert!(rt.find(retry).is_none());
    assert!(rt.state.onboarding.error.is_some());
}

#[test]
fn a_failed_account_can_switch_back_from_startup_even_while_retrying() {
    for size in [(1280.0, 860.0), (380.0, 760.0)] {
        let mut state = State {
            fixture: true,
            accounts: Some(vec![(1, "first@example.com".into(), None)]),
            onboarding: Onboarding::desktop(),
            ..State::default()
        };
        state.onboarding.session(
            None,
            Err("The second account's port is already in use".into()),
            true,
        );
        assert!(state.onboarding.phase == Phase::Starting);
        let mut rt = state_runtime(state, size);
        press(&mut rt, "onboarding-retry-session");
        assert!(matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Session { restore: true })
        ));
        assert!(rt.state.onboarding.busy);
        let (x, y) = rt
            .find("onboarding-account-1")
            .expect("startup failure must keep the other account reachable");
        assert!(x > 0.0 && x < size.0 && y > 0.0 && y < size.1);
        press(&mut rt, "onboarding-account-1");
        assert_eq!(
            rt.state.account_request.take(),
            Some(crate::model::AccountRequest::Switch(1))
        );
        rt.update(|s, _| s.accounts = None);
        rt.frame(0.0);
        assert!(rt.find("onboarding-account-1").is_none());
    }
}

#[test]
fn a_registered_machine_that_never_became_primary_leaves_this_computer_open() {
    let rt = state_runtime(
        State {
            fixture: true,
            onboarding: Onboarding {
                session: Some(1),
                account: Some("me".into()),
                phase: Phase::Servers,
                primary: None,
                hosts: vec![json!({"id":"mac","name":"Genmubot","online":false})],
                quiet: false,
                ..Onboarding::desktop()
            },
            ..State::default()
        },
        (1280.0, 860.0),
    );
    assert!(rt.find("onboarding-local").is_some());
}

#[test]
fn online_personal_workbenches_are_peers_even_when_the_last_one_is_offline() {
    for (id, key) in [
        ("mac", "onboarding-host-mac"),
        ("notes", "onboarding-host-notes"),
    ] {
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding: Onboarding {
                    session: Some(4),
                    account: Some("me".into()),
                    phase: Phase::Servers,
                    primary: Some("pc".into()),
                    hosts: vec![
                        json!({"id":"pc","name":"Studio","workbench":true,"online":false}),
                        json!({"id":"mac","name":"Laptop","workbench":true,"online":true,"local":true}),
                        json!({"id":"notes","name":"Notes","workbench":true,"online":true,"cloud":true}),
                    ],
                    quiet: false,
                    ..Onboarding::desktop()
                },
                ..State::default()
            },
            (1024.0, 800.0),
        );
        assert!(shown(&rt, "Laptop") && shown(&rt, "Notes"));
        assert!(rt.find("onboarding-local").is_none());
        press(&mut rt, key);
        assert!(matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Call {session:4, call:Call::Select(Some(ref host))}) if host == id
        ));
    }
}

#[test]
fn an_account_with_a_primary_cannot_make_this_computer_another() {
    let mut rt = state_runtime(
        State {
            fixture: true,
            onboarding: Onboarding {
                session: Some(1),
                account: Some("me".into()),
                phase: Phase::Servers,
                primary: Some("mac".into()),
                hosts: vec![json!({"id":"mac","name":"Genmubot","online":false})],
                error: Some("主服务器离线".into()),
                quiet: false,
                ..Onboarding::desktop()
            },
            ..State::default()
        },
        (1280.0, 860.0),
    );
    assert!(rt.find("onboarding-local").is_none());
    // The row names what it is, and says offline once: no error under it.
    assert!(shown(&rt, "主服务器") && !shown(&rt, "主服务器离线"));
    press(&mut rt, "onboarding-refresh");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 1,
            call: Call::Hosts
        })
    ));
    rt.update(|s, _| s.onboarding.busy = false);
    rt.frame(0.0);
    press(&mut rt, "onboarding-signout");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 1,
            call: Call::SignOut
        })
    ));
}

#[test]
fn an_offline_primary_is_asked_again_and_joined_when_back() {
    let mut rt = state_runtime(
        State {
            fixture: true,
            onboarding: Onboarding {
                session: Some(1),
                account: Some("me".into()),
                phase: Phase::Servers,
                primary: Some("mac".into()),
                host: Some("mac".into()),
                quiet: false,
                ..Onboarding::desktop()
            },
            ..State::default()
        },
        (1280.0, 860.0),
    );
    // It says what to do, and the page asks again.
    let offline =
        json!({"primary":{"id":"mac"},"hosts":[{"id":"mac","name":"家里 Mac","online":false}]});
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Ok(offline)));
    redraw(&mut rt);
    assert!(shown(
        &rt,
        "在「家里 Mac」上打开 Genmubot，连上后这里会自动进入。"
    ));
    assert!(rt.find("onboarding-local").is_none());
    rt.update(|s, _| s.onboarding.poll_at = Some(Instant::now()));
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 1,
            call: Call::Hosts
        })
    ));
    // A failed lookup keeps asking.
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Err("offline".into())));
    assert!(rt.state.onboarding.poll_at.is_some());
    // Its own asking neither dims the page nor swallows what the owner presses meanwhile.
    rt.update(|s, _| s.onboarding.poll_at = Some(Instant::now()));
    assert!(rt.state.onboarding.take_request().is_some());
    press(&mut rt, "onboarding-signout");
    assert!(rt.state.onboarding.take_request().is_none());
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Ok(json!({}))));
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 1,
            call: Call::SignOut
        })
    ));
    rt.update(|s, _| s.onboarding.busy = false);

    // It answers again: the page joins it on its own.
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::Hosts,
            Ok(json!({"primary":{"id":"mac"},"hosts":[{"id":"mac","online":true}]})),
        )
    });
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call { session: 1, call: Call::Select(Some(id)) }) if id == "mac"
    ));
}

#[test]
fn login_keeps_the_existing_account_switch_action() {
    let mut rt = state_runtime(
        State {
            fixture: true,
            accounts: Some(vec![(2, "second@example.com".into(), None)]),
            onboarding: Onboarding::fixture("login"),
            ..State::default()
        },
        (1280.0, 860.0),
    );
    press(&mut rt, "onboarding-account-2");
    assert_eq!(
        rt.state.account_request.take(),
        Some(crate::model::AccountRequest::Switch(2))
    );
}

#[test]
fn login_offers_recovery_and_a_separate_new_account() {
    for size in [(1280.0, 860.0), (380.0, 760.0)] {
        let mut rt = state_runtime(
            State {
                fixture: true,
                accounts: Some(vec![(2, "b@example.test".into(), None)]),
                signed_out_accounts: vec![(1, "a@example.test".into())],
                onboarding: Onboarding::fixture("login"),
                ..State::default()
            },
            size,
        );
        let (x, y) = rt.find("onboarding-relogin-1").unwrap();
        assert!(x > 0.0 && x < size.0 && y > 0.0 && y < size.1);
        press(&mut rt, "onboarding-relogin-1");
        assert_eq!(
            rt.state.account_request.take(),
            Some(crate::model::AccountRequest::Relogin(1))
        );
        rt.update(|s, _| {
            s.signed_out_accounts.clear();
            s.recovering_account = true;
        });
        redraw(&mut rt);
        press(&mut rt, "onboarding-add-account");
        assert_eq!(
            rt.state.account_request.take(),
            Some(crate::model::AccountRequest::Add)
        );
    }
}

#[test]
fn recovering_a_saved_account_requests_its_code_and_can_retry_a_failed_send() {
    let email = "owner@example.test";
    let mut rt = team_runtime(Onboarding::relogin(Some(email.into())));
    let signed_out = json!({"configured": true, "account": null});
    rt.update(|s, _| {
        s.onboarding.reopen();
        s.onboarding
            .session(None, Err("Backend unavailable".into()), true);
    });
    assert!(rt.state.onboarding.take_request().is_none());
    rt.update(|s, _| s.onboarding.session(Some(3), Ok(signed_out), true));
    assert!(
        matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Call { session: 3, call: Call::Start { email: to, .. } }) if to == email
        ),
        "recovering the selected account should request its email code"
    );
    redraw(&mut rt);
    assert!(rt.find("onboarding-code").is_some());
    assert!(rt.find("onboarding-email").is_none());
    press(&mut rt, "onboarding-resend");
    assert!(rt.state.onboarding.take_request().is_none());
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::Start {
                email: email.into(),
            },
            Err("Delivery unavailable".into()),
        )
    });
    redraw(&mut rt);
    assert_eq!(rt.state.onboarding.email.text, email);
    assert_eq!(
        rt.state.onboarding.error.as_deref(),
        Some("Delivery unavailable")
    );
    rt.update(|s, _| s.onboarding.terms = true);
    press(&mut rt, "onboarding-auth");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call { session: 3, call: Call::Start { email: to, .. } }) if to == email
    ));
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::Start {
                email: email.into(),
            },
            Ok(json!({})),
        )
    });
    redraw(&mut rt);
    assert!(rt.find("onboarding-code").is_some());
    assert!(rt.find("onboarding-email").is_none());
}

#[test]
fn login_without_a_recoverable_email_waits_for_manual_input() {
    let signed_out = json!({"configured": true, "account": null});
    for onboarding in [
        Onboarding::desktop(),
        Onboarding::relogin(None),
        Onboarding::relogin(Some("member@example.test · Company".into())),
    ] {
        let mut rt = team_runtime(onboarding);
        rt.update(|s, _| s.onboarding.session(Some(3), Ok(signed_out.clone()), true));
        rt.frame(0.0);
        assert!(rt.state.onboarding.take_request().is_none());
        assert!(rt.state.onboarding.email.text.is_empty());
        assert!(rt.find("onboarding-email").is_some());
    }
}

#[test]
fn bot_save_locks_form() {
    let mut o = Onboarding::fixture("bot");
    o.session = Some(7);
    o.requires_full = true;
    let name = o.bot_name.text.clone();
    let mut rt = team_runtime(o);
    press(&mut rt, "onboarding-full");
    press(&mut rt, "onboarding-open");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call { call: Call::SaveBot { fields, .. }, .. })
            if fields["name"] == name && fields["confirm_full"] == true
    ));
    press(&mut rt, "onboarding-full");
    press(&mut rt, "onboarding-bot-name");
    rt.paste("x");
    redraw(&mut rt);
    assert!(rt.state.onboarding.allow_full);
    assert_eq!(rt.state.onboarding.bot_name.text, name);

    rt.update(|s, _| s.onboarding.reply(Kind::SaveBot, Err("offline".into())));
    redraw(&mut rt);
    press(&mut rt, "onboarding-full");
    press(&mut rt, "onboarding-bot-name");
    rt.paste("x");
    redraw(&mut rt);
    assert!(!rt.state.onboarding.allow_full);
    assert_ne!(rt.state.onboarding.bot_name.text, name);
}

#[test]
fn main_bot_step_saves_name_and_role_and_grants_full_access_only_when_checked() {
    use rune::{Env, Runtime};
    let state = State {
        fixture: true,
        onboarding: Onboarding {
            session: Some(7),
            phase: Phase::Models,
            account: Some("owner".into()),
            primary: Some("primary-host".into()),
            host: Some("primary-host".into()),
            main: json!({"id":"primary-bot","name":"Genmubot","access":"workspace"}),
            requires_full: true,
            ..Onboarding::default()
        },
        ..State::default()
    };
    let mut runtime = Runtime::new(
        state,
        |s, cx| view(s, &crate::theme::kit(false), true, cx.window_size()).unwrap(),
        (1180.0, 860.0),
        Env::new(false, 1.0),
    );
    runtime.state.onboarding.prepare_bot();
    runtime.state.onboarding.models_done();
    assert!(runtime.state.onboarding.phase == Phase::Bot);
    redraw(&mut runtime);
    assert!(runtime.find("onboarding-bot-name").is_some());
    assert!(runtime.find("bot-avatar-dialog").is_none());
    press(&mut runtime, "onboarding-avatar");
    assert!(runtime.find("bot-avatar-dialog").is_some());
    assert!(runtime.find("bot-avatar-angle").is_none());
    // Setup picks an avatar rather than changing one.
    assert!(shown(&runtime, "选择 Bot 头像") && !shown(&runtime, "更改 Bot 头像"));
    press(&mut runtime, "bot-avatar-shape_09");
    press(&mut runtime, "onboarding-look-done");
    assert!(runtime.find("bot-avatar-dialog").is_none());
    assert!(runtime.find("onboarding-skip").is_none());
    assert!(runtime.state.onboarding.take_request().is_none());

    // Main Bot onboarding asks only for avatar, name and Developer Mode — no purpose presets.
    assert!(runtime.find("onboarding-role-0").is_none());
    assert!(runtime.find("onboarding-bot-persona").is_none());
    assert!(runtime.find("onboarding-developer").is_some());
    press(&mut runtime, "onboarding-developer");
    assert!(runtime.state.developer);

    // Blank name keeps Done disabled.
    runtime.state.onboarding.bot_name = TextEdit::new("   ");
    runtime.state.onboarding.save_bot();
    assert!(runtime.state.onboarding.take_request().is_none());

    runtime.state.onboarding.bot_name = TextEdit::new("Mochi");
    press(&mut runtime, "onboarding-avatar");
    assert!(runtime.find("bot-avatar-dialog").is_some());
    press(&mut runtime, "bot-avatar-shape_08");
    runtime.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    runtime.frame(0.0);
    assert!(runtime.find("bot-avatar-dialog").is_none());
    // Back there leads to the form too, with everything in it as it was.
    press(&mut runtime, "onboarding-avatar");
    press(&mut runtime, "bot-avatar-shape_08");
    press(&mut runtime, "onboarding-back-look");
    assert!(runtime.find("bot-avatar-dialog").is_none());
    assert!(runtime.state.onboarding.phase == Phase::Bot);
    assert!(!runtime.state.onboarding.look.editing());
    runtime.state.onboarding.save_bot();
    // Windows (requires_full) cannot finish without the Full access box.
    assert!(!runtime.state.onboarding.bot_ready());
    assert!(runtime.state.onboarding.take_request().is_none());
    runtime.frame(0.0);
    // Before submit, the form stays free of helper text; pressing Done unchecked surfaces the error.
    assert!(runtime.find("onboarding-full-error").is_none());
    press(&mut runtime, "onboarding-open");
    runtime.frame(0.0);
    assert!(runtime.state.onboarding.take_request().is_none());
    assert!(runtime.find("onboarding-full-error").is_some());
    let [_, y, _, height] = runtime.presented("onboarding-bot-form").unwrap().0;
    for key in ["onboarding-full", "onboarding-full-error"] {
        let [_, top, _, h] = runtime.presented(key).unwrap().0;
        assert!(top >= y && top + h <= y + height, "{key} outside the form");
    }
    press(&mut runtime, "onboarding-full");
    runtime.frame(0.0);
    assert!(runtime.find("onboarding-full-error").is_none());
    runtime.state.onboarding.save_bot();
    let Some(Request::Call {
        session: 7,
        call: Call::SaveBot { bot, fields },
    }) = runtime.state.onboarding.take_request()
    else {
        panic!("Done must save the main Bot");
    };
    assert_eq!(bot, "primary-bot");
    assert_eq!(fields["name"], "Mochi");
    assert_eq!(fields["avatar_shape"], "shape_09");
    assert!(fields["access"] == "full" && fields["confirm_full"] == true);

    // The first save failed; the step is usable again.
    runtime
        .state
        .onboarding
        .reply(Kind::SaveBot, Err("offline".into()));
    assert!(runtime.state.onboarding.phase == Phase::Bot);

    // Elsewhere Full access stays opt-in.
    runtime.state.onboarding.requires_full = false;
    runtime.state.onboarding.allow_full = false;
    runtime.state.onboarding.save_bot();
    assert!(matches!(
        runtime.state.onboarding.take_request(),
        Some(Request::Call { call: Call::SaveBot { fields, .. }, .. })
            if fields["access"].is_null()
    ));
}

#[test]
fn subscription_marks_match_the_choices_and_keep_one_button() {
    for width in [320.0, 920.0] {
        let mut onboarding = Onboarding::fixture("models-choice");
        if width == 320.0 {
            onboarding.providers.retain(|item| item["id"] != "cursor");
        }
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding,
                ..State::default()
            },
            (width, 740.0),
        );
        let elements = rt.elements();
        let button = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("onboarding-models-own"))
            .unwrap();
        let label = button.label.as_deref().unwrap();
        let mut right = button.rect[0];
        for (id, name) in [
            ("codex", "Codex"),
            ("claude", "Claude Code"),
            ("cursor", "Grok Build"),
            ("antigravity", "Antigravity"),
            ("opencode", "OpenCode"),
        ] {
            let expected = id != "opencode" && (id != "cursor" || width != 320.0);
            let key = format!("onboarding-mark-{id}");
            let mark = elements.iter().find(|e| e.key.as_deref() == Some(&key));
            assert_eq!(mark.is_some(), expected, "{id} at {width}");
            assert_eq!(label.contains(name), expected, "{label}");
            if let Some(mark) = mark {
                let [x, y, w, h] = mark.rect;
                assert!(
                    w > 0.0 && h > 0.0 && x >= right && x + w <= button.rect[0] + button.rect[2]
                );
                assert!(y >= button.rect[1] && y + h <= button.rect[1] + button.rect[3]);
                right = x + w;
            }
        }
        assert!(
            !elements
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|s| s.contains("Claude Code")))
        );
        press(&mut rt, "onboarding-mark-claude");
        assert!(rt.find("onboarding-provider-claude").is_some());
        assert!(rt.find("onboarding-provider-opencode").is_none());
        assert!(rt.state.onboarding.take_request().is_none());
    }
}

#[test]
fn free_or_own_is_asked_first_and_only_free_installs_opencode() {
    let mut o = Onboarding::fixture("models-choice");
    o.session = Some(7);
    o.open_model_page(ModelPage::Subscription);
    assert_eq!(o.model_page, ModelPage::Subscription);
    assert_eq!(o.picked.as_deref(), Some("codex"));
    assert!(
        o.take_request().is_none(),
        "nothing installs until a model is chosen"
    );

    let mut o = Onboarding::fixture("models-choice");
    o.session = Some(7);
    o.open_model_page(ModelPage::Free);
    assert_eq!(o.picked.as_deref(), Some("opencode"));
    assert!(o.take_request().is_none());
    o.model_action();
    assert!(matches!(
        o.take_request(),
        Some(Request::Call { call: Call::Setup { provider, install: true }, .. })
            if provider == "opencode"
    ));
}

#[test]
fn setup_progress_keeps_model_and_bot_through_back_and_retry() {
    use Phase::*;
    let mut o = Onboarding::fixture("models");
    o.session = Some(7);
    let steps = [Login, Servers, Models, Bot];
    assert!(o.setup_steps() == steps);
    o.model_action();
    assert!(o.phase == Bot && o.setup_steps() == steps);
    let mut state = State {
        onboarding: o,
        ..Default::default()
    };
    back_to_models(&mut state);
    let o = &mut state.onboarding;
    assert!(o.phase == Models && o.setup_steps() == steps);
    assert_eq!(o.model_page, ModelPage::Choices);
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            call: Call::Providers,
            ..
        })
    ));
    o.reply(Kind::Providers, Ok(json!({"providers":o.providers})));
    assert!(o.phase == Models && o.take_request().is_none());
    o.open_model_page(ModelPage::Subscription);
    o.model_action();
    assert!(o.phase == Bot && o.take_request().is_none());
    let mut tx = rune::Tx::default();
    for attempt in 0..2 {
        o.save_bot();
        assert!(matches!(
            o.take_request(),
            Some(Request::Call {
                call: Call::SaveBot { .. },
                ..
            })
        ));
        o.reply(Kind::SaveBot, Ok(json!({})));
        assert!(matches!(
            o.take_request(),
            Some(Request::Complete { session: 7, bot, preserve_navigation: false }) if bot == "fixture-main"
        ));
        if attempt == 0 {
            o.finished(Err("retry".into()), &mut tx);
            assert!(o.completed.is_none() && o.phase == Bot && o.setup_steps() == steps);
        }
    }
    o.finished(Ok(()), &mut tx);
    assert!(!o.active() && o.account.is_none() && o.main.is_null());
    let result = o.completed.as_ref().unwrap();
    assert!(result.progress == steps);
    let end = result.until;
    assert!(!o.tick(end - 0.1, &mut tx));
    assert!(o.tick(end, &mut tx) && o.completed.is_none());
}

#[test]
fn setup_titles_share_their_row_with_the_avatar_and_form_progress() {
    for (w, font_size) in [(320.0, 14.0), (320.0, 18.0), (390.0, 14.0), (1180.0, 14.0)] {
        for (step, caption) in [
            ("servers", "选择服务器"),
            ("servers-offline", "选择服务器"),
            ("look", "外观"),
            ("bot", "主 Bot"),
        ] {
            let mut rt = rune::Runtime::new(
                State {
                    onboarding: Onboarding::fixture(step),
                    font_size,
                    ..Default::default()
                },
                |s, cx| view(s, &crate::theme::for_state(s), true, cx.window_size()).unwrap(),
                (w, 844.0),
                rune::Env::new(false, 1.0),
            );
            redraw(&mut rt);
            let [x, y, tw, th] = rt.presented("setup-form-title").unwrap().0;
            let title = rt.element_details("setup-form-title").unwrap();
            let short = match step {
                "servers" | "servers-offline" => "服务器",
                _ => caption,
            };
            assert!(
                [tr(caption), tr(short)]
                    .iter()
                    .any(|c| title.displayed_text() == Some(c.as_str())),
                "{step}: {w}"
            );
            let [px, py, pw, ph] = rt.presented("setup-progress").unwrap().0;
            assert!(
                x + tw <= px + 0.5 && (y + th * 0.5 - py - ph * 0.5).abs() <= 1.0,
                "{step}: {w}"
            );
            let [ax, ay, aw, ah] = rt.presented("setup-avatar").unwrap().0;
            assert!(ax >= 0.0 && x >= ax + aw && y < ay + ah && y + th > ay);
            let [hx, _, hw, _] = rt.presented("setup-header").unwrap().0;
            assert!(px + pw <= hx + hw + 0.5 && hx + hw <= w + 0.5);
            if step == "bot" {
                assert!(
                    rt.elements()
                        .iter()
                        .any(|e| e.text.as_deref() == Some("4/4"))
                );
            }
            if step.starts_with("servers") {
                let [rx, _, rw, _] = rt.presented("onboarding-refresh").unwrap().0;
                assert!(rx >= px + pw && rx + rw <= w);
            }
        }
    }
}

#[test]
fn model_progress_shares_one_line_with_the_title_on_every_page() {
    for (width, font_size) in [(320.0, 14.0), (320.0, 18.0), (390.0, 14.0), (1180.0, 14.0)] {
        for local_only in [false, true] {
            for (page, full, short) in [
                (ModelPage::Choices, "连接模型", "模型"),
                (ModelPage::Free, "使用免费模型", "免费"),
                (ModelPage::Subscription, "使用我的 AI 订阅", "订阅"),
                (ModelPage::Api, "使用 API Key", "API Key"),
            ] {
                let mut onboarding = Onboarding::fixture("models-choice");
                onboarding.local_only = local_only;
                onboarding.open_model_page(page);
                let mut rt = state_runtime(
                    State {
                        onboarding,
                        font_size,
                        ..State::default()
                    },
                    (width, 844.0),
                );
                redraw(&mut rt);
                let elems = rt.elements();
                let title = elems.iter().find(|e| e.role == "heading").unwrap();
                let caption = title.text.as_deref().unwrap();
                assert!(caption == tr(full) || (width < 400.0 && caption == tr(short)));
                let [x, y, w, h] = title.rect;
                let [px, py, pw, ph] = rt.presented("setup-progress").unwrap().0;
                let [hx, _, hw, _] = rt.presented("setup-header").unwrap().0;
                let [ax, _, aw, _] = rt.presented("setup-avatar").unwrap().0;
                assert!(
                    x >= ax + aw && x + w <= px + 0.5 && px + pw <= hx + hw + 0.5,
                    "{page:?} at {width}: {:?} vs {px} {pw}",
                    title.rect
                );
                assert!(
                    (y + h * 0.5 - py - ph * 0.5).abs() <= 1.0,
                    "{page:?} at {width}"
                );
                let count = if local_only { "1/2" } else { "3/4" };
                assert!(elems.iter().any(|e| e.text.as_deref() == Some(count)));
                assert!(rt.presented("setup-models-active").is_some());
            }
        }
    }
}

#[test]
fn setup_docks_the_selected_model_on_the_way_to_the_bot() {
    for (w, reduced) in [(390.0, false), (1180.0, false), (320.0, true)] {
        let mut onboarding = Onboarding::fixture("models");
        onboarding.session = Some(7);
        let mut rt = state_runtime(
            State {
                onboarding,
                ..Default::default()
            },
            (w, 880.0),
        );
        rt.set_system_reduced_motion(reduced);
        redraw(&mut rt);
        let from = rt.presented("setup-models-active").unwrap().0;
        let (x, y) = rt.find("onboarding-model-action").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.frame(0.12);
        assert!(rt.state.onboarding.phase == Phase::Bot);
        let moving = rt.presented("setup-models-slot").unwrap().0;
        redraw(&mut rt);
        let to = rt.presented("setup-models-slot").unwrap().0;
        if reduced {
            assert_eq!(moving, to);
        } else {
            assert!(
                from[2] < moving[2] && moving[2] < to[2],
                "{from:?} {moving:?} {to:?}"
            );
        }
        assert!(rt.find("setup-bot-active").is_some());
    }
}

#[test]
fn connecting_a_model_opens_the_main_bot_form_without_a_picker_or_a_timer() {
    for width in [320.0, 480.0, 1180.0] {
        let mut rt = state_runtime(
            State {
                onboarding: Onboarding::fixture("models"),
                ..Default::default()
            },
            (width, 800.0),
        );
        press(&mut rt, "onboarding-model-action");
        assert!(rt.find("onboarding-bot-name").is_some());
        assert!(rt.find("onboarding-open").is_some());
        assert!(rt.find("bot-avatar-dialog").is_none());
        assert!(rt.state.onboarding.take_request().is_none());
        rt.state.onboarding.bot_name = TextEdit::new("Mochi");
        press(&mut rt, "onboarding-developer");
        press(&mut rt, "onboarding-appearance");
        press(&mut rt, "glass-mode-solid");
        assert_eq!(rt.state.glass_mode, "solid");
        let action = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("onboarding-appearance-next"))
            .unwrap();
        assert_eq!(action.radius, crate::theme::radius::MD);
        press(&mut rt, "onboarding-appearance-next");
        assert_eq!(rt.state.onboarding.bot_name.text, "Mochi");
        assert!(rt.state.developer);
        assert!(rt.find("bot-avatar-dialog").is_none());
        press(&mut rt, "onboarding-appearance-back");
        assert!(rt.state.onboarding.phase == Phase::Models);
    }
}

#[test]
fn ready_models_require_bot_setup_and_explicit_file_consent_before_completion() {
    for (requires_full, granted) in [(false, false), (true, true), (true, false)] {
        let mut onboarding = Onboarding::fixture("models");
        onboarding.session = Some(7);
        onboarding.requires_full = requires_full;
        onboarding.main["access"] = json!(if granted { "full" } else { "workspace" });
        let mut rt = state_runtime(
            State {
                onboarding,
                ..Default::default()
            },
            (1180.0, 880.0),
        );
        press(&mut rt, "onboarding-model-action");
        assert!(rt.find("onboarding-open").is_some());
        let flow = &mut rt.state.onboarding;
        assert!(flow.phase == Phase::Bot);
        assert!(flow.take_request().is_none());
        assert!(!flow.allow_full);
        assert_eq!(flow.needs_file_consent(), requires_full && !granted);
        if flow.needs_file_consent() {
            assert!(!flow.bot_ready());
            flow.save_bot();
            assert!(flow.take_request().is_none());
        }
    }
}

#[test]
fn signed_in_member_keeps_configured_team_workbench() {
    let mut flow = Onboarding {
        phase: Phase::Team,
        session: Some(7),
        account: Some("member".into()),
        ..Default::default()
    };
    flow.reply(
        Kind::TeamResume,
        Ok(json!({"bots":[{"id":"work","main":true}]})),
    );
    assert!(matches!(
        flow.take_request(),
        Some(Request::Complete { session: 7, bot, preserve_navigation: true }) if bot == "work"
    ));
}

#[test]
fn successful_setup_requires_only_the_selected_cli_to_be_ready() {
    for (present, signed_in) in [(true, true), (true, false), (false, false)] {
        let mut flow = Onboarding::fixture("models");
        flow.session = Some(7);
        flow.picked = Some("claude".into());
        flow.job = Some("job-a".into());
        flow.reply(
            Kind::Job {
                job: "job-a".into(),
                session: Some(7),
            },
            Ok(json!({"id":"job-a","stage":"done"})),
        );
        assert!(matches!(
            flow.take_request(),
            Some(Request::Call {
                call: Call::Providers,
                ..
            })
        ));
        // A different ready CLI cannot complete this sign-in. An unavailable
        // third CLI must not block the selected one.
        let mut providers = vec![flow.providers[0].clone(), flow.providers[2].clone()];
        if present {
            providers.push(
                json!({"id":"claude", "enabled":true, "installed":true, "signed_in":signed_in}),
            );
        }
        flow.reply(Kind::Providers, Ok(json!({"providers":providers})));
        if signed_in {
            assert!(matches!(
                flow.take_request(),
                Some(Request::Call {
                    call: Call::SetProvider { provider, vendor: None, .. }, ..
                }) if provider == "claude"
            ));
            flow.reply(Kind::SetProvider, Ok(json!({})));
            assert!(flow.phase == Phase::Bot && flow.take_request().is_none());
        } else {
            assert!(flow.phase == Phase::Models);
            assert!(flow.take_request().is_none());
        }
    }
}

#[test]
fn the_free_model_goes_on_by_itself_once_it_is_installed() {
    let mut o = Onboarding::fixture("models-choice");
    o.session = Some(7);
    o.open_model_page(ModelPage::Free);
    o.model_action();
    o.take_request();
    o.job = Some("job-a".into());
    o.reply(
        Kind::Job {
            job: "job-a".into(),
            session: Some(7),
        },
        Ok(json!({"id":"job-a","stage":"done"})),
    );
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            call: Call::Providers,
            ..
        })
    ));
    o.reply(
        Kind::Providers,
        Ok(json!({"providers":[{"id":"opencode","enabled":true,"installed":true,"signed_in":true}]})),
    );
    assert!(matches!(
        o.take_request(),
        Some(Request::Call { call: Call::SetProvider { provider, .. }, .. }) if provider == "opencode"
    ));
    o.reply(Kind::SetProvider, Ok(json!({})));
    assert!(o.phase == Phase::Bot && o.take_request().is_none());

    // A failed install, or one still not connected, waits for the owner.
    let mut o = Onboarding::fixture("models-choice");
    o.session = Some(7);
    o.open_model_page(ModelPage::Free);
    o.model_action();
    o.take_request();
    o.job = Some("job-b".into());
    o.reply(
        Kind::Job {
            job: "job-b".into(),
            session: Some(7),
        },
        Ok(json!({"id":"job-b","stage":"failed","error":"offline"})),
    );
    o.take_request();
    o.reply(
        Kind::Providers,
        Ok(json!({"providers":[{"id":"opencode","enabled":true,"installed":true,"signed_in":true}]})),
    );
    assert!(o.phase == Phase::Models && o.take_request().is_none());
}

#[test]
fn a_new_account_with_no_servers_skips_choosing_one() {
    let account = json!({"account":{"genmu_id":"g1"},"configured":true});
    let mut o = Onboarding::desktop();
    o.session_with(Some(7), Ok(account.clone()), false, false);
    assert!(o.phase == Phase::Starting);
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            call: Call::Hosts,
            ..
        })
    ));
    o.reply(Kind::Hosts, Ok(json!({"hosts":[],"primary":null})));
    assert!(!o.showed_servers);
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            call: Call::Select(None),
            ..
        })
    ));

    // Another computer already listed, or no answer: the owner chooses.
    let mut o = Onboarding::desktop();
    o.session_with(Some(7), Ok(account.clone()), false, false);
    o.take_request();
    o.reply(
        Kind::Hosts,
        Ok(json!({"hosts":[{"id":"h1","name":"Mac mini","online":true}],"primary":null})),
    );
    assert!(o.phase == Phase::Servers && o.take_request().is_none());
    let mut o = Onboarding::desktop();
    o.session_with(Some(7), Ok(account), false, false);
    o.take_request();
    o.reply(Kind::Hosts, Err("offline".into()));
    assert!(o.phase == Phase::Servers);
}

#[test]
fn model_setup_does_not_offer_the_obsolete_optional_share_flow() {
    let state = State {
        fixture: true,
        onboarding: Onboarding {
            phase: Phase::Models,
            session: Some(7),
            providers: vec![json!({"id":"claude","enabled":true,"installed":false})],
            picked: Some("claude".into()),
            ..Onboarding::default()
        },
        ..State::default()
    };
    let mut runtime = state_runtime(state, (1180.0, 860.0));
    assert!(runtime.find("onboarding-models-free").is_none());
    assert!(runtime.find("onboarding-models-api").is_none());
    press(&mut runtime, "onboarding-models-own");
    assert!(runtime.find("onboarding-model-action").is_some());
    assert!(runtime.find("onboarding-share").is_none());
    assert!(runtime.find("onboarding-share-start").is_none());
    assert!(runtime.state.onboarding.take_request().is_none());
}

#[test]
fn tutorial_uses_enabled_server_catalog_and_can_install_claude() {
    let mut flow = Onboarding {
        session: Some(7),
        phase: Phase::Models,
        ..Default::default()
    };
    flow.reply(
        Kind::Providers,
        Ok(json!({"providers":[
            {"id":"claude","enabled":true,"installed":false},
            {"id":"codex","enabled":true},
            {"id":"opencode","enabled":true},
            {"id":"cursor","enabled":false}
        ]})),
    );
    assert_eq!(flow.providers.len(), 3);
    flow.picked = Some("claude".into());
    flow.model_action();
    assert!(
        matches!(flow.take_request(), Some(Request::Call { session: 7, call: Call::Setup { provider, install: true } }) if provider == "claude")
    );
    assert!(
        flow.main["access"].is_null(),
        "provider selection does not grant Full access"
    );
}

#[test]
fn first_login_reuses_a_verified_cli_and_never_queues_install_or_login() {
    let setup = |provider: &str, windows: bool| Onboarding {
        session: Some(7),
        account: Some("owner".into()),
        main: json!({"id":"main","provider":provider,"vendor":null}),
        phase: Phase::Models,
        requires_full: windows,
        ..Default::default()
    };
    let ready = json!({"providers":[
        {"id":"opencode","enabled":true,"installed":true,"signed_in":true,"free":true},
        {"id":"codex","enabled":true,"installed":true,"signed_in":true},
        {"id":"claude","enabled":true,"installed":true,"signed_in":true}
    ]});
    let mut flow = setup("claude", false);
    flow.reply(Kind::Providers, Ok(ready.clone()));
    assert_eq!(flow.picked.as_deref(), Some("claude"));
    assert!(flow.phase == Phase::Bot && flow.take_request().is_none());

    let mut flow = setup("cursor", true);
    flow.reply(Kind::Providers, Ok(ready.clone()));
    assert!(matches!(flow.take_request(), Some(Request::Call {
        call: Call::SetProvider { provider, vendor: None, .. }, ..
    }) if provider == "codex"));
    flow.reply(Kind::SetProvider, Ok(json!({})));
    assert!(flow.phase == Phase::Bot && flow.needs_file_consent() && !flow.allow_full);
    assert!(flow.take_request().is_none());

    let mut flow = setup("codex", false);
    let mut one = ready.clone();
    one["providers"][1]["signed_in"] = Value::Null;
    flow.reply(Kind::Providers, Ok(one));
    assert_eq!(flow.picked.as_deref(), Some("claude"));
    assert!(matches!(flow.take_request(), Some(Request::Call {
        call: Call::SetProvider { provider, .. }, ..
    }) if provider == "claude"));

    let mut flow = setup("codex", false);
    flow.reply(
        Kind::Providers,
        Ok(json!({"providers":[ready["providers"][0]]})),
    );
    assert!(flow.take_request().is_none());
    flow.reply(Kind::Providers, Ok(ready.clone()));
    assert!(
        flow.take_request().is_none(),
        "refresh respects an open setup screen"
    );
    let mut flow = setup("claude", false);
    flow.main["vendor"] = json!("configured-api");
    flow.reply(Kind::Providers, Ok(ready));
    assert!(flow.take_request().is_none());
}

#[test]
fn subscription_status_and_account() {
    let account = "long-account-for-setup@example.test";
    for width in [320.0, 480.0, 1180.0] {
        let mut onboarding = Onboarding::fixture("models");
        onboarding.providers = vec![
            json!({"id":"one","name":"First","installed":true,"signed_in":true,"account":account}),
            json!({"id":"two","name":"Next","installed":true,"signed_in":false,"account":"old"}),
        ];
        onboarding.picked = Some("one".into());
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding,
                ..State::default()
            },
            (width, 800.0),
        );
        let status_x = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .find(|e| e.text.as_deref() == Some(&tr("需要登录")))
                .unwrap()
                .rect[0]
        };
        let before = status_x(&rt);
        press(&mut rt, "onboarding-provider-two");
        assert_eq!(rt.state.onboarding.picked.as_deref(), Some("two"));
        assert!((status_x(&rt) - before).abs() < 0.5);
        assert!(shown(&rt, account));
        assert!(!shown(&rt, "old"));
        let elements = rt.elements();
        let row = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("onboarding-provider-one"))
            .unwrap();
        let label = row.label.as_deref().unwrap();
        assert!(
            label.contains("First") && label.contains(account) && label.contains(&tr("已连接"))
        );
        let [x, y, w, h] = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(account))
            .unwrap()
            .rect;
        let [left, top, width, height] = row.rect;
        assert!(x >= left && x + w <= left + width && y >= top && y + h <= top + height);
    }
}

#[test]
fn selecting_a_cli_replaces_the_previous_choice_and_runs_only_that_cli() {
    for size in [(390., 844.), (1180., 860.)] {
        let mut onboarding = Onboarding::fixture("models");
        onboarding.session = Some(7);
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding,
                ..State::default()
            },
            size,
        );
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.role == "radiogroup"));
        assert_eq!(
            elements
                .iter()
                .filter(|e| e.role == "radio"
                    && e.key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("onboarding-provider-")))
                .count(),
            4
        );
        assert!(rt.find("onboarding-provider-opencode").is_none());
        assert_eq!(rt.state.onboarding.picked.as_deref(), Some("codex"));
        for id in ["antigravity", "cursor", "cursor"] {
            press(&mut rt, &format!("onboarding-provider-{id}"));
            assert_eq!(rt.state.onboarding.picked.as_deref(), Some(id));
            assert!(rt.state.onboarding.take_request().is_none());
        }
        press(&mut rt, "onboarding-model-action");
        assert!(matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Call {
                call: Call::Setup { provider, install: false }, ..
            }) if provider == "cursor"
        ));
    }
}

#[test]
fn why_a_connection_failed_stays_while_the_page_asks_about_the_offline_computer() {
    let mut rt = state_runtime(
        State {
            fixture: true,
            onboarding: Onboarding {
                session: Some(4),
                account: Some("me".into()),
                phase: Phase::Servers,
                primary: Some("pc".into()),
                quiet: false,
                ..Onboarding::desktop()
            },
            ..State::default()
        },
        (1024.0, 800.0),
    );
    let list = json!({"primary":{"id":"pc"},"hosts":[
        {"id":"pc","name":"Studio","workbench":true,"online":false},
        {"id":"mac","name":"Laptop","workbench":true,"online":true,"local":true}]});
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Ok(list.clone())));
    redraw(&mut rt);
    let refused = |rt: &mut rune::Runtime<State>| {
        assert!(matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Call { call: Call::Select(Some(host)), .. }) if host == "mac"
        ));
        rt.update(|s, _| {
            s.onboarding
                .reply(Kind::Select, Err("version too old".into()))
        });
        redraw(rt);
        assert!(shown(rt, "version too old"));
    };
    press(&mut rt, "onboarding-host-mac");
    refused(&mut rt);
    let ask = |rt: &mut rune::Runtime<State>| {
        rt.update(|s, _| s.onboarding.poll_at = Some(Instant::now()));
        assert!(matches!(
            rt.state.onboarding.take_request(),
            Some(Request::Call {
                call: Call::Hosts,
                ..
            })
        ));
        redraw(rt);
    };
    for answer in [Ok(list.clone()), Err("no network".into())] {
        ask(&mut rt);
        assert!(shown(&rt, "version too old"));
        rt.update(|s, _| s.onboarding.reply(Kind::Hosts, answer));
        redraw(&mut rt);
        assert!(shown(&rt, "version too old") && !shown(&rt, "no network"));
    }
    // Trying again answers it, also when the page was asking just then.
    ask(&mut rt);
    press(&mut rt, "onboarding-host-mac");
    assert!(!shown(&rt, "version too old"));
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Ok(list.clone())));
    refused(&mut rt);

    // With nothing to keep, the page says why it cannot ask until it can again.
    press(&mut rt, "onboarding-refresh");
    assert!(rt.state.onboarding.take_request().is_some());
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Ok(list.clone())));
    ask(&mut rt);
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Err("no network".into())));
    redraw(&mut rt);
    assert!(shown(&rt, "no network"));
    ask(&mut rt);
    rt.update(|s, _| s.onboarding.reply(Kind::Hosts, Ok(list)));
    redraw(&mut rt);
    assert!(!shown(&rt, "no network"));
}

#[test]
fn a_refused_sign_in_code_stays_said_while_the_page_asks_how_the_sign_in_goes() {
    let job = || Kind::Job {
        job: "job-a".into(),
        session: Some(7),
    };
    let running = || Ok(json!({"id":"job-a","stage":"signing_in","takes_code":true}));
    let mut flow = Onboarding {
        session: Some(7),
        provider: Some("claude".into()),
        job: Some("job-a".into()),
        phase: Phase::Models,
        job_status: running().unwrap(),
        cli_code: TextEdit::new("synthetic-code").secure(),
        ..Default::default()
    };
    flow.submit_cli_code();
    assert!(flow.take_request().is_some());
    flow.reply(
        Kind::Code {
            job: "job-a".into(),
            session: Some(7),
        },
        Err("wrong code".into()),
    );
    for answer in [running(), Err("no answer".into())] {
        flow.poll_at = Some(Instant::now());
        assert!(matches!(
            flow.take_request(),
            Some(Request::Call {
                call: Call::Job(_),
                ..
            })
        ));
        flow.reply(job(), answer);
        assert_eq!(flow.error.as_deref(), Some("wrong code"));
    }
}

#[test]
fn tutorial_cli_code_keeps_job_contract_and_shows_later_rejection() {
    let mut flow = Onboarding {
        session: Some(7),
        provider: Some("claude".into()),
        job: Some("job-a".into()),
        phase: Phase::Models,
        job_status: json!({"id":"job-a","stage":"signing_in","takes_code":true,"output":"Before\n"}),
        cli_code: TextEdit::new("synthetic-code").secure(),
        ..Default::default()
    };
    flow.submit_cli_code();
    assert!(
        matches!(flow.take_request(), Some(Request::Call { session: 7, call: Call::Code { provider, job, code } }) if provider == "claude" && job == "job-a" && code == "synthetic-code")
    );
    assert!(flow.cli_feedback().is_none());
    flow.reply(
        Kind::Code {
            job: "job-a".into(),
            session: Some(7),
        },
        Ok(json!({"sent":true})),
    );
    assert!(flow.cli_code.text.is_empty());
    assert!(flow.cli_feedback().is_some());
    flow.reply(Kind::Job { job: "job-a".into(), session: Some(7) }, Ok(json!({"id":"job-a","stage":"signing_in","takes_code":true,"output":"Before\nCode rejected; try again"})));
    assert_eq!(
        flow.cli_feedback().as_deref(),
        Some("Code rejected; try again")
    );
}

#[test]
fn tutorial_ignores_old_job_and_session_replies_and_keeps_new_input() {
    let mut flow = Onboarding {
        session: Some(8),
        job: Some("job-b".into()),
        busy: true,
        cli_code: TextEdit::new("new-input").secure(),
        ..Default::default()
    };
    for kind in [
        Kind::Code {
            job: "job-a".into(),
            session: Some(8),
        },
        Kind::Code {
            job: "job-b".into(),
            session: Some(7),
        },
        Kind::Job {
            job: "job-a".into(),
            session: Some(8),
        },
    ] {
        flow.reply(kind, Ok(json!({"stage":"failed","error":"stale fixture"})));
        assert!(flow.busy);
        assert_eq!(flow.cli_code.text, "new-input");
        assert!(flow.error.is_none());
    }
}

#[test]
fn onboarding_centers_the_desktop_card_and_keeps_narrow_actions_scrollable() {
    fn render(onboarding: Onboarding, size: (f32, f32)) -> rune::Runtime<State> {
        state_runtime(
            State {
                onboarding,
                ..State::default()
            },
            size,
        )
    }

    let wide = render(
        Onboarding {
            phase: Phase::Login,
            ..Onboarding::default()
        },
        (1280.0, 860.0),
    );
    let [x, y, width, height] = wide.presented("onboarding-card").unwrap().0;
    assert!((x + width * 0.5 - 640.0).abs() < 1.0);
    assert!((y + height * 0.5 - 430.0).abs() < 2.0);

    let narrow = render(
        Onboarding {
            phase: Phase::Verify,
            ..Onboarding::default()
        },
        (380.0, 500.0),
    );
    let [left, _, width, _] = narrow.presented("onboarding-card").unwrap().0;
    assert!(left >= 16.0 && left + width <= 364.0);
    let (_, y) = narrow.find("onboarding-resend").unwrap();
    assert!(
        (0.0..500.0).contains(&y),
        "resend remained outside the viewport at {y}"
    );
    assert!(narrow.find("onboarding-terms").is_none());
    assert!(narrow.find("onboarding-skip").is_none());
}

#[test]
fn team_and_email_buttons_match_and_the_bot_settings_share_one_form() {
    for size in [(320.0, 480.0), (1280.0, 860.0)] {
        let screen = |step| {
            state_runtime(
                State {
                    onboarding: Onboarding::fixture(step),
                    ..State::default()
                },
                size,
            )
        };
        let login = screen("login");
        // The other ways in are one row of equal keys under the main one, as tall as it is.
        let [x, _, width, height] = login.presented("onboarding-auth").unwrap().0;
        let ways = ["google", "apple", "team"]
            .map(|way| login.presented(&format!("onboarding-{way}")).unwrap().0);
        for [_, y, w, h] in ways {
            assert!((w - (width - 16.0) / 3.0).abs() < 0.5, "{ways:?}");
            assert_eq!([y, h], [ways[0][1], height]);
        }
        assert!((ways[0][0] - x).abs() < 0.5);
        assert!((ways[2][0] + ways[2][2] - x - width).abs() < 0.5);

        let mut bot = screen("bot");
        let form = bot.presented("onboarding-bot-form").unwrap().0;
        let [x, y, w, h] = form;
        for key in [
            "onboarding-avatar",
            "onboarding-bot-name",
            "onboarding-random-name",
            "onboarding-developer",
        ] {
            let [left, top, width, height] = bot.presented(key).unwrap().0;
            assert!(
                left >= x && top >= y && left + width <= x + w && top + height <= y + h,
                "{key}"
            );
        }
        assert!(bot.presented("onboarding-open").unwrap().0[1] >= y + h);
        let before = bot.state.developer;
        press(&mut bot, "onboarding-developer");
        assert_ne!(bot.state.developer, before);
        assert_eq!(bot.presented("onboarding-bot-form").unwrap().0, form);
        bot.focus_by_role("button", &tr("换个头像"));
        bot.key(rune::KeyEvent::from(rune::Key::Enter));
        redraw(&mut bot);
        assert!(bot.find("bot-avatar-dialog").is_some());
    }
}

#[test]
fn verification_hint_fits_long_addresses_and_is_not_a_separate_note() {
    let k = crate::theme::kit(false);
    let style = crate::theme::font(&k, 13.0, 400.0);
    let recipient = "owner.with.a.long.name.for.verification@an.extremely.long.domain.test";
    let hint = code_hint(recipient, style, 204.0);
    assert!(hint.contains('…') && hint.contains(".test"), "{hint}");
    assert!(rune::text::measure(&hint, &[], style, None).0 <= 204.0);
    let mut rt = team_runtime(Onboarding::fixture("verify"));
    assert!(rt.find("onboarding-code").is_some());
    assert!(!shown(
        &rt,
        &genmubot_client_core::i18n::t("验证码已发送到 {0}", &["owner@example.test"])
    ));
    press(&mut rt, "onboarding-email-change");
    assert!(rt.state.onboarding.code_recipient.is_none());
}

#[test]
fn sign_in_asks_for_one_tick_and_keeps_the_saved_error_report_preference() {
    for enabled in [true, false] {
        for size in [(1280.0, 860.0), (380.0, 760.0)] {
            let home = tempfile::tempdir().unwrap();
            let dir = crate::crashes::dir(home.path());
            crate::crashes::set_enabled(&dir, enabled).unwrap();
            let mut rt = state_runtime(
                State {
                    onboarding: Onboarding {
                        phase: Phase::Login,
                        ..Onboarding::default()
                    },
                    crash_dir: Some(dir.clone()),
                    crash_reports: enabled,
                    ..State::default()
                },
                size,
            );
            let elements = rt.elements();
            assert_eq!(
                elements
                    .iter()
                    .filter(|element| element.role == "checkbox")
                    .count(),
                1
            );
            assert!(rt.find("onboarding-terms-link").is_some());
            let privacy = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("onboarding-privacy-link"))
                .unwrap();
            // The consent row ends the fresh sign-in form, even in languages with a trailing verb.
            let last_text = elements.iter().rfind(|e| e.text.is_some()).unwrap();
            assert_eq!(
                last_text.path.rsplit_once('/').unwrap().0,
                privacy.path.rsplit_once('/').unwrap().0
            );
            assert!(rt.find("onboarding-crash-reports").is_none());
            assert!(rt.find("onboarding-error-report-notice").is_none());
            assert!(!rt.state.onboarding.terms);
            press(&mut rt, "onboarding-terms");
            assert!(rt.state.onboarding.terms);
            assert_eq!(rt.state.crash_reports, enabled);
            assert_eq!(crate::crashes::enabled(&dir), enabled);
        }
    }
}

#[test]
fn a_signed_in_launch_reconnects_behind_hopping_bots_and_never_shows_sign_in() {
    use rune::{Env, Runtime};
    let mut rt = Runtime::new(
        State {
            onboarding: Onboarding::desktop(),
            ..State::default()
        },
        |s, cx| view(s, &crate::theme::kit(false), true, cx.window_size()).unwrap(),
        (1180.0, 860.0),
        Env::new(false, 1.0),
    );
    let quiet = |rt: &mut Runtime<State>| {
        rt.frame(0.0);
        rt.find("startup-bots").is_some() && rt.find("onboarding-card").is_none()
    };
    assert!(quiet(&mut rt));
    rt.update(|s, _| {
        s.onboarding.session(
            Some(1),
            Ok(json!({"configured":true,"account":{"genmu_id":"me"},"primary":{"id":"mac"}})),
            true,
        )
    });
    assert!(quiet(&mut rt), "restoring the primary stays quiet");
    rt.update(|s, _| {
        s.onboarding.take_request();
        s.onboarding
            .reply(Kind::Select, Ok(json!({"bots":[{"id":"bot","main":true}]})))
    });
    assert!(quiet(&mut rt), "completing the restore stays quiet");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Complete { .. })
    ));
    rt.update(|s, tx| s.onboarding.finished(Err("offline".into()), tx));
    assert!(!quiet(&mut rt), "a failure shows its card");
    rt.update(|s, _| {
        s.onboarding = Onboarding::desktop();
        s.onboarding
            .session(Some(2), Ok(json!({"configured":true})), true)
    });
    assert!(!quiet(&mut rt), "signed out goes straight to sign-in");
    assert!(rt.state.onboarding.phase == Phase::Login);
    rt.update(|s, _| {
        s.onboarding = Onboarding::desktop();
        s.onboarding
            .session(None, Err("Genmubot 后台未能启动。 /log".into()), true)
    });
    assert!(!quiet(&mut rt), "a backend that could not start says so");
    assert!(rt.elements().into_iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|words| words.contains("后台未能启动"))
    }));
}

#[test]
fn authoritative_primary_is_the_only_server_selection_source() {
    let mut state = Onboarding::desktop();
    state.session(
        Some(2),
        Ok(json!({"configured":true,"account":{"genmu_id":"me"},"primary":{"id":"mac"}})),
        true,
    );
    assert!(
        matches!(state.take_request(),Some(Request::Call {session:2,call:Call::Select(Some(id))}) if id=="mac")
    );
    state.session(
        Some(3),
        Ok(json!({"configured":true,"account":{"genmu_id":"me"},"primary":null})),
        true,
    );
    assert!(matches!(
        state.take_request(),
        Some(Request::Call {
            session: 3,
            call: Call::Hosts
        })
    ));
}

#[test]
fn saving_the_main_bot_completes_setup_without_granting_permissions() {
    let mut state = Onboarding {
        session: Some(1),
        account: Some("me".into()),
        main: json!({"id":"bot"}),
        phase: Phase::Bot,
        ..Onboarding::desktop()
    };
    state.reply(Kind::SaveBot, Ok(Value::Null));
    assert!(
        matches!(state.take_request(), Some(Request::Complete { session: 1, bot, .. }) if bot == "bot")
    );
    assert!(state.main["access"].is_null());
}

#[test]
fn a_second_device_joins_the_existing_primary_without_setting_it_up_again() {
    let mut state = Onboarding {
        session: Some(1),
        ..Onboarding::desktop()
    };
    state.signed_in(&json!({"account":{"genmu_id":"me"}}));
    state.take_request();
    state.reply(Kind::Session, Ok(json!({"account":{"genmu_id":"me"}})));
    assert!(matches!(
        state.take_request(),
        Some(Request::Call {
            call: Call::Hosts,
            ..
        })
    ));
    state.reply(
        Kind::Hosts,
        Ok(json!({"hosts":[{"id":"mac","online":true}],"primary":{"id":"mac"}})),
    );
    assert!(matches!(
        state.take_request(),
        Some(Request::Call { call: Call::Select(Some(host)), .. }) if host == "mac"
    ));
    state.reply(
        Kind::Select,
        Ok(json!({"bots":[{"id":"main-bot","main":true,"provider":"codex"}],"platform":"macos"})),
    );
    assert!(matches!(
        state.take_request(),
        Some(Request::Complete { bot, .. }) if bot == "main-bot"
    ));
}

#[test]
fn email_codes_do_not_open_or_require_agreement_before_verification() {
    let mut state = Onboarding {
        session: Some(1),
        email: TextEdit::new("owner@example.test"),
        ..Onboarding::desktop()
    };
    state.start("en".into());
    assert!(matches!(
        state.take_request(),
        Some(Request::Call {
            call: Call::Start { .. },
            ..
        })
    ));
    state.email = TextEdit::new("edited@example.test");
    state.reply(
        Kind::Start {
            email: "owner@example.test".into(),
        },
        Ok(json!({"policies":[{"title":"terms","body":"hidden"}]})),
    );
    assert!(state.phase == Phase::Verify && !state.terms);
    // The code card says where the code went, so a mistyped address shows.
    assert_eq!(state.code_recipient.as_deref(), Some("owner@example.test"));
    assert_eq!(state.email.text, "owner@example.test");
    state.reply(Kind::Resend, Ok(json!({})));
    assert_eq!(state.code_recipient.as_deref(), Some("owner@example.test"));
    state.code = TextEdit::new("123456");
    state.verify();
    assert!(matches!(
        state.take_request(),
        Some(Request::Call {
            call: Call::Verify {
                accepted: false,
                ..
            },
            ..
        })
    ));
    state.reply(
        Kind::Verify,
        Ok(json!({"consent_attempt":"verified-attempt"})),
    );
    assert!(state.phase == Phase::Consent);
    assert_eq!(state.consent_attempt.as_deref(), Some("verified-attempt"));
    state.reply(
        Kind::Consent { expired: true },
        Err("needs new code".into()),
    );
    assert!(state.phase == Phase::Verify);
    assert_eq!(state.email.text, "owner@example.test");
    assert!(state.consent_attempt.is_none());
    assert!(state.take_request().is_none());
    state.resend_code();
    assert!(matches!(
        state.take_request(),
        Some(Request::Call { call: Call::Start { email, .. }, .. }) if email == "owner@example.test"
    ));
}

#[test]
fn windows_browser_handoff_requires_the_exact_https_authority() {
    let codex = "https://auth.openai.com/codex/device";
    let claude = "https://claude.com/cai/oauth/authorize?code=true&state=synthetic";
    assert!(auth_url("codex", codex).is_some());
    assert!(auth_url("claude", claude).is_some());
    assert!(auth_url("codex", claude).is_none());
    assert!(auth_url("claude", codex).is_none());
    let oauth = "https://auth.openai.com/oauth/authorize?response_type=code&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback";
    assert!(auth_url("codex", oauth).is_some());
    assert!(auth_url("codex", &oauth.replace("localhost", "example.test")).is_none());
    assert!(auth_url("claude", oauth).is_none());
    assert!(
        auth_url(
            "codex",
            &format!("{oauth}&redirect_uri=https%3A%2F%2Fevil.test")
        )
        .is_none()
    );
    let cursor = "https://cursor.com/loginDeepControl?challenge=synthetic&uuid=fixture-id&mode=login&redirectTarget=cli";
    assert!(auth_url("cursor", cursor).is_some());
    assert!(auth_url("claude", cursor).is_none());
    assert!(auth_url("cursor", codex).is_none());
    for raw in [
        cursor.replace("cursor.com", "cursor.com.evil.test"),
        cursor.replace("cursor.com", "name@cursor.com"),
        cursor.replace("redirectTarget=cli", "redirectTarget=desktop"),
        cursor.replace("mode=login", "mode=register"),
        cursor.replace("/loginDeepControl", "/dashboard"),
        cursor.replace("challenge=synthetic", "challenge="),
        format!("{cursor}&redirectTarget=desktop"),
    ] {
        assert!(auth_url("cursor", &raw).is_none());
    }
    for raw in [
        "https://auth.openai.com.evil.test/codex/device",
        "https://name@auth.openai.com/codex/device",
        "http://auth.openai.com/codex/device",
        "https://auth.openai.com:444/codex/device",
        "javascript:alert(1)",
        "https://auth.openai.com/help",
        "https://claude.com.evil.test/cai/oauth/authorize",
        "https://claude.com/cai/oauth/authorize\n",
    ] {
        assert!(auth_url("codex", raw).is_none());
        assert!(auth_url("claude", raw).is_none());
    }
    let google = "https://accounts.google.com/o/oauth2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code";
    assert!(auth_url("antigravity", google).is_some());
    assert!(auth_url("claude", google).is_none());
    assert!(
        auth_url(
            "antigravity",
            &google.replace("antigravity.google", "example.test")
        )
        .is_none()
    );
}

#[test]
fn provider_buttons_return_to_the_current_rune_setup_session() {
    let google = "https://accounts.google.com/o/oauth2/v2/auth?state=fixture";
    let apple = "https://appleid.apple.com/auth/authorize?state=fixture";
    assert!(browser_url(google));
    assert!(browser_url(apple));
    assert!(!browser_url("https://account.genmugame.com/auth/"));
    assert!(!browser_url(
        "https://accounts.google.com.invalid/o/oauth2/v2/auth"
    ));
    let mut state = Onboarding {
        session: Some(42),
        ..Onboarding::desktop()
    };
    state.reply(Kind::BrowserStart, Ok(json!({"id":"flow","url":google})));
    assert!(state.phase == Phase::Browser);
    assert_eq!(state.take_browser_url().as_deref(), Some(google));
    state.reply(
        Kind::BrowserStatus,
        Ok(json!({"account":{"genmu_id":"same-account"}})),
    );
    assert!(state.quiet && state.account.is_some());
    assert!(state.take_browser_return());
    assert!(matches!(
        state.take_request(),
        Some(Request::Call {
            session: 42,
            call: Call::Session
        })
    ));
}

#[test]
fn a_browser_sign_in_that_needs_the_mailed_code_continues_on_the_code_card() {
    let google = "https://accounts.google.com/o/oauth2/v2/auth?state=fixture";
    let mut state = Onboarding {
        session: Some(42),
        ..Onboarding::desktop()
    };
    state.reply(Kind::BrowserStart, Ok(json!({"id":"flow","url":google})));
    state.take_browser_url();
    state.reply(
        Kind::BrowserStatus,
        Ok(json!({"verify_email":true,"email":"o***@example.test"})),
    );
    assert!(state.phase == Phase::Verify && state.browser.is_none() && state.account.is_none());
    assert_eq!(state.code_recipient.as_deref(), Some("o***@example.test"));
    assert!(state.take_request().is_none(), "nothing more to poll");
    state.code = TextEdit::new("123456");
    state.verify();
    assert!(matches!(
        state.take_request(),
        Some(Request::Call { call: Call::Verify { code, .. }, .. }) if code == "123456"
    ));
    state.reply(
        Kind::Verify,
        Ok(json!({"account":{"genmu_id":"same-account"}})),
    );
    assert!(state.account.is_some());
}

fn redraw(rt: &mut rune::Runtime<State>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn state_runtime(state: State, size: (f32, f32)) -> rune::Runtime<State> {
    let mut rt = rune::Runtime::new(
        state,
        |s, cx| {
            view(
                s,
                &crate::theme::with_system(s, false),
                true,
                cx.window_size(),
            )
            .unwrap()
        },
        size,
        rune::Env::new(false, 1.0),
    );
    redraw(&mut rt);
    rt
}

fn shown(rt: &rune::Runtime<State>, words: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref() == Some(words))
}

fn team_runtime(onboarding: Onboarding) -> rune::Runtime<State> {
    state_runtime(
        State {
            onboarding,
            ..State::default()
        },
        (380.0, 760.0),
    )
}

#[test]
fn increased_contrast_draws_the_full_line_around_sign_in_boxes_and_buttons() {
    let state = State {
        fixture: true,
        onboarding: Onboarding::fixture("login"),
        ..State::default()
    };
    let env = rune::Env::new(false, 1.0);
    let mut rt = rune::Runtime::new(state, crate::view::view, (1180.0, 860.0), env);
    for on in [false, true, false] {
        rt.set_system_increased_contrast(on);
        redraw(&mut rt);
        let line = crate::theme::for_state(&rt.state).c.border_base;
        for key in ["onboarding-email", "onboarding-google"] {
            let elements = rt.elements();
            let control = elements.iter().find(|e| e.key.as_deref() == Some(key));
            let edge = control.unwrap().border_color;
            assert_eq!(edge == Some(line), on, "{key} {edge:?} {line:?}");
        }
    }
}

#[test]
fn enter_in_a_sign_in_box_goes_on_or_back_to_what_is_wrong() {
    let enter = |rt: &mut rune::Runtime<State>| {
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
    };
    let mut rt = team_runtime(Onboarding {
        session: Some(3),
        phase: Phase::Login,
        email: TextEdit::new("someone"),
        terms: true,
        ..Onboarding::default()
    });
    press(&mut rt, "onboarding-email");
    enter(&mut rt);
    assert!(rt.state.onboarding.take_request().is_none());
    rt.update(|s, _| s.onboarding.email = TextEdit::new("someone@example.com"));
    rt.frame(0.0);
    press(&mut rt, "onboarding-email");
    enter(&mut rt);
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call { call: Call::Start { email, .. }, .. }) if email == "someone@example.com"
    ));

    rt.update(|s, _| {
        s.onboarding.busy = false;
        s.onboarding.phase = Phase::Verify;
        s.onboarding.code = TextEdit::new("123456");
    });
    redraw(&mut rt);
    press(&mut rt, "onboarding-code");
    enter(&mut rt);
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call { call: Call::Verify { code, .. }, .. }) if code == "123456"
    ));
}

fn press(rt: &mut rune::Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    redraw(rt);
}

#[test]
fn team_back_reports_busy_then_explains_itself_without_leaving() {
    let state = State {
        fixture: true,
        ui_size: 130.,
        onboarding: Onboarding {
            session: Some(3),
            phase: Phase::Team,
            busy: true,
            ..Onboarding::default()
        },
        ..State::default()
    };
    let key = "onboarding-team-back";
    let mut rt = rune::Runtime::new(
        state,
        crate::view::view,
        (380., 760.),
        rune::Env::new(false, 1.),
    );
    redraw(&mut rt);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(key) && e.disabled)
    );
    press(&mut rt, key);
    assert!(rt.state.onboarding.on_team_page());
    rt.update(|s, _| s.onboarding.busy = false);
    redraw(&mut rt);
    let (x, y) = rt.find(key).unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    redraw(&mut rt);
    assert!(rt.state.onboarding.on_team_page());
    assert!(shown(&rt, &tr("返回")));
    let [left, top, width, height] = rt.presented("key-name").expect("the button name").0;
    assert!(left <= x && x <= left + width);
    let gap = if y > 72. { y - top - height } else { top - y };
    assert!((gap - 28.).abs() < 1.);
}

#[test]
fn team_page_goes_back_and_ignores_the_reply_it_left_behind() {
    let mut rt = team_runtime(Onboarding {
        session: Some(3),
        phase: Phase::Login,
        ..Onboarding::default()
    });
    press(&mut rt, "onboarding-team");
    rt.state
        .onboarding
        .reply(Kind::Team, Ok(json!({"pending":true,"code":"382 917"})));
    rt.update(|_, _| {});
    rt.frame(0.0);
    press(&mut rt, "onboarding-team-back");
    let o = &mut rt.state.onboarding;
    assert!(o.phase == Phase::Login && o.poll_at.is_none());
    o.reply(Kind::Team, Ok(json!({"pending":true,"code":"382 917"})));
    assert!(o.phase == Phase::Login && o.poll_at.is_none());
}

#[test]
fn a_known_personal_account_retries_the_directory_before_selecting_a_server() {
    let mut onboarding = Onboarding::desktop();
    onboarding.session(
        Some(7),
        Ok(json!({"account":{"genmu_id":"me"},"configured":true,
            "connection_error":"暂时无法读取主服务器"})),
        true,
    );
    let mut rt = team_runtime(onboarding);
    assert!(rt.find("onboarding-local").is_none());
    assert!(rt.state.onboarding.account.is_some());
    press(&mut rt, "onboarding-refresh");
    let o = &mut rt.state.onboarding;
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            session: 7,
            call: Call::Session
        })
    ));
    o.reply(
        Kind::Session,
        Ok(json!({"account":{"genmu_id":"me"},
        "primary":{"id":"known-primary"}})),
    );
    assert!(matches!(
        o.take_request(),
        Some(Request::Call { session: 7, call: Call::Select(Some(id)) })
            if id == "known-primary"
    ));
}

#[test]
fn model_pages_only_offer_the_chosen_connection_and_return_to_one_parent() {
    for (width, local) in [(320.0, true), (920.0, false)] {
        let mut onboarding = Onboarding::fixture("models-choice");
        onboarding.local_only = local;
        onboarding.session = Some(7);
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding,
                ..State::default()
            },
            (width, 740.0),
        );
        let choices = [
            "onboarding-models-free",
            "onboarding-models-own",
            "onboarding-models-api",
        ];
        for choice in choices {
            assert!(rt.find("onboarding-customize").is_none());
            assert!(rt.find("onboarding-skip-models").is_none());
            assert_eq!(rt.find("onboarding-servers").is_some(), !local);
            assert!(rt.find("onboarding-models-back").is_none());
            press(&mut rt, choice);
            assert!(
                rt.state.onboarding.take_request().is_none(),
                "opening {choice} must not start setup"
            );
            for key in choices.into_iter().chain([
                "onboarding-customize",
                "onboarding-skip-models",
                "onboarding-servers",
            ]) {
                assert!(rt.find(key).is_none(), "unexpected {key} in {choice}");
            }
            let api = choice == "onboarding-models-api";
            assert_eq!(
                rt.find("onboarding-provider-opencode").is_some(),
                choice == "onboarding-models-free"
            );
            for cli in ["codex", "claude", "cursor", "antigravity"] {
                assert_eq!(
                    rt.find(&format!("onboarding-provider-{cli}")).is_some(),
                    choice == "onboarding-models-own"
                );
            }
            assert_eq!(rt.find("onboarding-model-action").is_some(), !api);
            assert_eq!(rt.find("onboarding-vendor-trigger").is_some(), api);
            assert_eq!(rt.find("onboarding-vendor-key").is_some(), api);
            assert_eq!(rt.find("onboarding-vendor-save").is_some(), api);
            press(&mut rt, "onboarding-models-back");
            assert_eq!(rt.state.onboarding.model_page, ModelPage::Choices);
            assert!(rt.state.onboarding.take_request().is_none());
        }
    }
}

#[test]
fn model_entry_points_match_every_combination_of_available_providers() {
    for mask in 0..8 {
        let mut onboarding = Onboarding::fixture("models-choice");
        onboarding
            .providers
            .retain(|p| mask & if p["id"] == "opencode" { 1 } else { 2 } != 0);
        if mask & 4 == 0 {
            onboarding.presets.clear();
        }
        let rt = state_runtime(
            State {
                fixture: true,
                onboarding,
                ..State::default()
            },
            (390.0, 844.0),
        );
        for (bit, key) in [
            (1, "onboarding-models-free"),
            (2, "onboarding-models-own"),
            (4, "onboarding-models-api"),
        ] {
            assert_eq!(rt.find(key).is_some(), mask & bit != 0, "{mask} {key}");
        }
        assert_eq!(rt.find("onboarding-model-refresh").is_some(), mask == 0);
        assert!(rt.find("onboarding-customize").is_none());
        assert!(rt.find("onboarding-skip-models").is_none());
    }
}

#[test]
fn a_catalog_change_cannot_move_setup_or_an_unsaved_key_to_another_provider() {
    let mut o = Onboarding::fixture("models-choice");
    o.session = Some(7);
    o.open_model_page(ModelPage::Free);
    o.setup_finished = true;
    o.reply(
        Kind::Providers,
        Ok(json!({
            "providers": [{"id":"codex","enabled":true,"installed":true,"signed_in":true}],
            "presets": [{"id":"first"}, {"id":"second"}]
        })),
    );
    assert_eq!(o.model_page, ModelPage::Choices);
    assert!(o.picked.is_none() && o.take_request().is_none());
    o.open_model_page(ModelPage::Api);
    o.vendor_key = TextEdit::new("synthetic-draft").secure();
    o.pick_vendor_preset(Some("second".into()));
    assert!(o.vendor_key.text.is_empty());
    o.vendor_key = TextEdit::new("synthetic-draft").secure();
    o.reply(Kind::Providers, Ok(json!({"presets":[{"id":"first"}]})));
    assert!(o.vendor_key.text.is_empty());
    assert_eq!(o.model_page, ModelPage::Api);
    o.reply(Kind::Providers, Ok(json!({"presets":[]})));
    assert_eq!(o.model_page, ModelPage::Choices);
    assert!(o.take_request().is_none());
}

#[test]
fn api_key_card_is_a_peer_and_closes_when_switching_to_a_subscription() {
    for width in [320.0, 390.0, 1180.0] {
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding: Onboarding::fixture("models-choice"),
                ..State::default()
            },
            (width, 740.0),
        );
        let elements = rt.elements();
        let rect = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        let free = rect("onboarding-models-free");
        let own = rect("onboarding-models-own");
        let api = rect("onboarding-models-api");
        assert_eq!(free[3], 40.0, "model row at {width}");
        assert_eq!(own[1] - free[1] - free[3], 8.0, "row gap at {width}");
        assert_eq!(rect("onboarding-servers")[3], 32.0, "back at {width}");
        let line = |text: &str| {
            let label = tr(text);
            elements
                .iter()
                .find(|e| e.text.as_deref() == Some(&label))
                .unwrap_or_else(|| panic!("missing {label} at {width}"))
                .rect
        };
        let (title, detail) = (line("使用我的 AI 订阅"), rect("onboarding-mark-codex"));
        let center = |r: [f32; 4]| r[1] + r[3] / 2.0;
        assert!(
            (center(title) - center(detail)).abs() < 2.0,
            "{title:?} {detail:?}"
        );
        assert!(title[0] + title[2] <= detail[0] + 0.5);
        assert!(!elements.iter().any(|e| {
            e.text.as_deref() == Some(&tr("无需 AI 订阅"))
                || e.text.as_deref() == Some(&tr("无需安装 CLI"))
        }));
        for pair in [free, own] {
            assert_eq!([api[0], api[2], api[3]], [pair[0], pair[2], pair[3]]);
        }
        assert!(api[1] > own[1] && (api[1] - own[1] - (own[1] - free[1])).abs() < 1.0);
        press(&mut rt, "onboarding-models-api");
        assert!(rt.find("onboarding-vendor-key").is_some());
        assert!(rt.state.onboarding.take_request().is_none());
        rt.update(|s, _| {
            s.onboarding.vendor_key = TextEdit::new("synthetic-draft").secure();
            s.onboarding.vendor_error = Some("sample".into());
        });
        redraw(&mut rt);
        press(&mut rt, "onboarding-models-back");
        press(&mut rt, "onboarding-models-own");
        assert!(rt.find("onboarding-provider-codex").is_some());
        assert!(rt.find("onboarding-vendor-form").is_none());
        assert!(rt.state.onboarding.vendor_key.text.is_empty());
        assert!(rt.state.onboarding.vendor_error.is_none());
        assert!(rt.state.onboarding.take_request().is_none());
    }
}

#[test]
fn onboarding_vendor_menu_is_anchored_and_only_a_different_pick_clears_the_draft() {
    for (width, height) in [(320.0, 640.0), (920.0, 740.0), (1440.0, 840.0)] {
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding: Onboarding::fixture("models-choice"),
                ..State::default()
            },
            (width, height),
        );
        press(&mut rt, "onboarding-models-api");
        assert!(rt.find("onboarding-vendor-active-mark-anthropic").is_some());
        assert!(rt.find("onboarding-vendor-content").is_none());
        assert!(rt.find("onboarding-vendor-preset-openai").is_none());
        rt.update(|s, _| {
            s.onboarding.vendor_key = TextEdit::new("synthetic-draft").secure();
            s.onboarding.vendor_error = Some("sample".into());
        });
        redraw(&mut rt);
        press(&mut rt, "onboarding-vendor-trigger");
        let [x, y, w, h] = rt.presented("onboarding-vendor-trigger").unwrap().0;
        let [mx, my, mw, mh] = rt.presented("onboarding-vendor-content").unwrap().0;
        assert!((h - 32.0).abs() < 0.5, "{width}: trigger height {h}");
        assert!((mw - w).abs() <= 1.0, "{width}: field is {w}, menu is {mw}");
        assert!(mx >= 0.0 && mx + mw <= width + 0.5 && my >= 0.0 && my + mh <= height + 0.5);
        assert!(
            (mx - x).abs() <= 1.0 && (my - y - h - 4.0).abs() <= 1.0,
            "{width}: trigger at ({x}, {y} + {h}), menu at ({mx}, {my})"
        );
        assert!(rt.find("onboarding-vendor-scrim").is_some());
        for id in ["anthropic", "openai"] {
            assert!(rt.find(&format!("onboarding-vendor-mark-{id}")).is_some());
            let row = rt
                .presented(&format!("onboarding-vendor-preset-{id}"))
                .unwrap()
                .0;
            assert!((row[3] - 32.0).abs() < 0.5, "{width}: {id} row {row:?}");
        }
        rt.pointer_down(2.0, 2.0);
        rt.pointer_up(2.0, 2.0);
        redraw(&mut rt);
        assert!(rt.find("onboarding-vendor-scrim").is_none());
        assert!(rt.find("onboarding-vendor-active-mark-anthropic").is_some());
        press(&mut rt, "onboarding-vendor-trigger");
        press(&mut rt, "onboarding-vendor-preset-anthropic");
        assert!(rt.find("onboarding-vendor-content").is_none());
        assert_eq!(rt.state.onboarding.vendor_key.text, "synthetic-draft");
        assert_eq!(rt.state.onboarding.vendor_error.as_deref(), Some("sample"));
        press(&mut rt, "onboarding-vendor-trigger");
        press(&mut rt, "onboarding-vendor-preset-openai");
        assert!(rt.find("onboarding-vendor-content").is_none());
        assert!(rt.find("onboarding-vendor-active-mark-openai").is_some());
        assert_eq!(rt.state.onboarding.vendor_preset.as_deref(), Some("openai"));
        assert!(rt.state.onboarding.vendor_key.text.is_empty());
        assert!(rt.state.onboarding.vendor_error.is_none());
        assert!(rt.state.onboarding.take_request().is_none());
    }
}

#[test]
fn vendor_enter_asks_for_key() {
    let mut o = Onboarding::fixture("models-choice");
    o.session = Some(7);
    o.open_model_page(ModelPage::Api);
    o.pick_vendor_preset(None);
    o.vendor_url = TextEdit::new("https://example.test/v1");
    let mut rt = team_runtime(o);
    let enter = |rt: &mut rune::Runtime<State>| {
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        redraw(rt);
    };
    press(&mut rt, "onboarding-vendor-url");
    enter(&mut rt);
    assert!(rt.state.onboarding.take_request().is_none());
    assert!(crate::view::field::marked(
        &rt.state,
        "onboarding-vendor-key",
        &rt.state.onboarding.vendor_key,
    ));
    rt.paste("synthetic-key");
    redraw(&mut rt);
    enter(&mut rt);
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call { call: Call::SaveVendor { id: None, body }, .. })
            if body == json!({"base_url":"https://example.test/v1","api_key":"synthetic-key"})
    ));
}

#[test]
fn custom_vendor_keeps_labels_and_places_errors_under_their_fields() {
    for size in [(320.0, 640.0), (920.0, 740.0)] {
        let mut onboarding = Onboarding::fixture("models-choice");
        onboarding.open_model_page(ModelPage::Api);
        onboarding.pick_vendor_preset(None);
        onboarding.vendor_url = TextEdit::new("http://example.test/v1");
        onboarding.vendor_key = TextEdit::new("synthetic-draft").secure();
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding,
                ..State::default()
            },
            size,
        );
        let label = |name: &str| {
            let words = tr(name);
            rt.elements()
                .into_iter()
                .rev()
                .find(|e| e.text.as_deref() == Some(words.as_str()))
                .unwrap_or_else(|| panic!("missing {name} label at {size:?}"))
                .rect
        };
        let url = rt.presented("onboarding-vendor-url").unwrap().0;
        let key = rt.presented("onboarding-vendor-key").unwrap().0;
        let error = rt.presented("onboarding-vendor-error").unwrap().0;
        for (label, input) in [(label("API 地址"), url), (label("API Key"), key)] {
            assert!((input[3] - 32.0).abs() < 0.5);
            // Beside its field where the card has room, over it where it has not.
            let beside = label[0] + label[2] <= input[0];
            assert_eq!(beside, size.0 > 400.0, "{label:?} {input:?}");
            if beside {
                assert!((label[1] + label[3] / 2.0 - input[1] - input[3] / 2.0).abs() < 1.0);
            } else {
                assert!(label[1] + label[3] <= input[1]);
            }
        }
        assert!(error[1] >= url[1] + url[3] && error[1] + error[3] <= label("API Key")[1]);
        assert!(!shown(&rt, "synthetic-draft"));
        rt.update(|s, _| {
            s.onboarding.vendor_url = TextEdit::new("https://example.test/v1");
            s.onboarding.vendor_error = Some("API Key 无效".into());
        });
        redraw(&mut rt);
        let key = rt.presented("onboarding-vendor-key").unwrap().0;
        let error = rt.presented("onboarding-vendor-error").unwrap().0;
        assert!(error[1] >= key[1] + key[3]);
    }
}

#[test]
fn custom_vendor_is_last_and_discards_the_endpoint_and_key_on_exit() {
    let mut onboarding = Onboarding::fixture("models-choice");
    let last = format!(
        "onboarding-vendor-preset-{}",
        onboarding.presets.last().unwrap()["id"].as_str().unwrap()
    );
    onboarding.session = Some(7);
    let mut rt = state_runtime(
        State {
            onboarding,
            ..State::default()
        },
        (320.0, 640.0),
    );
    press(&mut rt, "onboarding-models-api");
    let preset = "onboarding-vendor-preset-anthropic";
    let custom = "onboarding-vendor-preset-custom";
    for exit in [preset, "onboarding-models-back"] {
        assert!(rt.find("onboarding-vendor-url").is_none());
        press(&mut rt, "onboarding-vendor-trigger");
        let (x, y) = rt.find("onboarding-vendor-content").unwrap();
        rt.wheel(x, y, -4000.0);
        redraw(&mut rt);
        assert!(rt.find(custom).unwrap().1 > rt.find(&last).unwrap().1);
        press(&mut rt, custom);
        assert!(rt.find("onboarding-vendor-active-mark-custom").is_some());
        assert!(rt.find("onboarding-vendor-url").is_some());
        assert!(rt.find("onboarding-vendor-key").is_some());
        assert!(rt.find("onboarding-vendor-keys-page").is_none());
        rt.update(|s, _| {
            s.onboarding.vendor_url = TextEdit::new("https://example.test/v1");
            s.onboarding.vendor_key = TextEdit::new("synthetic-draft").secure();
        });
        redraw(&mut rt);
        if exit == preset {
            press(&mut rt, "onboarding-vendor-trigger");
            let (x, y) = rt.find("onboarding-vendor-content").unwrap();
            rt.wheel(x, y, 4000.0);
            redraw(&mut rt);
        }
        press(&mut rt, exit);
        assert!(rt.state.onboarding.vendor_url.text.is_empty());
        assert!(rt.state.onboarding.vendor_key.text.is_empty());
        assert!(rt.state.onboarding.take_request().is_none());
    }
}

#[test]
fn custom_vendor_validates_the_endpoint_and_binds_the_returned_model() {
    for (url, key, allowed) in [
        ("http://example.test/v1", "synthetic-key", false),
        ("https://example.test/v1", "", false),
        ("https://example.test/v1", "synthetic-key", true),
        ("http://127.0.0.1:11434/v1", "", true),
    ] {
        let mut o = Onboarding::fixture("models-choice");
        o.session = Some(7);
        o.open_model_page(ModelPage::Api);
        o.pick_vendor_preset(None);
        o.vendor_url = TextEdit::new(url);
        o.vendor_key = TextEdit::new(key).secure();
        o.submit_vendor_key();
        if !allowed {
            assert!(!o.busy && o.take_request().is_none(), "{url}");
            continue;
        }
        assert!(matches!(
            o.take_request(),
            Some(Request::Call { session: 7, call: Call::SaveVendor { id: None, body } })
                if body == json!({"base_url": url, "api_key": key})
        ));
        o.reply(
            Kind::SaveVendor,
            Ok(json!({
                "id": "custom-7", "engine": "claude", "models": [{"id": "sample-model"}]
            })),
        );
        assert!(matches!(
            o.take_request(),
            Some(Request::Call { session: 7, call: Call::SetProvider { bot, provider, vendor: Some(vendor), model: Some(model) } })
                if bot == "fixture-main" && provider == "claude" && vendor == "custom-7" && model == "sample-model"
        ));
        o.reply(Kind::SetProvider, Ok(json!({})));
        assert!(o.phase == Phase::Bot && o.main["vendor"] == "custom-7");
    }
}

#[test]
fn onboarding_api_key_page_saves_vendor_and_assigns_primary_bot_without_cli() {
    let mut flow = Onboarding {
        session: Some(7),
        phase: Phase::Models,
        main: json!({"id":"main","name":"Genmubot","provider":"codex","vendor":null,"main":true}),
        account: Some("owner".into()),
        ..Onboarding::default()
    };
    // Only opencode-console present -> API key entry stays hidden.
    flow.reply(
        Kind::Providers,
        Ok(json!({
            "providers": [
                {"id":"opencode","name":"OpenCode","enabled":true,"installed":false,"signed_in":false},
                {"id":"claude","name":"Claude Code","enabled":true,"installed":false,"signed_in":false}
            ],
            "presets": [
                {"id":"opencode-console","name":"OpenCode Console","engine":"opencode","keys_page":"https://opencode.ai/console"}
            ]
        })),
    );
    assert!(flow.presets.is_empty());
    let rt_hidden = state_runtime(
        State {
            fixture: true,
            onboarding: flow,
            ..State::default()
        },
        (1180.0, 860.0),
    );
    assert!(rt_hidden.find("onboarding-models-free").is_some());
    assert!(rt_hidden.find("onboarding-models-own").is_some());
    assert!(rt_hidden.find("onboarding-models-api").is_none());

    // Direct API presets allow saving a key and assigning the Bot without a CLI.
    let mut flow = rt_hidden.state.onboarding;
    flow.reply(
        Kind::Providers,
        Ok(json!({
            "providers": [
                {"id":"opencode","name":"OpenCode","enabled":true,"installed":false,"signed_in":false},
                {"id":"claude","name":"Claude Code","enabled":true,"installed":false,"signed_in":false}
            ],
            "presets": [
                {"id":"opencode-console","name":"OpenCode Console","engine":"opencode","keys_page":"https://opencode.ai/console"},
                {"id":"deepseek","name":"DeepSeek","engine":"codex","keys_page":"https://platform.deepseek.com/api_keys"},
                {"id":"anthropic","name":"Anthropic","engine":"claude","keys_page":"https://platform.claude.com/settings/keys"}
            ]
        })),
    );
    assert_eq!(flow.presets.len(), 2);
    let mut rt = state_runtime(
        State {
            fixture: true,
            onboarding: flow,
            ..State::default()
        },
        (1180.0, 1100.0),
    );
    assert!(rt.find("onboarding-models-free").is_some());
    assert!(rt.find("onboarding-models-own").is_some());
    assert!(rt.find("onboarding-models-api").is_some());
    assert!(rt.find("onboarding-vendor-form").is_none());

    press(&mut rt, "onboarding-models-api");
    assert!(rt.find("onboarding-vendor-form").is_some());
    assert!(rt.find("onboarding-vendor-key").is_some());
    assert!(rt.find("onboarding-vendor-keys-page").is_some());
    assert!(rt.find("onboarding-vendor-save").is_some());

    press(&mut rt, "onboarding-vendor-trigger");
    assert!(rt.find("onboarding-vendor-preset-deepseek").is_some());
    assert!(rt.find("onboarding-vendor-preset-anthropic").is_some());
    assert!(
        rt.find("onboarding-vendor-preset-opencode-console")
            .is_none()
    );
    press(&mut rt, "onboarding-vendor-preset-anthropic");
    assert_eq!(
        rt.state.onboarding.vendor_preset.as_deref(),
        Some("anthropic")
    );

    rt.update(|s, _| {
        s.onboarding.vendor_key = TextEdit::new("  synthetic-ant-key  ").secure();
    });
    rt.frame(0.0);
    press(&mut rt, "onboarding-vendor-save");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 7,
            call: Call::SaveVendor { id: Some(id), body }
        }) if id == "anthropic" && body == json!({"api_key": "synthetic-ant-key"})
    ));

    // Probe error returned in payload displays inline right under the input and keeps user on Models.
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::SaveVendor,
            Ok(json!({
                "id": "anthropic",
                "engine": "claude",
                "models": [],
                "error": "API Key 无效"
            })),
        );
    });
    rt.frame(0.0);
    assert!(rt.state.onboarding.phase == Phase::Models);
    assert!(rt.state.onboarding.take_request().is_none());
    assert!(rt.find("onboarding-vendor-error").is_some());

    // Retry succeeds -> clears key & dispatches PATCH /bots/main with vendor: Some("anthropic").
    press(&mut rt, "onboarding-vendor-save");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 7,
            call: Call::SaveVendor { id: Some(id), body }
        }) if id == "anthropic" && body == json!({"api_key": "synthetic-ant-key"})
    ));
    rt.state.onboarding.reply(
        Kind::SaveVendor,
        Ok(json!({
            "id": "anthropic",
            "engine": "claude",
            "models": [{"id": "claude-sonnet-4-6", "name": "Claude Sonnet 4.6"}],
            "error": null
        })),
    );
    assert!(rt.state.onboarding.vendor_key.text.is_empty());
    assert!(rt.state.onboarding.vendor_error.is_none());
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 7,
            call: Call::SetProvider {
                bot,
                provider,
                vendor,
                model
            }
        }) if bot == "main"
            && provider == "claude"
            && vendor.as_deref() == Some("anthropic")
            && model.as_deref() == Some("claude-sonnet-4-6")
    ));

    rt.state.onboarding.reply(Kind::SetProvider, Ok(json!({})));
    assert_eq!(rt.state.onboarding.main["provider"], "claude");
    assert_eq!(rt.state.onboarding.main["vendor"], "anthropic");
    assert!(rt.state.onboarding.phase == Phase::Bot);
    assert!(rt.state.onboarding.take_request().is_none());
    assert!(rt.state.onboarding.vendor_key.text.is_empty());
}

#[test]
fn onboarding_vendor_page_excludes_vertex_guards_empty_models_and_clears_key_on_navigation() {
    let mut flow = Onboarding {
        session: Some(9),
        phase: Phase::Models,
        main: json!({"id":"main","name":"Genmubot","provider":"codex","vendor":null,"main":true}),
        ..Onboarding::default()
    };
    // Only opencode-console and vertex present -> quick single-line drawer stays hidden.
    flow.reply(
        Kind::Providers,
        Ok(json!({
            "providers": [
                {"id":"opencode","name":"OpenCode","enabled":true,"installed":false,"signed_in":false},
                {"id":"claude","name":"Claude Code","enabled":true,"installed":true,"signed_in":true}
            ],
            "presets": [
                {"id":"opencode-console","name":"OpenCode Console","engine":"opencode","keys_page":"https://opencode.ai/console"},
                {"id":"vertex","name":"Google Vertex AI","engine":"gemini","keys_page":"https://console.cloud.google.com/iam-admin/serviceaccounts"}
            ]
        })),
    );
    assert!(flow.presets.is_empty());

    // With DeepSeek alongside Vertex, only DeepSeek appears in the menu.
    flow.reply(
        Kind::Providers,
        Ok(json!({
            "providers": [
                {"id":"opencode","name":"OpenCode","enabled":true,"installed":false,"signed_in":false},
                {"id":"claude","name":"Claude Code","enabled":true,"installed":true,"signed_in":true}
            ],
            "presets": [
                {"id":"vertex","name":"Google Vertex AI","engine":"gemini","keys_page":"https://console.cloud.google.com/iam-admin/serviceaccounts"},
                {"id":"deepseek","name":"DeepSeek","engine":"claude","keys_page":"https://platform.deepseek.com/api_keys"}
            ]
        })),
    );
    assert_eq!(flow.presets.len(), 1);
    assert_eq!(flow.presets[0]["id"], "deepseek");

    let mut rt = state_runtime(
        State {
            fixture: true,
            onboarding: flow,
            ..State::default()
        },
        (1180.0, 1100.0),
    );
    press(&mut rt, "onboarding-models-api");
    press(&mut rt, "onboarding-vendor-trigger");
    assert!(rt.find("onboarding-vendor-preset-deepseek").is_some());
    assert!(rt.find("onboarding-vendor-preset-vertex").is_none());
    press(&mut rt, "onboarding-vendor-preset-deepseek");

    // SaveVendor with empty models and error: null -> does NOT send SetProvider(model: None),
    // preserves vendor_key, clears busy, and shows inline vendor_error.
    rt.update(|s, _| {
        s.onboarding.vendor_key = TextEdit::new("sk-empty-models").secure();
    });
    rt.frame(0.0);
    press(&mut rt, "onboarding-vendor-save");
    assert!(rt.state.onboarding.busy);
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 9,
            call: Call::SaveVendor { id: Some(id), body }
        }) if id == "deepseek" && body == json!({"api_key": "sk-empty-models"})
    ));
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::SaveVendor,
            Ok(json!({
                "id": "deepseek",
                "engine": "claude",
                "models": [],
                "hidden": [],
                "added": [],
                "preferred": null,
                "error": null
            })),
        );
    });
    rt.frame(0.0);
    assert!(!rt.state.onboarding.busy);
    assert!(rt.state.onboarding.take_request().is_none());
    assert_eq!(rt.state.onboarding.vendor_key.text, "sk-empty-models");
    assert_eq!(
        rt.state.onboarding.vendor_error.as_deref(),
        Some("请选这个供应商的模型")
    );
    assert!(rt.find("onboarding-vendor-error").is_some());

    // SaveVendor skips hidden models and falls back to manually added models.
    rt.state.onboarding.reply(
        Kind::SaveVendor,
        Ok(json!({
            "id": "deepseek",
            "engine": "claude",
            "models": [{"id": "hidden-model"}],
            "hidden": ["hidden-model"],
            "added": ["custom-chat"],
            "preferred": "hidden-model",
            "error": null
        })),
    );
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 9,
            call: Call::SetProvider { model, .. }
        }) if model.as_deref() == Some("custom-chat")
    ));
    assert!(rt.state.onboarding.vendor_key.text.is_empty());

    // Returning from the API page clears vendor_key and vendor_error.
    rt.update(|s, _| {
        s.onboarding.busy = false;
        s.onboarding.vendor_key = TextEdit::new("sk-close").secure();
        s.onboarding.vendor_error = Some("API Key 无效".into());
    });
    rt.frame(0.0);
    press(&mut rt, "onboarding-models-back");
    assert_eq!(rt.state.onboarding.model_page, ModelPage::Choices);
    assert!(rt.state.onboarding.vendor_key.text.is_empty());
    assert!(rt.state.onboarding.vendor_error.is_none());

    // Switching pages, advancing via CLI and returning to server selection clear the key.
    let o = &mut rt.state.onboarding;
    o.vendor_key = TextEdit::new("sk-free").secure();
    o.vendor_error = Some("API Key 无效".into());
    o.open_model_page(ModelPage::Free);
    assert!(o.vendor_key.text.is_empty() && o.vendor_error.is_none());
    o.take_request();

    o.busy = false;
    o.open_model_page(ModelPage::Subscription);
    o.picked = Some("claude".into());
    o.vendor_key = TextEdit::new("sk-action").secure();
    o.vendor_error = Some("API Key 无效".into());
    o.model_action();
    assert!(o.vendor_key.text.is_empty() && o.vendor_error.is_none());
    o.take_request();

    o.busy = false;
    o.vendor_key = TextEdit::new("sk-bot").secure();
    o.vendor_error = Some("API Key 无效".into());
    o.models_done();
    assert!(o.vendor_key.text.is_empty() && o.vendor_error.is_none());

    o.busy = false;
    o.vendor_key = TextEdit::new("sk-servers").secure();
    o.vendor_error = Some("API Key 无效".into());
    o.show_servers();
    assert!(o.vendor_key.text.is_empty() && o.vendor_error.is_none());
}

#[test]
fn onboarding_vendor_page_connects_keyless_local_models_and_hides_api_key_ui() {
    let mut flow = Onboarding {
        session: Some(11),
        phase: Phase::Models,
        main: json!({"id":"main","name":"Genmubot","provider":"codex","vendor":null,"main":true}),
        ..Onboarding::default()
    };
    flow.reply(
        Kind::Providers,
        Ok(json!({
            "providers": [
                {"id":"opencode","name":"OpenCode","enabled":true,"installed":false,"signed_in":false},
                {"id":"claude","name":"Claude Code","enabled":true,"installed":false,"signed_in":false}
            ],
            "presets": [
                {"id":"deepseek","name":"DeepSeek","engine":"claude","keys_page":"https://platform.deepseek.com/api_keys"},
                {"id":"ollama","name":"Ollama","engine":"codex","keys_page":"https://ollama.com","key_optional":true},
                {"id":"lmstudio","name":"LM Studio","engine":"codex","keys_page":"https://lmstudio.ai","key_optional":true}
            ]
        })),
    );
    let mut rt = state_runtime(
        State {
            fixture: true,
            onboarding: flow,
            ..State::default()
        },
        (1180.0, 1100.0),
    );
    press(&mut rt, "onboarding-models-api");
    assert!(rt.find("onboarding-vendor-key").is_some());
    assert!(rt.find("onboarding-vendor-keys-page").is_some());

    press(&mut rt, "onboarding-vendor-trigger");
    press(&mut rt, "onboarding-vendor-preset-ollama");
    assert_eq!(rt.state.onboarding.vendor_preset.as_deref(), Some("ollama"));
    assert!(rt.find("onboarding-vendor-key").is_none());
    assert!(rt.find("onboarding-vendor-keys-page").is_none());
    assert!(rt.find("onboarding-vendor-local-guidance").is_none());
    assert!(rt.find("onboarding-vendor-save").is_some());

    // Submitting with an empty key dispatches SaveVendor with empty api_key.
    press(&mut rt, "onboarding-vendor-save");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 11,
            call: Call::SaveVendor { id: Some(id), body }
        }) if id == "ollama" && body == json!({"api_key": ""})
    ));

    // Probe error displays inline error and stays on Phase::Models.
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::SaveVendor,
            Ok(json!({
                "id": "ollama",
                "engine": "codex",
                "models": [],
                "error": "连不上本地模型服务，请先启动 Ollama 或 LM Studio"
            })),
        );
    });
    rt.frame(0.0);
    assert!(rt.state.onboarding.phase == Phase::Models);
    assert!(!rt.state.onboarding.busy);
    assert!(rt.state.onboarding.take_request().is_none());
    assert!(rt.find("onboarding-vendor-error").is_some());

    // Empty models with error: null triggers the empty-models guard without dispatching SetProvider.
    press(&mut rt, "onboarding-vendor-save");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 11,
            call: Call::SaveVendor { id: Some(id), body }
        }) if id == "ollama" && body == json!({"api_key": ""})
    ));
    rt.update(|s, _| {
        s.onboarding.reply(
            Kind::SaveVendor,
            Ok(json!({
                "id": "ollama",
                "engine": "codex",
                "models": [],
                "hidden": [],
                "added": [],
                "preferred": null,
                "error": null
            })),
        );
    });
    rt.frame(0.0);
    assert!(rt.state.onboarding.phase == Phase::Models);
    assert!(!rt.state.onboarding.busy);
    assert!(rt.state.onboarding.take_request().is_none());
    assert_eq!(
        rt.state.onboarding.vendor_error.as_deref(),
        Some("请选这个供应商的模型")
    );
    assert!(rt.find("onboarding-vendor-error").is_some());

    assert!(rt.find("onboarding-customize").is_none());
    // Switching to LM Studio clears vendor_error, hides API Key UI, and connects with empty key.
    press(&mut rt, "onboarding-vendor-trigger");
    press(&mut rt, "onboarding-vendor-preset-lmstudio");
    assert_eq!(
        rt.state.onboarding.vendor_preset.as_deref(),
        Some("lmstudio")
    );
    assert!(rt.state.onboarding.vendor_error.is_none());
    assert!(rt.find("onboarding-vendor-key").is_none());
    assert!(rt.find("onboarding-vendor-keys-page").is_none());
    assert!(rt.find("onboarding-vendor-local-guidance").is_none());

    press(&mut rt, "onboarding-vendor-save");
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 11,
            call: Call::SaveVendor { id: Some(id), body }
        }) if id == "lmstudio" && body == json!({"api_key": ""})
    ));
    rt.state.onboarding.reply(
        Kind::SaveVendor,
        Ok(json!({
            "id": "lmstudio",
            "engine": "codex",
            "models": [{"id": "qwen2.5", "name": "Qwen 2.5"}],
            "error": null
        })),
    );
    assert!(matches!(
        rt.state.onboarding.take_request(),
        Some(Request::Call {
            session: 11,
            call: Call::SetProvider {
                bot,
                provider,
                vendor,
                model
            }
        }) if bot == "main"
            && provider == "codex"
            && vendor.as_deref() == Some("lmstudio")
            && model.as_deref() == Some("qwen2.5")
    ));
    rt.state.onboarding.reply(Kind::SetProvider, Ok(json!({})));
    assert_eq!(rt.state.onboarding.main["provider"], "codex");
    assert_eq!(rt.state.onboarding.main["vendor"], "lmstudio");
    assert!(rt.state.onboarding.phase == Phase::Bot);
    redraw(&mut rt);
    assert!(rt.find("onboarding-bot-name").is_some());
}

#[test]
fn choosing_a_primary_with_an_online_team_only_resumes_unfinished_setup() {
    let data = json!({
        "account": {"genmu_id": "owner"},
        "primary": {"id":"this-device"},
        "hosts": [{"id":"this-device", "online":true}],
        "owned_teams":{"teams":[{"id":"studio", "host":{"id":"nas","online":true}}]}
    });
    for restore in [true, false] {
        let mut o = Onboarding::desktop();
        o.session(Some(9), Ok(data.clone()), restore);
        assert!(matches!(
            o.take_request(),
            Some(Request::Call {
                call: Call::Hosts,
                ..
            })
        ));
        o.reply(Kind::Hosts, Ok(data.clone()));
        o.select(Some("this-device".into()));
        assert!(matches!(
            o.take_request(),
            Some(Request::Call {
                call: Call::Select(_),
                ..
            })
        ));
        o.reply(
            Kind::Select,
            Ok(json!({"bots":[{"id":"main", "main":true}]})),
        );
        match o.take_request() {
            Some(Request::Complete {
                preserve_navigation: true,
                ..
            }) => assert!(restore),
            Some(Request::Call {
                call: Call::Providers,
                ..
            }) => assert!(!restore),
            _ => panic!("expected setup or a restored workbench"),
        }
    }
}

#[test]
fn local_primary_restart_enters_models_instead_of_skipping_onboarding() {
    let mut onboarding = Onboarding::desktop();
    // After clicking "Use This Device" (`Call::Select(None)`), the server restarts and
    // `poll_initial_onboarding` emits `Session` with `restore = false` and the new primary.
    onboarding.session(
        Some(9),
        Ok(json!({
            "configured": true,
            "account": {"genmu_id": "owner-1"},
            "primary": {"id": "local-pc"}
        })),
        false,
    );
    // Returning to Servers and reselecting the same primary must not turn it
    // into an already configured workbench.
    for attempt in 0..2 {
        if attempt == 1 {
            onboarding.reply(Kind::Providers, Ok(json!({"providers": []})));
            onboarding.show_servers();
            assert!(matches!(
                onboarding.take_request(),
                Some(Request::Call {
                    call: Call::Hosts,
                    ..
                })
            ));
            onboarding.reply(
                Kind::Hosts,
                Ok(json!({
                    "primary": {"id": "local-pc"},
                    "hosts": [{"id": "local-pc", "online": true}]
                })),
            );
            assert!(onboarding.phase == Phase::Servers);
            onboarding.select(Some("local-pc".into()));
        }
        assert!(matches!(
            onboarding.take_request(),
            Some(Request::Call { session: 9, call: Call::Select(Some(id)) }) if id == "local-pc"
        ));
        onboarding.reply(
            Kind::Select,
            Ok(json!({
                "bots": [{"id": "main", "name": "genmubot", "main": true}],
                "requires_full": false,
                "platform": "macos"
            })),
        );
        assert!(onboarding.phase == Phase::Models);
        assert!(matches!(
            onboarding.take_request(),
            Some(Request::Call {
                session: 9,
                call: Call::Providers
            })
        ));
    }
}

#[test]
fn local_reconnect_after_language_selection_still_requires_model_setup() {
    let mut o = Onboarding {
        language_first: true,
        ..Onboarding::desktop()
    };
    let local = json!({"local_only": true, "main_bot": "main"});
    o.session(Some(7), Ok(local.clone()), true);
    o.language_chosen();
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            session: 7,
            call: Call::ConnectLocal
        })
    ));
    o.session(Some(8), Ok(local), true);
    assert!(!o.language_first);
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            session: 8,
            call: Call::ConnectLocal
        })
    ));
    o.reply(
        Kind::LocalReady,
        Ok(json!({"bots": [{"id": "main", "main": true}]})),
    );
    assert!(o.phase == Phase::Models);
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            session: 8,
            call: Call::Providers
        })
    ));
}

#[test]
fn fresh_local_setup_reaches_three_matching_model_rows_from_language() {
    use crate::theme::radius;
    for size in [(390., 844.), (1180., 780.)] {
        let mut onboarding = Onboarding {
            language_first: true,
            ..Onboarding::desktop()
        };
        onboarding.session(
            Some(8),
            Ok(json!({"local_only":true, "configured":false, "signed_in":false})),
            true,
        );
        let mut rt = state_runtime(
            State {
                onboarding,
                ..State::default()
            },
            size,
        );
        press(&mut rt, "onboarding-language-continue");
        let o = &mut rt.state.onboarding;
        assert!(matches!(
            o.take_request(),
            Some(Request::Call {
                call: Call::ConnectLocal,
                ..
            })
        ));
        o.reply(Kind::LocalReady, Ok(json!({"bots":[{"id":"main","main":true}],"platform":"macos","requires_full":false})));
        assert!(matches!(
            o.take_request(),
            Some(Request::Call {
                call: Call::Providers,
                ..
            })
        ));
        o.reply(
            Kind::Providers,
            Ok(json!({
                "providers":[{"id":"opencode","enabled":true},{"id":"codex","enabled":true}],
                "presets":[{"id":"openai","name":"OpenAI"}]
            })),
        );
        redraw(&mut rt);
        let rows = rt.elements();
        for (key, expected) in [
            ("onboarding-card", radius::XL),
            ("onboarding-models-free", radius::MD),
            ("onboarding-models-own", radius::MD),
            ("onboarding-models-api", radius::MD),
        ] {
            let row = rows
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"));
            assert_eq!(row.radius, expected, "{key} {size:?}");
        }
        assert!(rt.find("onboarding-customize").is_none());
        assert!(rt.find("onboarding-skip-models").is_none());
    }
}

#[test]
fn oss_first_run_shows_language_then_models_and_bot_without_genmu_login() {
    let mut onboarding = Onboarding {
        language_first: true,
        ..Onboarding::desktop()
    };
    onboarding.session(
        Some(8),
        Ok(json!({
            "local_only": true,
            "configured": false,
            "signed_in": false,
            "csrf_token": "oss-csrf"
        })),
        true,
    );
    assert!(onboarding.language_first);
    assert!(onboarding.phase == Phase::Login);
    assert!(onboarding.take_request().is_none());

    onboarding.language_chosen();
    assert!(!onboarding.language_first);
    assert!(matches!(
        onboarding.take_request(),
        Some(Request::Call {
            session: 8,
            call: Call::ConnectLocal
        })
    ));

    onboarding.reply(
        Kind::LocalReady,
        Ok(json!({
            "bots": [{"id": "main", "name": "genmubot", "main": true}],
            "requires_full": false,
            "platform": "macos"
        })),
    );
    assert!(onboarding.phase == Phase::Models);
    assert!(matches!(
        onboarding.take_request(),
        Some(Request::Call {
            session: 8,
            call: Call::Providers
        })
    ));
    onboarding.reply(Kind::Providers, Ok(json!({"providers": [], "presets": []})));

    let steps = [Phase::Models, Phase::Bot];
    assert!(onboarding.setup_steps() == steps);
    assert!(onboarding.phase == Phase::Models && onboarding.take_request().is_none());
    let mut rt = state_runtime(
        State {
            onboarding,
            ..Default::default()
        },
        (920.0, 840.0),
    );
    press(&mut rt, "onboarding-model-refresh");
    let o = &mut rt.state.onboarding;
    assert!(matches!(
        o.take_request(),
        Some(Request::Call {
            call: Call::Providers,
            ..
        })
    ));
    o.reply(
        Kind::Providers,
        Ok(json!({"providers":[{"id":"codex","enabled":true,"installed":true,"signed_in":true}]})),
    );
    assert!(matches!(
        o.take_request(),
        Some(Request::Call { call: Call::SetProvider { provider, .. }, .. }) if provider == "codex"
    ));
    o.reply(Kind::SetProvider, Ok(json!({})));
    assert!(o.phase == Phase::Bot && o.take_request().is_none());
    let mut tx = rune::Tx::default();
    redraw(&mut rt);
    assert!(rt.find("bot-avatar-dialog").is_none());
    press(&mut rt, "onboarding-open");
    let o = &mut rt.state.onboarding;
    assert!(matches!(
        o.take_request(),
        Some(Request::Call { call: Call::SaveBot { bot, .. }, .. }) if bot == "main"
    ));
    o.reply(Kind::SaveBot, Ok(json!({})));
    assert!(matches!(
        o.take_request(),
        Some(Request::Complete { session: 8, bot, preserve_navigation: false }) if bot == "main"
    ));
    o.finished(Ok(()), &mut tx);
    assert!(o.completed.as_ref().unwrap().progress == steps);
}

#[test]
fn completing_first_run_bot_setup_carries_setup_preferences_and_coding_role_enables_developer() {
    let mut onboarding = Onboarding::desktop();
    onboarding.session = Some(9);
    onboarding.account = Some("acc-1".into());
    onboarding.main = json!({"id": "main-bot", "name": "Genmubot"});
    onboarding.phase = Phase::Bot;

    // Saving the new main Bot must emit preserve_navigation: false so the controller carries
    // language, Phase::Look appearance, and Developer Mode into the initial preferences.
    onboarding.reply(Kind::SaveBot, Ok(json!({"ok": true})));
    assert!(matches!(
        onboarding.take_request(),
        Some(Request::Complete {
            session: 9,
            bot,
            preserve_navigation: false,
        }) if bot == "main-bot"
    ));

    // Cancelling OpenCode setup returns to the initial choices.
    let mut models = Onboarding::desktop();
    models.session = Some(10);
    models.providers = vec![
        json!({"id": "opencode", "name": "OpenCode", "installed": false}),
        json!({"id": "codex", "name": "Codex", "installed": false}),
    ];
    models.phase = Phase::Models;
    models.open_model_page(ModelPage::Free);
    models.model_action();
    models.take_request();
    assert_eq!(models.model_page, ModelPage::Free);
    models.reply(Kind::Cancel, Ok(json!({"ok": true})));
    assert_eq!(models.model_page, ModelPage::Choices);
}

#[test]
fn oss_local_only_session_bypasses_genmu_login_and_completes_directly() {
    let mut onboarding = Onboarding::desktop();
    onboarding.session(
        Some(7),
        Ok(json!({
            "local_only": true,
            "configured": false,
            "signed_in": false,
            "csrf_token": "oss-csrf"
        })),
        true,
    );
    assert!(onboarding.error.is_none());
    assert!(matches!(
        onboarding.take_request(),
        Some(Request::Complete {
            session: 7,
            preserve_navigation: true,
            ..
        })
    ));
    onboarding.finished(Ok(()), &mut rune::Tx::default());
    assert!(!onboarding.active());
}

#[test]
fn setup_shows_every_theme_and_the_opacity_row_at_every_width() {
    for width in [320.0, 360.0, 390.0, 430.0, 528.0, 740.0, 1180.0] {
        let mut rt = state_runtime(
            State {
                fixture: true,
                onboarding: Onboarding::fixture("look"),
                ..Default::default()
            },
            (width, 844.0),
        );
        for mode in ["flow", "solid", "clay"] {
            rt.update(|s, _| s.glass_mode = mode.into());
            redraw(&mut rt);
            let cards: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    let key = e.key.as_deref();
                    key.is_some_and(|id| id.starts_with("colour-theme-") || id == "colour-picker")
                })
                .map(|e| e.rect)
                .collect();
            assert_eq!(cards.len(), 11, "{mode}/{width}");
            for [x, _, w, _] in &cards {
                assert!(
                    *w >= 60.0 && *x >= CARD_MARGIN && x + w <= width - CARD_MARGIN,
                    "{mode}/{width} {cards:?}"
                );
            }
            if mode == "flow" {
                let mid = |key: &str| {
                    let [_, y, _, h] = rt.presented(key).unwrap().0;
                    y + h * 0.5
                };
                let apart = (mid("glass-tint") - mid("appearance-glass-tint-row")).abs();
                assert!(apart <= 1.0, "opacity at {width}");
            }
        }
    }
}

#[test]
fn setup_appearance_lifts_the_held_tab_before_entering_the_workbench() {
    let mut state = State {
        fixture: true,
        ..State::default()
    };
    state.onboarding.phase = Phase::Look;
    let mut rt = rune::Runtime::new(
        state,
        crate::view::view,
        (1180., 860.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let (x, y) = rt.find("theme-dark").unwrap();
    rt.pointer_down(x, y);
    rt.frame(0.);
    assert!(rt.presented("tab-lens").is_some());
    rt.pointer_up(x, y);
    rt.frame(0.);
    assert_eq!(rt.state.theme_mode, "dark");
}

#[test]
fn optional_appearance_changes_theme_colors_picker_and_glass_and_returns_to_the_form() {
    use rune::{Env, Runtime};
    let state = State {
        fixture: true,
        colour_theme: "olive".into(),
        onboarding: Onboarding {
            session: Some(7),
            phase: Phase::Look,
            account: Some("owner".into()),
            primary: Some("primary-host".into()),
            host: Some("primary-host".into()),
            main: json!({"id":"primary-bot","name":"Genmubot","access":"workspace"}),
            ..Onboarding::default()
        },
        ..State::default()
    };
    let mut rt = Runtime::new(
        state,
        |s, cx| {
            let k = crate::theme::for_state(s);
            view(s, &k, true, cx.window_size()).unwrap()
        },
        (1180.0, 860.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    // The form itself samples the backdrop. No second preview above it.
    assert!(rt.find("onboarding-look-preview").is_none());
    let glass_form = |rt: &Runtime<State>| {
        let card = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("onboarding-card"))
            .unwrap()
            .rect;
        rt.instances.iter().any(|i| {
            i.params[1] == rune::render::KIND_EFFECT
                && (i.rect[2] - card[2]).abs() < 1.0
                && (i.rect[3] - card[3]).abs() < 1.0
        })
    };
    assert!(glass_form(&rt));
    assert!(rt.find("glass-mode-flow").is_some());
    assert!(rt.find("glass-mode-solid").is_some());
    assert!(rt.find("glass-mode-clay").is_some());
    assert!(rt.find("theme-dark").is_some());
    assert!(rt.find("glass-tint").is_some());

    // Every theme and the owner's own colour.
    assert!(rt.find("theme-grid").is_some());
    press(&mut rt, "theme-dark");
    assert_eq!(rt.state.theme_mode, "dark");
    assert!(rt.state.dark);

    press(&mut rt, "colour-theme-coral");
    assert_eq!(rt.state.colour_theme, "coral");
    assert!(rt.state.onboarding.look_edits.contains("colourTheme"));

    // Glass transparency slider responds immediately.
    let before_tint = rt.state.glass_tint;
    press(&mut rt, "glass-tint");
    rt.key(rune::KeyEvent {
        key: rune::Key::Right,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert!(rt.state.glass_tint > before_tint);
    assert!(glass_form(&rt));

    press(&mut rt, "glass-mode-solid");
    assert_eq!(rt.state.glass_mode, "solid");
    assert!(!glass_form(&rt));
    assert_eq!(rt.state.colour_theme, "coral", "a texture keeps the theme");

    // Custom HSV colour picker opens during onboarding without waiting for quota caches.
    press(&mut rt, "colour-picker");
    assert!(rt.find("colour-card").is_some());
    rt.update(|s, _| {
        s.edits
            .get_mut("custom-theme")
            .unwrap()
            .replace_text("#1A2B3C")
    });
    rt.frame(0.0);
    press(&mut rt, "apply-custom");
    assert_eq!(rt.state.colour_theme, "#1a2b3c");
    assert!(rt.find("colour-card").is_none());

    // Clicking outside (scrim) or Escape dismisses the open colour picker, then themes switch cleanly.
    press(&mut rt, "colour-picker");
    assert!(rt.find("colour-card").is_some());
    press(&mut rt, "colour-card-scrim");
    assert!(rt.find("colour-card").is_none());

    press(&mut rt, "colour-picker");
    assert!(rt.find("colour-card").is_some());
    let mut tx = rune::Tx::default();
    assert!(crate::view::window_key(
        &mut rt.state,
        &rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        },
        &mut tx,
    ));
    redraw(&mut rt);
    assert!(rt.find("colour-card").is_none());

    press(&mut rt, "glass-mode-clay");
    assert_eq!(rt.state.glass_mode, "clay");
    assert!(!glass_form(&rt));
    assert_eq!(
        rt.state.onboarding.look_edits,
        [
            "theme",
            "themeMode",
            "glassMode",
            "colourTheme",
            "glassTint"
        ]
        .into()
    );

    // Appearance returns to the existing form without opening a second editor.
    press(&mut rt, "onboarding-appearance-next");
    assert!(rt.state.onboarding.phase == Phase::Bot);
    assert!(rt.find("onboarding-open").is_some());
    assert!(rt.find("bot-avatar-dialog").is_none());
    press(&mut rt, "onboarding-appearance");
    assert!(rt.state.onboarding.phase == Phase::Look);
    assert_eq!(rt.state.glass_mode, "clay");
}

mod localization_tests {
    use super::*;

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn narrow_appearance_rows_stay_inline_with_large_text() {
        use genmubot_client_core::i18n::{LANGUAGES, set_language};
        let mut wrapped = Vec::new();
        for (lang, _) in LANGUAGES {
            set_language(lang);
            for (width, ui_size) in [(280.0, 100.0), (320.0 / 1.3 - 24.0, 130.0)] {
                let mut rt = rune::Runtime::new(
                    State {
                        glass_mode: "flow".into(),
                        font_size: 18.0,
                        ui_size,
                        ..Default::default()
                    },
                    |s, cx| {
                        crate::view::panels::appearance::colour_controls(
                            s,
                            &crate::theme::for_state(s),
                            cx.window_size().0,
                        )
                    },
                    (width, 780.0),
                    rune::Env::new(false, 1.0),
                );
                rt.frame(0.0);
                for (row, control) in [
                    ("appearance-glass-row", "glass-material"),
                    ("appearance-theme-row", "appearance-theme"),
                    ("appearance-glass-tint-row", "glass-tint"),
                ] {
                    let mid = |id: &str| {
                        let [_, y, _, h] = rt.presented(id).unwrap().0;
                        y + h * 0.5
                    };
                    if (mid(row) - mid(control)).abs() > 1.0 {
                        wrapped.push((lang, ui_size, row));
                    }
                }
            }
        }
        set_language("zh");
        assert!(wrapped.is_empty(), "{wrapped:?}");
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn first_run_keeps_the_displayed_language_without_opening_the_menu() {
        genmubot_client_core::i18n::set_language("en");
        let mut onboarding = Onboarding {
            language_first: true,
            ..Onboarding::desktop()
        };
        onboarding.session(Some(3), Ok(json!({"local_only":true})), true);
        let mut rt = team_runtime(onboarding);
        press(&mut rt, "onboarding-language-continue");
        genmubot_client_core::i18n::set_language("zh");
        assert_eq!(rt.state.language, "en");
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn a_translated_offline_error_is_not_repeated_under_the_primary_row() {
        genmubot_client_core::i18n::set_language("en");
        let offline = genmubot_client_core::i18n::t_server("主服务器离线");
        let rt = state_runtime(
            State {
                fixture: true,
                onboarding: Onboarding {
                    session: Some(1),
                    account: Some("me".into()),
                    phase: Phase::Servers,
                    primary: Some("mac".into()),
                    hosts: vec![json!({"id":"mac","name":"Genmubot","online":false})],
                    // Server errors arrive already translated.
                    error: Some(offline.clone()),
                    quiet: false,
                    ..Onboarding::desktop()
                },
                ..State::default()
            },
            (1280.0, 860.0),
        );
        let repeated = shown(&rt, &offline);
        genmubot_client_core::i18n::set_language("zh");
        assert_ne!(offline, "主服务器离线");
        assert!(!repeated);
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn the_japanese_consent_line_puts_both_links_before_the_verb() {
        genmubot_client_core::i18n::set_language("ja");
        let rt = state_runtime(
            State {
                onboarding: Onboarding {
                    phase: Phase::Login,
                    ..Onboarding::default()
                },
                ..State::default()
            },
            (1280.0, 860.0),
        );
        genmubot_client_core::i18n::set_language("zh");
        let elements = rt.elements();
        // Tree order is the template's order, whether or not the line wraps.
        let place = |name: &str| {
            elements
                .iter()
                .position(|e| [e.key.as_deref(), e.text.as_deref()].contains(&Some(name)))
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        let terms = place("onboarding-terms-link");
        let privacy = place("onboarding-privacy-link");
        let verb = place("に同意します");
        assert!(
            terms < privacy && privacy < verb,
            "{terms}, {privacy}, {verb}"
        );
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn all_onboarding_screens_fit_within_card_across_all_15_languages() {
        use rune::{Env, Runtime};

        let langs = [
            "zh", "zh-Hant", "en", "ja", "ko", "de", "es", "fr", "id", "it", "nl", "pl", "pt",
            "ru", "tr",
        ];
        type Setup = fn(&mut State);
        let cases: &[(&str, Setup)] = &[
            ("language", |s| {
                s.onboarding = Onboarding::fixture("language");
                s.onboarding.language_first = true;
            }),
            ("login", |s| {
                s.onboarding = Onboarding::fixture("login");
            }),
            ("verify", |s| {
                s.onboarding = Onboarding::fixture("verify");
            }),
            ("consent", |s| {
                s.onboarding = Onboarding::fixture("login");
                s.onboarding.phase = Phase::Consent;
                s.onboarding.consent_attempt = Some("attempt-1".into());
            }),
            ("team", |s| {
                s.onboarding = Onboarding::fixture("team");
            }),
            ("team-pending", |s| {
                s.onboarding = Onboarding::fixture("team-pending");
            }),
            ("servers", |s| {
                s.onboarding = Onboarding::fixture("servers");
            }),
            ("servers-offline", |s| {
                s.onboarding = Onboarding::fixture("servers-offline");
            }),
            ("models-choice", |s| {
                s.onboarding = Onboarding::fixture("models-choice");
            }),
            ("models", |s| {
                s.onboarding = Onboarding::fixture("models");
            }),
            ("models-free", |s| {
                s.onboarding = Onboarding::fixture("models-choice");
                s.onboarding.open_model_page(ModelPage::Free);
            }),
            ("models-vendor", |s| {
                s.onboarding = Onboarding::fixture("models");
                s.onboarding.presets = vec![
                    json!({"id": "openai", "name": "OpenAI", "keys_page": "https://platform.openai.com/api-keys"}),
                    json!({"id": "anthropic", "name": "Anthropic", "keys_page": "https://console.anthropic.com/settings/keys"}),
                    json!({"id": "deepseek", "name": "DeepSeek", "keys_page": "https://platform.deepseek.com/api_keys"}),
                ];
                s.onboarding.open_model_page(ModelPage::Api);
                s.onboarding.vendor_preset = Some("openai".into());
            }),
            ("look-flow", |s| {
                s.onboarding = Onboarding::fixture("look");
                s.glass_mode = "flow".into();
            }),
            ("look-solid", |s| {
                s.onboarding = Onboarding::fixture("look");
                s.glass_mode = "solid".into();
            }),
            ("look-clay", |s| {
                s.onboarding = Onboarding::fixture("look");
                s.glass_mode = "clay".into();
            }),
            ("bot-details", |s| {
                s.onboarding = Onboarding::fixture("bot");
            }),
            ("bot-details-windows", |s| {
                s.onboarding = Onboarding::fixture("bot");
                s.onboarding.requires_full = true;
                s.onboarding.main["access"] = json!("workspace");
            }),
        ];

        let mut failures = Vec::new();
        for &(viewport_name, vw, vh) in &[
            ("desktop", 1180.0_f32, 820.0_f32),
            ("narrow-desktop", 900.0, 720.0),
            ("small-phone", 320.0, 640.0),
            ("mobile", 390.0, 844.0),
        ] {
            for lang in langs {
                genmubot_client_core::i18n::set_language(lang);
                for &(case_name, setup) in cases {
                    if viewport_name == "small-phone"
                        && !case_name.starts_with("models")
                        && !matches!(
                            case_name,
                            "look-flow"
                                | "bot-details"
                                | "bot-details-windows"
                                | "servers"
                                | "servers-offline"
                        )
                    {
                        continue;
                    }
                    let mut state = State {
                        fixture: true,
                        language: lang.into(),
                        ..State::default()
                    };
                    setup(&mut state);
                    let mut rt = Runtime::new(
                        state,
                        |s, cx| {
                            let k = crate::theme::for_state(s);
                            view(s, &k, true, cx.window_size()).unwrap()
                        },
                        (vw, vh),
                        Env::new(false, 1.0),
                    );
                    rt.frame(0.0);
                    rt.frame(0.0);
                    let elems = rt.elements();
                    if case_name == "look-flow" {
                        for (row, control) in [
                            ("appearance-glass-row", "glass-material"),
                            ("appearance-theme-row", "appearance-theme"),
                            ("appearance-glass-tint-row", "glass-tint"),
                        ] {
                            let mid = |key: &str| {
                                let [_, y, _, h] = rt.presented(key).unwrap().0;
                                y + h * 0.5
                            };
                            if (mid(row) - mid(control)).abs() > 1.0 {
                                failures.push(format!("{viewport_name}/{lang}: wrapped {row}"));
                            }
                        }
                    }
                    if rt.presented("setup-header").is_some() {
                        let title = elems
                            .iter()
                            .find(|e| e.key.as_deref() == Some("setup-form-title"))
                            .unwrap();
                        let [x, y, w, h] = title.rect;
                        let [px, py, _, ph] = rt.presented("setup-progress").unwrap().0;
                        let name = title.text.as_deref().unwrap();
                        let detail = rt.element_details("setup-form-title").unwrap();
                        if detail.displayed_text() != Some(name)
                            || x + w > px + 0.5
                            || (y + h * 0.5 - py - ph * 0.5).abs() > 1.0
                        {
                            failures.push(format!("{viewport_name}/{lang}/{case_name}: title {name} and count must fit one line"));
                        }
                    }
                    if case_name == "models" {
                        let k = crate::theme::for_state(&rt.state);
                        for name in ["Codex", "Claude Code", "Grok Build", "Antigravity"] {
                            let label = elems.iter().find(|e| e.text.as_deref() == Some(name));
                            let font = crate::theme::font(&k, 15.0, 600.0);
                            if label.is_none_or(|e| {
                                rune::text::measure(name, &[], font, None).0 > e.rect[2] + 0.5
                            }) {
                                failures.push(format!("{viewport_name}/{lang}: truncated {name}"));
                            }
                        }
                    }
                    if viewport_name == "small-phone" && case_name == "models-choice" {
                        let k = crate::theme::for_state(&rt.state);
                        for (full, short) in [
                            (tr("使用免费模型"), tr("免费")),
                            (tr("使用我的 AI 订阅"), tr("订阅")),
                            (tr("使用 API Key"), tr("API Key")),
                        ] {
                            let title = elems.iter().find(|e| {
                                e.text.as_ref().is_some_and(|t| t == &full || t == &short)
                            });
                            let Some(title) = title else {
                                failures.push(format!("{lang}: missing {full}"));
                                continue;
                            };
                            let name = title.text.as_deref().unwrap();
                            let font = crate::theme::font(&k, 14.0, 600.0);
                            if rune::text::measure(name, &[], font, None).0 > title.rect[2] + 0.5 {
                                failures.push(format!("{lang}: truncated {name}"));
                            }
                        }
                    }
                    let card = elems
                        .iter()
                        .find(|e| e.key.as_deref() == Some("onboarding-card"))
                        .map(|e| e.rect);
                    let Some(card) = card else {
                        continue;
                    };
                    let card_left = card[0];
                    let card_right = card[0] + card[2];
                    let card_top = card[1];
                    let card_bottom = card[1] + card[3];
                    if card_left < -1.0 || card_right > vw + 1.0 {
                        failures.push(format!(
                            "{viewport_name}/{lang}/{case_name}: card {card:?} overflows viewport {vw}x{vh}"
                        ));
                    }
                    for e in &elems {
                        let key = e.key.as_deref().unwrap_or("");
                        if matches!(
                            key,
                            "onboarding-viewport"
                                | "onboarding-card"
                                | "page"
                                | "aurora"
                                | "aurora-0"
                                | "aurora-1"
                                | "scroll-bar"
                                | "press-strip"
                                | "press-hover"
                                | "thumb-slot"
                                | "thumb"
                        ) {
                            continue;
                        }
                        let r = e.rect;
                        if r[2] <= 0.0 || r[3] <= 0.0 {
                            continue;
                        }
                        // Only check elements vertically overlapping the card (skip viewport/scroll wrappers and header above card).
                        if r[1] + r[3] <= card_top + 1.0 || r[1] >= card_bottom - 1.0 {
                            continue;
                        }
                        if r[2] >= vw - 1.0 {
                            continue;
                        }
                        let desc = if !key.is_empty() {
                            key.to_owned()
                        } else if let Some(t) = e.text.as_deref() {
                            format!("text({t:?})")
                        } else {
                            continue;
                        };
                        if r[0] < card_left + 12.0 || r[0] + r[2] > card_right - 12.0 {
                            failures.push(format!(
                                "{viewport_name}/{lang}/{case_name}: {desc} {r:?} overflows inner card [{:.1}..{:.1}]",
                                card_left + 12.0,
                                card_right - 12.0,
                            ));
                        }
                    }
                }
            }
        }
        genmubot_client_core::i18n::set_language("zh");
        assert!(
            failures.is_empty(),
            "Found {} onboarding overflow(s):\n{}",
            failures.len(),
            failures.into_iter().take(40).collect::<Vec<_>>().join("\n")
        );
    }
}
