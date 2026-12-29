use super::*;
use crate::composition::{self, Conversation, Mentions, ReplyFrom};
fn connected() -> (State, mpsc::Receiver<Command>, mpsc::Sender<Event>) {
    let (mut state, receive, events) = super::tests::connected();
    state.fixture = false;
    (state, receive, events)
}

#[test]
fn explicit_vault_input_stays_out_of_drafts_and_model_requests() {
    let (mut state, _, _) = connected();
    state.selected = Some("alpha".into());
    state.bots = vec![json!({"id":"alpha","provider":"codex"})];
    state.composer = TextEdit::new("还没发送的草稿");
    let private = "synthetic-private-value";
    let command = format!("存入保险箱 密码：{private}");
    assert!(composition::capture_vault_entry(&mut state, &command));
    assert_eq!(state.composer.text, "还没发送的草稿");
    assert_eq!(
        state.panel.as_deref(),
        Some(crate::view::vault::PERSONAL_PAGE)
    );
    assert!(!saved(&state).to_string().contains(private));
    assert!(
        !state
            .actions
            .iter()
            .any(|action| matches!(action, Action::Send { .. }))
    );
    assert!(composition::vault_command("密码：不要在普通聊天里发送").is_none());

    state.boot["team"] = json!({"admin":false,"user":"member"});
    state.bots[0]["team"] = json!({"role":"member"});
    state.composer = TextEdit::new(&command);
    state.actions.clear();
    state.queue_send();
    assert!(!saved(&state).to_string().contains(private));
    assert!(state.actions.is_empty());
    assert!(state.error.is_some());
}

#[test]
fn protected_chat_paste_and_queued_send_use_the_current_vault_scope() {
    use crate::view::vault;

    let (mut state, _, _) = connected();
    state.selected = Some("alpha".into());
    state.bots = vec![json!({"id":"alpha","provider":"codex"})];
    state.boot["team"] = json!({"user":"member","me":"member","admin":false});
    state.composer = TextEdit::new("keep this ordinary draft");
    let key =
        "-----BEGIN OPENSSH PRIVATE KEY-----\nZml4dHVyZQ==\n-----END OPENSSH PRIVATE KEY-----";
    assert!(composition::capture_vault_entry(&mut state, key));
    assert_eq!(state.panel.as_deref(), Some(vault::PERSONAL_PAGE));
    assert_eq!(state.composer.text, "keep this ordinary draft");
    let secret = &state.edits["company-vault-value"];
    assert!(secret.is_secure());
    assert_eq!(secret.text, key);
    assert!(!saved(&state).to_string().contains("Zml4dHVyZQ=="));

    state.bots[0]["team"] = json!({"role":"member"});
    vault::discard_personal(&mut state);
    state.panel = None;
    state.actions.clear();
    assert!(composition::capture_vault_entry(&mut state, key));
    assert!(state.panel.is_none());
    assert!(state.error.is_some());
    assert!(!state.edits.contains_key("company-vault-value"));
    state.composer = TextEdit::new(format!("Use this in production: {key}"));
    state.queue_send();
    assert!(state.composer.text.is_empty());
    assert!(!saved(&state).to_string().contains("Zml4dHVyZQ=="));
    assert!(
        !state
            .actions
            .iter()
            .any(|action| matches!(action, Action::Send { .. }))
    );
}

#[test]
fn phone_dictation_saves_the_original_draft_after_switching_chats() {
    let (mut state, receive, _) = connected();
    state.select_thread(Some("origin".into()));
    state.composer = TextEdit::new("已有草稿");
    state.pending_dictation = Some((11, state.composition_scope().unwrap()));

    state.select_thread(Some("other".into()));
    state.select_bot("beta".into());
    state.composer = TextEdit::new("新草稿");
    state.composer.set_selection(0, "新".len());
    state
        .composer
        .ime(&rune::Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
    let current = state.composer.clone();
    state.bridge.as_mut().unwrap().preferences_loaded = true;

    assert!(apply_dictation(
        &mut state,
        11,
        &json!({"text":" 录音结果 "}),
        Some(0)
    ));
    assert_eq!(state.composer, current);
    poll(&mut state, 0.0, &mut Tx::default());
    assert!(receive.try_iter().any(|command| matches!(
        command, Command::Preferences { session: 0, value }
            if value["drafts"]["alpha#origin"] == "已有草稿 录音结果"
                && value["drafts"]["beta"] == "新草稿"
    )));
    state.select_bot_in("alpha".into(), Some("origin".into()));
    assert_eq!(state.composer.text, "已有草稿 录音结果");
}

#[test]
fn phone_dictation_preserves_active_ime_and_ignores_retired_tickets() {
    let (mut state, receive, events) = connected();
    let begin = |state: &mut State, ticket| {
        state.pending_dictation = Some((ticket, state.composition_scope().unwrap()));
    };
    begin(&mut state, 11);
    let answer = json!({"text":"语音"});
    state.dispatch(Action::AccountSignOut);
    poll(&mut state, 0.0, &mut Tx::default());
    assert!(!apply_dictation(&mut state, 11, &answer, Some(0)));
    assert!(receive.try_iter().any(|command| matches!(
        command,
        Command::Mutation {
            action: Action::AccountSignOut,
            ..
        }
    )));
    assert!(state.pending_dictation.is_none());
    assert!(state.composer.text.is_empty());

    begin(&mut state, 12);
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    events
        .send(Event::Status {
            ready: true,
            message: "connected".into(),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    begin(&mut state, 13);
    assert!(!apply_dictation(&mut state, 12, &answer, Some(1)));
    assert_eq!(state.pending_dictation.as_ref().unwrap().0, 13);
    reset_for_workbench_switch(&mut state);
    state.selected = Some("alpha".into());
    assert!(!apply_dictation(&mut state, 13, &answer, Some(1)));

    begin(&mut state, 14);
    state.composer = TextEdit::new("你好");
    state.composer.set_selection(0, "你".len());
    state
        .composer
        .ime(&rune::Ime::Preedit("hao".into(), Some((0, 3)), Vec::new()));
    assert!(apply_dictation(&mut state, 14, &answer, Some(1)));
    assert_eq!(state.composer.text, "你好 语音");
    assert_eq!(
        (state.composer.anchor, state.composer.focus),
        (0, "你".len())
    );
    assert_eq!(state.composer.preedit(), Some(("hao", Some((0, 3)))));

    // Through the queue, as the phone's shell answers: the words need the backend they were for.
    for current in [false, true] {
        let (mut state, _receive, _events) = connected();
        if current {
            let server =
                genmubot_client_core::Server::with_transport(Arc::new(super::tests::StubTransport));
            let control = &state.bridge.as_ref().unwrap().control;
            control.install(Arc::new(server)).unwrap();
        }
        begin(&mut state, 15);
        let answer = answer.clone();
        state.dispatch(Action::Dictated { ticket: 15, answer });
        poll(&mut state, 0.0, &mut Tx::default());
        assert!(state.pending_dictation.is_none());
        assert_eq!(state.composer.text, if current { "语音" } else { "" });
    }
}

#[test]
fn owned_team_change_clears_cross_company_runtime_state() {
    let (mut state, _receive, _events) = connected();
    state.providers_computer = Some("node-company-a".into());
    state.plan_mode.insert("bot-a".into(), true);
    state.opening.insert("doc/company-a.md".into());
    state.panel_cache.insert(
        "/team/directory".into(),
        json!({"company": "company-a", "people": [{"user": "alice"}]}),
    );
    state.threads.push(json!({"id": "t1"}));

    reset_for_workbench_switch(&mut state);

    assert!(state.providers_computer.is_none());
    assert!(state.plan_mode.is_empty());
    assert!(state.opening.is_empty());
    assert!(state.pages.is_empty());
    assert!(state.panel_cache.is_empty());
    assert!(state.threads.is_empty());
}

#[test]
fn model_choices_survive_a_busy_operation_without_relaxing_the_profile_write_guard() {
    let (mut state, receive, events) = connected();
    state.dispatch(Action::SaveBot {
        id: "alpha".into(),
        body: json!({"name":"holding normal operation"}),
    });
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation {
        operation: first,
        session,
        action: Action::SaveBot { .. },
        ..
    } = receive.try_recv().unwrap()
    else {
        panic!("the ordinary write must reserve its normal UI slot")
    };
    assert_eq!(session, 0);
    assert!(state.busy);
    let choices = [
        json!({"model":"next","vendor":null,"effort":null,"speed":null}),
        json!({"effort":"high"}),
        json!({"speed":"fast"}),
    ];
    for body in &choices {
        state.dispatch(Action::ChooseModel {
            id: "alpha".into(),
            body: body.clone(),
        });
    }
    state.dispatch(Action::SaveBot {
        id: "alpha".into(),
        body: json!({"access":"full","confirm_full":true}),
    });
    poll(&mut state, 0.0, &mut Tx::default());
    let mut operations = vec![first];
    for expected in choices {
        let Command::Mutation {
            operation,
            session,
            action: Action::ChooseModel { id, body },
            ..
        } = receive.try_recv().unwrap()
        else {
            panic!("explicit model choices must not disappear behind an outstanding operation")
        };
        assert_eq!(session, 0);
        assert_eq!(id, "alpha");
        assert_eq!(body, expected);
        assert!(!operations.contains(&operation));
        operations.push(operation);
    }
    assert!(
        receive.try_recv().is_err(),
        "ordinary profile writes keep their busy guard"
    );
    events
        .send(Event::Finished {
            operation: first,
            reply: Ok(()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert!(
        !state.busy,
        "outstanding model receipts do not reserve the normal UI slot"
    );
    assert_eq!(state.bridge.as_ref().unwrap().pending_operations.len(), 3);
    for operation in operations.into_iter().skip(1) {
        events
            .send(Event::Finished {
                operation,
                reply: Ok(()),
            })
            .unwrap();
    }
    poll(&mut state, 0.0, &mut Tx::default());
    assert!(state.bridge.as_ref().unwrap().pending_operations.is_empty());
}

#[test]
fn a_model_choice_cannot_cross_a_backend_session_or_replay_after_failure() {
    let (mut state, receive, events) = connected();
    state.dispatch(Action::ChooseModel {
        id: "alpha".into(),
        body: json!({"effort":"high"}),
    });
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    events
        .send(Event::Status {
            ready: true,
            message: "connected".into(),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert!(
        receive
            .try_iter()
            .all(|command| !matches!(command, Command::Mutation { .. }))
    );
    assert!(
        state
            .error
            .as_ref()
            .is_some_and(|error| error.contains("手动重试"))
    );

    state.dispatch(Action::ChooseModel {
        id: "alpha".into(),
        body: json!({"effort":"low"}),
    });
    poll(&mut state, 0.0, &mut Tx::default());
    let operation = receive
        .try_iter()
        .find_map(|command| match command {
            Command::Mutation {
                operation,
                action: Action::ChooseModel { .. },
                ..
            } => Some(operation),
            _ => None,
        })
        .unwrap();
    events
        .send(Event::Finished {
            operation,
            reply: Err("fixture model selection failed".into()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert_eq!(
        state.error.as_deref(),
        Some("fixture model selection failed")
    );
    assert!(
        receive
            .try_iter()
            .all(|command| !matches!(command, Command::Mutation { .. }))
    );
}

#[test]
fn a_tab_model_pick_waits_for_the_bots_source_to_be_confirmed() {
    let (mut state, commands, events) = connected();
    state.dispatch(Action::ChooseModel {
        id: "alpha".into(),
        body: json!({"provider":"claude","model":null}),
    });
    let tab = || Action::ChooseTabModel {
        id: "alpha".into(),
        thread: "same-tab".into(),
        body: json!({"model":null}),
    };
    state.dispatch(tab());
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation {
        operation,
        action: Action::ChooseModel { .. },
        ..
    } = commands.try_recv().unwrap()
    else {
        panic!("a model source change must still be submitted");
    };
    assert!(
        commands.try_recv().is_err(),
        "a tab pick from the old catalogue must not reach the new source"
    );
    events
        .send(Event::Finished {
            operation,
            reply: Ok(()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert_eq!(
        state.send_model_status("alpha", "same-tab"),
        Some(ModelChangeStatus::Failed)
    );
    assert_eq!(state.send_model_status("alpha", "a-different-tab"), None);
    state.dispatch(tab());
    poll(&mut state, 0.0, &mut Tx::default());
    assert!(
        matches!(commands.try_recv().unwrap(), Command::Mutation { action: Action::ChooseTabModel { thread, .. }, .. } if thread == "same-tab")
    );
}

#[test]
fn an_old_tabs_model_error_does_not_follow_the_composer() {
    let (mut state, commands, events) = connected();
    state.thread = Some("old-tab".into());
    state.dispatch(Action::ChooseTabModel {
        id: "alpha".into(),
        thread: "old-tab".into(),
        body: json!({"model":"chosen"}),
    });
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation { operation, .. } = commands.try_recv().unwrap() else {
        panic!("a model mutation must be pending");
    };
    state.thread = Some("new-tab".into());
    events
        .send(Event::Finished {
            operation,
            reply: Err("old tab's model failed".into()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert_eq!(
        state.send_model_status("alpha", "old-tab"),
        Some(ModelChangeStatus::Failed)
    );
    assert_eq!(state.conversation_model_status(), None);
    assert!(state.error.is_none());
}

#[test]
fn old_model_receipts_do_not_replace_a_new_sessions_error_or_send_attempt() {
    let (mut state, receive, events) = connected();
    state.dispatch(Action::ChooseModel {
        id: "alpha".into(),
        body: json!({"provider":"claude","model":null}),
    });
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation { operation, .. } = receive.try_recv().unwrap() else {
        panic!("model mutation expected")
    };
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    state.error = Some("new session status".into());
    state.bridge.as_mut().unwrap().attempts.insert(
        "alpha".into(),
        ("new signature".into(), "new attempt".into()),
    );
    events
        .send(Event::Ui(UiApply::state(|s| {
            apply_bot_saved(
                s,
                0,
                "alpha".into(),
                json!({"id":"alpha","provider":"claude"}),
                false,
            )
        })))
        .unwrap();
    events
        .send(Event::Finished {
            operation,
            reply: Err("old session failure".into()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert_eq!(state.error.as_deref(), Some("new session status"));
    assert_eq!(
        state.bridge.as_ref().unwrap().attempts["alpha"].1,
        "new attempt"
    );
}

#[test]
fn question_secrets_end_with_their_question_chat_or_backend_but_other_drafts_survive() {
    let (mut state, _, _) = connected();
    let secret_key = "secret-question-hash";
    let pending = json!({"id":1,"role":"question","action":{"id":"question","payload_hash":"hash","status":"pending","request":{"body":{"questions":[{"secret":true}]}}}});
    state
        .edits
        .insert("ordinary-note".into(), TextEdit::new("keep note"));
    state
        .edits
        .insert(secret_key.into(), TextEdit::new("synthetic-only").secure());
    state.replace_messages(vec![pending.clone()]);
    assert!(state.edits.contains_key(secret_key));
    for status in ["answered", "cancelled", "expired"] {
        state
            .edits
            .insert(secret_key.into(), TextEdit::new("synthetic-only").secure());
        let mut terminal = pending.clone();
        terminal["action"]["status"] = json!(status);
        state.replace_messages(vec![terminal]);
        assert!(!state.edits.contains_key(secret_key));
    }
    state
        .edits
        .insert(secret_key.into(), TextEdit::new("synthetic-only").secure());
    let mut replaced = pending.clone();
    replaced["action"]["payload_hash"] = json!("new-hash");
    state.replace_messages(vec![replaced]);
    assert!(!state.edits.contains_key(secret_key));
    state
        .edits
        .insert(secret_key.into(), TextEdit::new("synthetic-only").secure());
    state.select_bot("beta".into());
    assert!(!state.edits.contains_key(secret_key));
    state
        .edits
        .insert(secret_key.into(), TextEdit::new("synthetic-only").secure());
    state.select_thread(Some("tab".into()));
    assert!(!state.edits.contains_key(secret_key));
    state
        .edits
        .insert(secret_key.into(), TextEdit::new("synthetic-only").secure());
    apply(&mut state, Event::SessionReset, &mut Tx::default());
    assert!(!state.edits.contains_key(secret_key));
    assert_eq!(state.edits["ordinary-note"].text, "keep note");
    assert!(!saved(&state).to_string().contains("synthetic-only"));
}

#[test]
fn an_old_model_catalogue_receipt_cannot_replace_the_new_node_read() {
    let (mut state, _, _) = connected();
    let path = "/providers?computer=studio".to_owned();
    let first = |state: &State| {
        let Action::Scoped { action, .. } = state.actions.last().unwrap() else {
            panic!("model read must be scoped");
        };
        let Action::ReadChatModels { read, .. } = action.as_ref() else {
            panic!("expected model read");
        };
        *read
    };
    state.read_chat_models(path.clone(), true);
    let old = first(&state);
    state.chat_model_reads.remove(&path);
    state.read_chat_models(path.clone(), true);
    let new = first(&state);
    let session = state.backend_session.unwrap();
    let reply = |read, payload| {
        let path = path.clone();
        Event::Ui(UiApply::state(move |s| {
            apply_chat_models(s, session, path, read, Ok(payload))
        }))
    };
    let previous = reply(old, json!({"models":["outdated-model"]}));
    let current = reply(new, json!({"models":["current-model"]}));
    let mut tx = Tx::default();
    assert!(!apply(&mut state, previous, &mut tx));
    assert!(apply(&mut state, current, &mut tx));
    assert_eq!(state.panel_cache[&path]["models"], json!(["current-model"]));
}

#[test]
fn a_sync_receipt_names_its_target_until_the_source_changes() {
    let (mut state, _, _) = connected();
    let saved = |operation: &str, computer: Option<&str>| {
        let op = operation.to_owned();
        let comp = computer.map(str::to_owned);
        Event::Ui(UiApply::state(move |s| {
            apply_provider_saved_with_notice(s, 0, "openai".into(), op, false, false, comp, None)
        }))
    };
    let mut tx = Tx::default();
    let saved_on = crate::model::providers_on(Some("studio"));
    let preview = crate::model::providers_preview_path(&saved_on, 0);
    state
        .panel_cache
        .insert(saved_on.clone(), json!({"vendors":[]}));
    state
        .panel_cache
        .insert(preview.clone(), json!({"vendors":[]}));
    state
        .panel_cache
        .insert("/providers".into(), json!({"company":true}));
    apply(&mut state, saved("sync-key", Some("studio")), &mut tx);
    assert!(!state.panel_cache.contains_key(&saved_on));
    assert!(!state.panel_cache.contains_key(&preview));
    assert_eq!(state.panel_cache["/providers"]["company"], true);
    assert_eq!(state.edits["vendor-sync-done-openai"].text, "studio");
    apply(&mut state, saved("vendor-save", None), &mut tx);
    assert!(!state.edits.contains_key("vendor-sync-done-openai"));
}

#[test]
fn another_installation_is_reported_only_on_the_affected_computer() {
    let (mut state, _, _) = connected();
    let receipt = |session, computer: Option<&str>| {
        let comp = computer.map(str::to_owned);
        Event::Ui(UiApply::state(move |s| {
            apply_provider_saved_with_notice(
                s,
                session,
                "claude".into(),
                "uninstall".into(),
                true,
                false,
                comp,
                None,
            )
        }))
    };
    let mut tx = Tx::default();
    state.notice = None;
    assert!(!apply(&mut state, receipt(9, None), &mut tx));
    apply(&mut state, receipt(0, Some("other")), &mut tx);
    assert!(state.notice.is_none());
    apply(&mut state, receipt(0, None), &mut tx);
    assert!(state.notice.is_some());
}

#[test]
fn an_old_provider_code_receipt_cannot_clear_a_new_sessions_input() {
    let (mut state, _, _) = connected();
    let key = "provider-code-codex";
    state
        .edits
        .insert(key.into(), TextEdit::new("synthetic-input").secure());
    assert!(!apply(
        &mut state,
        Event::Ui(UiApply::state(|s| {
            apply_provider_saved_with_notice(
                s,
                9,
                "codex".into(),
                "code".into(),
                false,
                false,
                None,
                Some("old-job".into()),
            )
        })),
        &mut Tx::default()
    ));
    assert_eq!(state.edits[key].text, "synthetic-input");
    apply(
        &mut state,
        Event::Ui(UiApply::state(|s| {
            apply_provider_saved_with_notice(
                s,
                0,
                "codex".into(),
                "code".into(),
                false,
                false,
                None,
                None,
            )
        })),
        &mut Tx::default(),
    );
    assert_eq!(state.edits[key].text, "synthetic-input");
}
fn mentions() -> Mentions {
    Mentions::from_value(&json!({"plugins":["github"],"widgets":[{"id":"island","name":"日历"}]}))
        .unwrap()
}
fn chat_body(content: &str) -> Value {
    json!({"entries":[{"id":1,"task_id":"t","kind":"user_message","content":content,"origin":"user","task":{"status":"failed"},"mentions":{"widgets":[{"id":"island","name":"日历"}]}}],"tasks":[{"id":"t","status":"failed"}],"threads":[],"actions":[],"reactions":[]})
}
fn chat(content: &str) -> Event {
    Event::ChatPrepared {
        view: 0,
        bot: "alpha".into(),
        thread: None,
        prepared: prepared_fixture(chat_body(content)),
    }
}

#[test]
fn widget_ack_opens_the_target_main_chat_without_consuming_either_draft() {
    let (mut state, receive, events) = connected();
    state.bots = vec![json!({"id":"alpha"}), json!({"id":"beta","main":true})];
    state.thread = Some("tab".into());
    state.composer = TextEdit::new("alpha's unsent message");
    state
        .drafts
        .insert("beta".into(), "beta's unsent message".into());
    state
        .draft_attachments
        .insert("beta".into(), vec![json!({"id":"file"})]);
    let target = Conversation::new("beta", None);
    state
        .composition
        .set_mentions(target.clone(), Some(mentions()))
        .unwrap();
    let scope = composition::Scope::new(0, "beta", None);
    let snapshot = composition::SendSnapshot::capture(
        scope.clone(),
        "widget prompt",
        &[],
        Default::default(),
        Default::default(),
    )
    .unwrap();
    state.actions.push(Action::Send {
        origin: SendOrigin::Widget,
        session: 0,
        bot: "beta".into(),
        thread: None,
        key: "widget:beta:create".into(),
        sent: snapshot.original_text.clone(),
        attachment_ids: vec![],
        snapshot,
    });
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Send {
        origin: SendOrigin::Widget,
        operation,
        key,
        body,
        ..
    } = receive.try_recv().unwrap()
    else {
        panic!("expected widget send")
    };
    let request_id = body["request_id"].as_str().unwrap();
    assert!(!request_id.is_empty());
    assert_eq!(
        body,
        json!({"content":"widget prompt","attachment_ids":[],"request_id":request_id})
    );
    assert!(!apply(
        &mut state,
        Event::WidgetSent {
            key: key.clone(),
            scope: composition::Scope::new(9, "beta", None),
            task_id: None,
        },
        &mut Tx::default(),
    ));
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    events
        .send(Event::WidgetSent {
            key,
            scope,
            task_id: None,
        })
        .unwrap();
    events
        .send(Event::Finished {
            operation,
            reply: Ok(()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert_eq!(state.selected.as_deref(), Some("beta"));
    assert!(state.thread.is_none());
    assert_eq!(state.composer.text, "beta's unsent message");
    assert_eq!(state.drafts["alpha#tab"], "alpha's unsent message");
    assert_eq!(state.draft_attachments["beta"], vec![json!({"id":"file"})]);
    assert_eq!(
        state.composition.references(&target).mentions,
        Some(mentions())
    );
}

#[test]
fn widget_drops_adapt_to_the_connected_server_without_losing_the_local_quote() {
    for supported in [true, false] {
        let (mut state, receive, _) = connected();
        state.boot["node_capabilities"] = json!({"widget_cards":supported});
        state.composer = TextEdit::new("Read this");
        let raw = json!({"entry":0,"from":"island","name":"GitHub",
            "text":"- [Plan](https://github.com/example/team/pull/27)",
            "card":{"kind":"team-github","title":"Plan","meta":"example/team #27","target":"https://github.com/example/team/pull/27"}
        });
        let quote = composition::MessageReply::from_value(&raw).unwrap();
        state
            .composition
            .set_reply(Conversation::new("alpha", None), Some(quote))
            .unwrap();
        state.queue_send();
        poll(&mut state, 0.0, &mut Tx::default());
        let Command::Send { body, snapshot, .. } = receive.try_recv().unwrap() else {
            panic!("expected a send");
        };
        assert_eq!(body["reply"]["text"], raw["text"]);
        assert_eq!(body["reply"].get("card").is_some(), supported);
        assert_eq!(snapshot.payload()["reply"], raw);
    }
}

#[test]
fn a_message_tells_its_time_zone_only_to_a_host_that_takes_one() {
    for supported in [true, false] {
        let (mut state, receive, _) = connected();
        state.boot["node_capabilities"] = json!({"time_zones":supported});
        state.composer = TextEdit::new("Every morning at nine");
        state.queue_send();
        poll(&mut state, 0.0, &mut Tx::default());
        let Command::Send { body, .. } = receive.try_recv().unwrap() else {
            panic!("expected a send");
        };
        let zone = crate::capabilities::device_zone().filter(|_| supported);
        assert_eq!(body.get("time_zone").cloned(), zone.map(Value::from));
    }
}

#[test]
fn multiple_widget_sources_survive_sending_and_retry_across_api_3_nodes() {
    let full = json!({"entry":0, "from":"island", "name":"GitHub", "text":"Change A",
        "card":{"kind":"github","title":"A","meta":"","target":""},
        "sources":[{"name":"Calendar","text":"Deadline B",
            "card":{"kind":"calendar","title":"B","meta":"","target":""}}]});
    let plain = json!({"entry":0,"from":"selection","name":"GitHub · Calendar","text":"Change A\n\nDeadline B"});
    for supported in [false, true] {
        let (mut state, receive, _) = connected();
        state.boot["node_capabilities"] = json!({"widget_cards":true,"widget_sources":supported});
        state.composer = TextEdit::new("Compare");
        let quote = composition::MessageReply::from_value(&full).unwrap();
        state
            .composition
            .set_reply(Conversation::new("alpha", None), Some(quote))
            .unwrap();
        state.queue_send();
        poll(&mut state, 0.0, &mut Tx::default());
        let Command::Send { body, snapshot, .. } = receive.try_recv().unwrap() else {
            panic!("expected a send");
        };
        let expected = if supported { &full } else { &plain };
        assert_eq!(&body["reply"], expected);
        assert_eq!(snapshot.payload()["reply"], full);
        let mut entry = json!({"id":11,"kind":"user_message","content":"Compare","reply":plain});
        if supported {
            entry["widget_reply"] = full.clone();
        }
        let retry = composition::SendSnapshot::retry(snapshot.scope.clone(), &entry).unwrap();
        assert_eq!(&retry.payload()["reply"], expected);
    }
}

#[test]
fn send_receipts_preserve_the_next_selection_and_ime_composition() {
    for (sent, draft, next, at) in [
        ("Done", "Reply", "Reply", 2),
        ("Done", "DoneReply", "Reply", 2),
        ("Done", "DoneDone", "Done", 2),
        ("Done", "Done", "", 0),
        ("", "  Reply", "  Reply", 2),
    ] {
        let (mut state, _, _) = connected();
        let key = state.draft_key();
        let scope = state.composition_scope().unwrap();
        let files: Vec<String> = sent.is_empty().then(|| "file".into()).into_iter().collect();
        let snapshot = state.composition.capture(scope, sent, &files).unwrap();
        state.composer = TextEdit::new(draft);
        let cursor = draft.len() - next.len() + at;
        state.composer.set_selection(cursor, cursor);
        state
            .composer
            .ime(&rune::Ime::Preedit("ni".into(), Some((0, 2)), vec![]));
        apply_sent(&mut state, key, sent.into(), files, snapshot);
        assert_eq!(state.composer.text, next);
        assert_eq!(state.composer.range(), (at, at));
        assert_eq!(state.composer.preedit(), Some(("ni", Some((0, 2)))));
        state.composer.ime(&rune::Ime::Commit("你".into()));
        assert_eq!(
            state.composer.text,
            format!("{}你{}", &next[..at], &next[at..])
        );
    }
}

#[test]
fn click_snapshot_sends_the_original_refs_after_switching_bots_and_only_success_clears_them() {
    let (mut state, receive, events) = connected();
    state.composer = TextEdit::new(" 原文 ");
    state.set_mentions(Some(mentions()));
    state.queue_reply(9, ReplyFrom::Bot, "**引文**", None);
    state.queue_send();
    state.select_bot("beta".into());
    state.set_mentions(None);
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Send {
        bot,
        key,
        sent,
        body,
        snapshot,
        operation,
        ..
    } = receive.recv().unwrap()
    else {
        panic!("send expected");
    };
    assert_eq!(bot, "alpha");
    assert_eq!(body["content"], "原文");
    assert_eq!(body["reply"]["text"], "引文");
    assert_eq!(body["mentions"], mentions().value());
    state
        .composition
        .set_mentions(Conversation::new("alpha", None), Some(mentions()))
        .unwrap();
    events
        .send(Event::Sent {
            task_id: None,
            key,
            sent,
            attachment_ids: vec![],
            snapshot: Box::new(snapshot),
        })
        .unwrap();
    events
        .send(Event::Finished {
            operation,
            reply: Ok(()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    let refs = state
        .composition
        .references(&Conversation::new("alpha", None));
    assert!(refs.reply.is_none());
    assert_eq!(refs.mentions, Some(mentions()));
}
#[test]
fn captured_retry_keeps_original_entry_target_and_widget_recovery_after_tab_switch() {
    let (mut state, receive, _) = connected();
    apply(&mut state, chat("原提问"), &mut Tx::default());
    state.dispatch(Action::Retry("t".into()));
    state.select_bot("beta".into());
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation {
        action: Action::RetrySnapshot(snapshot),
        ..
    } = receive.recv().unwrap()
    else {
        panic!("captured retry expected");
    };
    assert_eq!(snapshot.scope.conversation.bot, "alpha");
    assert_eq!(snapshot.payload()["content"], "原提问");
    assert_eq!(snapshot.payload()["retry_of"], "t");
    assert_eq!(snapshot.source_entry, Some(1));
}
#[test]
fn a_retry_takes_the_old_turn_s_place_and_a_failed_resend_keeps_its_words() {
    let turn = |status: &str| {
        let mut body = chat_body("原提问");
        body["entries"][0]["mentions"].take();
        body["entries"][0]["task"]["status"] = status.into();
        body["tasks"][0]["status"] = status.into();
        Event::ChatPrepared {
            view: 0,
            bot: "alpha".into(),
            thread: None,
            prepared: prepared_fixture(body),
        }
    };
    let (mut state, receive, _) = connected();
    apply(&mut state, turn("interrupted"), &mut Tx::default());
    state.dispatch(Action::Retry("t".into()));
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation {
        action: Action::RetrySnapshot(snapshot),
        ..
    } = receive.recv().unwrap()
    else {
        panic!("captured retry expected");
    };
    // Cut off: the server hides the turn as it takes the message, and its session goes on.
    assert_eq!(snapshot.replaces, None);
    assert_eq!(snapshot.payload()["retry_of"], "t");
    let (mut state, receive, _) = connected();
    apply(&mut state, turn("completed"), &mut Tx::default());
    state.dispatch(Action::Retry("t".into()));
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation {
        action: Action::RetrySnapshot(snapshot),
        ..
    } = receive.recv().unwrap()
    else {
        panic!("captured retry expected");
    };
    assert_eq!(snapshot.replaces.as_deref(), Some("t"));
    assert!(snapshot.payload().get("replaces").is_none());
    assert!(snapshot.payload().get("retry_of").is_none());
    state.composer = TextEdit::new("");
    apply(
        &mut state,
        Event::Unsent {
            scope: snapshot.scope.clone(),
            text: snapshot.original_text.clone(),
            references: snapshot.references.clone(),
        },
        &mut Tx::default(),
    );
    assert_eq!(state.composer.text, "原提问");
}
#[test]
fn a_failed_resend_after_switching_away_keeps_its_words_in_that_conversation() {
    let (mut state, receive, _) = connected();
    apply(&mut state, chat("原提问"), &mut Tx::default());
    state.dispatch(Action::Retry("t".into()));
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation {
        action: Action::RetrySnapshot(snapshot),
        ..
    } = receive.recv().unwrap()
    else {
        panic!("captured retry expected");
    };
    let key = state.draft_key();
    state.thread = Some("other".into());
    apply(
        &mut state,
        Event::Unsent {
            scope: snapshot.scope.clone(),
            text: snapshot.original_text.clone(),
            references: snapshot.references.clone(),
        },
        &mut Tx::default(),
    );
    assert_eq!(state.drafts.get(&key).map(String::as_str), Some("原提问"));
    // Its references wait in that conversation too.
    assert!(snapshot.references.mentions.is_some());
    assert_eq!(
        state.composition.references(&snapshot.scope.conversation),
        snapshot.references
    );
}
#[test]
fn click_time_reaction_is_rejected_after_backend_restart_before_poll() {
    let (mut state, receive, events) = connected();
    state.queue_reaction(1, "👍", "看见的文字");
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    events
        .send(Event::Status {
            ready: true,
            message: "new".into(),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert!(
        receive
            .try_iter()
            .all(|command| !matches!(command, Command::Mutation { .. }))
    );
    assert!(state.error.as_deref().unwrap().contains("手动重试"));
}
#[test]
fn key_revision_changes_only_when_row_ids_or_order_change() {
    let (mut state, _, _) = connected();
    state.replace_messages(vec![json!({"id":1,"text":"a"}), json!({"id":2,"text":"b"})]);
    let revision = state.message_keys_revision;
    state.replace_messages(vec![
        json!({"id":1,"text":"stream update","entry":1}),
        json!({"id":2,"text":"b","reactions":["👍"]}),
    ]);
    assert_eq!(state.message_keys_revision, revision);
    state.replace_messages(vec![json!({"id":2}), json!({"id":1})]);
    assert_eq!(state.message_keys_revision, revision + 1);
    state.select_thread(Some("new-tab".into()));
    assert_eq!(state.message_keys_revision, revision + 2);
    state.clear_messages();
    assert_eq!(state.message_keys_revision, revision + 2);
}
#[test]
fn message_metadata_has_numeric_targets_and_reaction_only_updates_remain_visible() {
    let (mut state, _, _) = connected();
    let mut body = chat_body("文字");
    body["entries"].as_array_mut().unwrap().push(json!({"id":2,"task_id":"t","kind":"task_event","task":{"status":"completed"},"event":{"kind":"output","data":{"type":"assistant","message":{"content":[{"type":"text","text":"回答"}]}}}}));
    let event = Event::ChatPrepared {
        view: 0,
        bot: "alpha".into(),
        thread: None,
        prepared: prepared_fixture(body),
    };
    apply(&mut state, event, &mut Tx::default());
    assert!(state.messages.iter().any(
        |message| message["entry"] == 1 && message["mentions"]["widgets"][0]["id"] == "island"
    ));
    let revision = state.message_keys_revision;
    let mut changed_body = chat_body("文字");
    changed_body["reactions"] =
        json!([{"entry":1,"who":"user","emoji":"👍","secret":"not copied"}]);
    let changed = Event::ChatPrepared {
        view: 0,
        bot: "alpha".into(),
        thread: None,
        prepared: prepared_fixture(changed_body),
    };
    assert!(apply(&mut state, changed, &mut Tx::default()));
    assert_eq!(
        state.reactions,
        vec![json!({"entry":1,"who":"user","emoji":"👍"})]
    );
    assert!(state.message_keys_revision >= revision);
}
#[test]
fn references_never_enter_preferences_and_other_thread_quotes_survive() {
    let (mut state, _, _) = connected();
    state.composer = TextEdit::new("应保存的文本");
    state.queue_reply(9, ReplyFrom::Bot, "reference-only-secret", None);
    state.set_mentions(Some(mentions()));
    let prefs = saved(&state);
    assert_eq!(prefs["drafts"]["alpha"], "应保存的文本");
    assert!(!prefs.to_string().contains("reference-only-secret"));
    assert!(prefs.get("mentions").is_none());
    assert!(prefs.get("replies").is_none());
    state.select_thread(Some("different".into()));
    assert_eq!(
        state.selected_references(),
        composition::References::default()
    );
    state.select_thread(None);
    assert!(state.selected_references().reply.is_some());
}

#[test]
fn selection_action_sends_only_its_quote_even_while_the_target_chat_loads() {
    let (mut state, receive, events) = connected();
    state.bots = vec![
        json!({"id": "alpha", "name": "Alpha", "used": 1}),
        json!({"id": "beta", "name": "Beta", "used": 5}),
        json!({"id": "room", "name": "Room", "provider": "room", "used": 9}),
    ];
    state.drafts.insert("beta".into(), "unfinished".into());
    state
        .draft_attachments
        .insert("beta".into(), vec![json!({"id":"file"})]);
    let (bot, _) = crate::view::selection_bar::favourite(&state).unwrap();
    assert_eq!(bot, "beta");
    crate::view::selection_bar::quote(
        &mut state,
        &bot,
        "季度目标",
        Some("计划.md".into()),
        Some("解释一下".into()),
    );
    assert_eq!(state.selected.as_deref(), Some("beta"));
    assert_eq!(state.composer.text, "unfinished");
    assert!(state.selected_references().reply.is_none());
    poll(&mut state, 0.0, &mut Tx::default());
    let (key, body, scope) = receive
        .try_iter()
        .find_map(|command| match command {
            Command::Send {
                key,
                body,
                snapshot,
                ..
            } => Some((key, body, snapshot.scope)),
            _ => None,
        })
        .expect("one independent ask");
    assert_eq!(scope.conversation.bot, "beta");
    assert_eq!(body["request_id"], key);
    assert!(!key.starts_with("action:"));
    assert_eq!(body["queue"], true);
    assert_eq!(body["content"], "解释一下");
    assert_eq!(body["attachment_ids"], json!([]));
    assert_eq!(body["reply"]["from"], "selection");
    assert_eq!(body["reply"]["text"], "季度目标");
    assert_eq!(body["reply"]["name"], "计划.md");
    state.select_thread(Some("later".into()));
    events
        .send(Event::WidgetSent {
            key,
            scope,
            task_id: Some("t".into()),
        })
        .unwrap();
    poll(&mut state, 0.0, &mut Tx::default());
    assert_eq!(state.thread.as_deref(), Some("later"));
    assert_eq!(state.drafts["beta"], "unfinished");
    assert!(state.quick_actions.is_empty());
    assert!(
        !receive
            .try_iter()
            .any(|cmd| matches!(cmd, Command::Send { .. }))
    );
}
#[test]
fn a_notification_reply_names_its_question_or_waits_its_turn() {
    for question in [None, Some("ask-1")] {
        let (mut state, receive, events) = connected();
        state.bots = vec![
            json!({"id": "alpha", "name": "Alpha"}),
            json!({"id": "beta", "name": "Beta"}),
        ];
        let session = state.backend_session.unwrap();
        let selected = state.selected.clone();
        state.drafts.insert("beta".into(), "unfinished".into());
        crate::view::quick_action::reply(
            &mut state,
            "notice",
            composition::Scope::new(session, "beta", None),
            question.map(str::to_owned),
            "yes",
        );
        poll(&mut state, 0.0, &mut Tx::default());
        let sends = || {
            receive
                .try_iter()
                .filter_map(|command| match command {
                    Command::Send { body, .. } => Some(body),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let sent = sends();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["request_id"], "quick-notice");
        assert_eq!(sent[0]["content"], "yes");
        // Queued words cannot answer, steer or stop anything; an answer says what it answers.
        assert_eq!(sent[0]["queue"] == true, question.is_none());
        assert_eq!(sent[0]["expected_question"].as_str(), question);
        events.send(Event::SessionReset).unwrap();
        poll(&mut state, 0.0, &mut Tx::default());
        poll(&mut state, 0.0, &mut Tx::default());
        assert!(sends().is_empty(), "never sent again");
        assert_eq!(state.drafts["beta"], "unfinished\n\nyes");
        assert_eq!(state.selected, selected);
        assert!(state.error.as_deref().unwrap().contains("Beta"));
    }
}

#[test]
fn a_long_message_upload_lost_with_its_session_unlocks_the_composer() {
    let (mut state, _, _) = connected();
    state.long_send.insert(
        "alpha".into(),
        ("held".into(), crate::model::SendOrigin::Composer),
    );
    apply(&mut state, Event::SessionReset, &mut Tx::default());
    assert!(state.long_send.is_empty());
}
#[test]
fn an_unsent_replacement_survives_session_reset_and_preserves_new_draft_references() {
    let (mut state, receive, _) = connected();
    apply(&mut state, chat("原提问"), &mut Tx::default());
    state.dispatch(Action::Retry("t".into()));
    poll(&mut state, 0.0, &mut Tx::default());
    let Command::Mutation {
        action: Action::RetrySnapshot(snapshot),
        ..
    } = receive.recv().unwrap()
    else {
        panic!("captured retry expected");
    };
    // Simulate a new draft reference selected while the retry was in flight, followed by a disconnect.
    let at = snapshot.scope.conversation.clone();
    state
        .composition
        .set_mentions(
            at.clone(),
            Some(crate::composition::Mentions {
                plugins: Some(vec!["slack".into()]),
                ..Default::default()
            }),
        )
        .unwrap();
    state.composer = TextEdit::new("");
    apply(&mut state, Event::SessionReset, &mut Tx::default());
    state.backend_session = None;
    apply(
        &mut state,
        Event::Unsent {
            scope: snapshot.scope.clone(),
            text: snapshot.original_text.clone(),
            references: snapshot.references.clone(),
        },
        &mut Tx::default(),
    );
    // Restored directly into the active composer even while disconnected, so reconnect saved(state) keeps it.
    assert_eq!(state.composer.text, "原提问");
    // Existing draft mentions ("slack") are not clobbered by the failed retry's mentions.
    assert_eq!(
        state
            .composition
            .references(&at)
            .mentions
            .and_then(|m| m.plugins),
        Some(vec!["slack".to_owned()])
    );
}
