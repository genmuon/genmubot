use super::*;
use crate::composition::{Conversation, References, Scope, SendSnapshot};
use crate::model::{
    Action, AttachmentScope, FindHit, PendingUpload, SearchLocation, SendOrigin, State,
};
use rune::{TextEdit, Tx};
use serde_json::json;
use std::sync::mpsc;

fn ready_state() -> State {
    let mut state = State {
        ready: true,
        backend_session: Some(7),
        bots: vec![
            json!({
                "id": "alpha",
                "name": "Alpha",
                "engine": "claude",
                "project": "/tmp/alpha",
            }),
            json!({
                "id": "beta",
                "name": "Beta",
                "engine": "claude",
                "project": "/tmp/beta",
            }),
        ],
        selected: Some("alpha".into()),
        ..State::default()
    };
    state.attachment_ready.insert("alpha".into());
    state.attachment_ready.insert("beta".into());
    state
}

fn attach_mock_bridge(state: &mut State, session: u32) -> mpsc::Receiver<Command> {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (_ev_tx, ev_rx) = mpsc::channel();
    state.bridge = Some(Bridge::empty(
        Arc::new(cmd_tx),
        ev_rx,
        Arc::new(AtomicBool::new(false)),
        None,
        Some(session),
        lifecycle::Control::default(),
        None,
    ));
    cmd_rx
}

// Bug C1: Cmd+F jump_to_match must highlight a finalized streamed assistant reply coalesced onto
// an earlier anchor entry ID, without falsely marking genuinely unloaded newer replies as missing.
#[test]
fn c1_jump_to_match_finds_coalesced_streamed_assistant_reply_above_max_entry_id() {
    let mut state = ready_state();
    state.messages = vec![
        json!({"id": 100, "role": "user", "task_id": "task-9", "text": "Explain"}),
        json!({"id": 101, "role": "assistant", "task_id": "task-9", "text": "Streamed answer"}),
    ];
    state.search.find.open = true;
    state.search.find.hits = Some(vec![FindHit {
        entry_id: 121,
        from: "bot".into(),
        task_id: "task-9".into(),
    }]);
    state.search.find.at = 0;

    let mut tx = Tx::default();
    search::jump_to_match(&mut state, &mut tx);
    assert!(
        state.search.location.is_none(),
        "coalesced streamed reply must resolve immediately"
    );
    assert!(
        state.search.highlight.is_some_and(|(id, _)| id == 101),
        "highlight must target the coalesced anchor entry id 101"
    );
    assert!(state.error.is_none());

    // When only the user row for task-10 is loaded and the assistant reply has not arrived yet,
    // jump_to_match must wait for the next chat poll instead of calling missing().
    state.search.highlight = None;
    state.messages.push(json!({
        "id": 130,
        "role": "user",
        "task_id": "task-10",
        "text": "Next question"
    }));
    state.search.find.hits = Some(vec![FindHit {
        entry_id: 150,
        from: "bot".into(),
        task_id: "task-10".into(),
    }]);
    state.search.find.at = 0;
    search::jump_to_match(&mut state, &mut tx);
    assert!(
        state.search.location.is_some(),
        "genuinely newer unloaded assistant reply must remain pending"
    );
    assert!(state.error.is_none());
}

// Bug C3: rollback_pending_send(true) and off-conversation edit rollback must never lose the
// user's pre-existing draft.
#[test]
fn c3_rollback_pending_send_preserves_preexisting_draft_after_forget_and_off_conversation() {
    // Subcase 1: rollback_pending_send(true) after server deleted the edited turn.
    let mut state = ready_state();
    let _rx = attach_mock_bridge(&mut state, 7);
    let scope = Scope::new(7, "alpha", None);
    let orig_snapshot = SendSnapshot::capture(
        scope.clone(),
        "Original prompt",
        &[],
        References::default(),
        Default::default(),
    )
    .unwrap();
    state.retry_sources.insert("turn-1".into(), orig_snapshot);
    state.composer = TextEdit::new("Pre-existing draft");
    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Edited prompt");
    state.queue_send();
    assert_eq!(state.composer.text, "Pre-existing draft");
    assert!(state.editing_turn.is_none());

    assert!(state.rollback_pending_send(true));
    assert!(state.editing_turn.is_none());
    assert_eq!(
        state.composer.text, "Edited prompt\n\nPre-existing draft",
        "forgotten edited turn rollback must merge instead of discarding pre-existing draft"
    );

    // Subcase 2: off-conversation rollback_pending_send(false) + switch back.
    let mut state = ready_state();
    let _rx = attach_mock_bridge(&mut state, 7);
    let orig_snapshot = SendSnapshot::capture(
        scope,
        "Original prompt",
        &[],
        References::default(),
        Default::default(),
    )
    .unwrap();
    state.retry_sources.insert("turn-1".into(), orig_snapshot);
    state.composer = TextEdit::new("Pre-existing draft");
    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Edited prompt");
    state.queue_send();
    assert_eq!(state.composer.text, "Pre-existing draft");

    // User switches to beta while alpha's edited turn is still in flight.
    state.select_bot("beta".into());
    state.composer = TextEdit::new("Beta draft");
    assert!(state.rollback_pending_send(false));
    assert!(
        state.editing_turn.is_none(),
        "off-conversation rollback must not attach editing_turn onto the active conversation"
    );
    assert_eq!(state.composer.text, "Beta draft");
    assert_eq!(
        state.drafts.get("alpha").map(String::as_str),
        Some("Edited prompt\n\nPre-existing draft")
    );

    // Switching back to alpha preserves both the edited prompt and the pre-existing draft.
    state.select_bot("alpha".into());
    assert_eq!(state.composer.text, "Edited prompt\n\nPre-existing draft");
}

// Bug C4: apply_session_reset must preserve both the edited text and the pre-existing draft,
// while the turn is being edited as well as when its edited send is in flight.
#[test]
fn c4_session_reset_restores_preexisting_draft_during_editing_turn() {
    // Active editing_turn (no pending send): session reset restores pre-existing draft & media.
    let mut state = ready_state();
    let scope = Scope::new(7, "alpha", None);
    let orig_snapshot = SendSnapshot::capture(
        scope.clone(),
        "Original prompt",
        &[],
        References::default(),
        Default::default(),
    )
    .unwrap();
    state
        .retry_sources
        .insert("turn-1".into(), orig_snapshot.clone());
    state.composer = TextEdit::new("Saved pre-edit draft");
    state.draft_attachments.insert(
        "alpha".into(),
        vec![json!({"id": "att-1", "filename": "a.txt"})],
    );
    state
        .draft_repositories
        .insert("alpha".into(), vec!["org/repo".into()]);

    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Half-edited turn");
    assert!(state.editing_turn.is_some());

    apply(&mut state, Event::SessionReset, &mut Tx::default());
    assert!(state.editing_turn.is_none());
    assert_eq!(
        state.composer.text,
        "Half-edited turn\n\nSaved pre-edit draft"
    );
    assert_eq!(
        state.drafts.get("alpha").map(String::as_str),
        Some("Half-edited turn\n\nSaved pre-edit draft")
    );
    assert_eq!(state.selected_repositories(), ["org/repo"]);

    // The original message is still in the chat, so only an edit of it is kept.
    for (saved, edited, kept) in [
        ("", "Half-edited turn", "Half-edited turn"),
        ("", "Original prompt", ""),
        ("Saved draft", "Original prompt", "Saved draft"),
        ("Saved draft", " ", "Saved draft"),
    ] {
        let mut state = ready_state();
        state
            .retry_sources
            .insert("turn-1".into(), orig_snapshot.clone());
        state.composer = TextEdit::new(saved);
        state.begin_edit_turn("turn-1");
        state.composer = TextEdit::new(edited);
        apply(&mut state, Event::SessionReset, &mut Tx::default());
        assert_eq!(state.composer.text, kept, "{saved:?} {edited:?}");
        assert_eq!(state.drafts["alpha"], kept, "{saved:?} {edited:?}");
    }

    // In-flight edited pending_send: session reset preserves both sent edit and pre-edit draft.
    let mut state = ready_state();
    let _rx = attach_mock_bridge(&mut state, 7);
    let orig_snapshot = SendSnapshot::capture(
        scope,
        "Original prompt",
        &[],
        References::default(),
        Default::default(),
    )
    .unwrap();
    state.retry_sources.insert("turn-1".into(), orig_snapshot);
    state.composer = TextEdit::new("Saved pre-edit draft");
    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Edited turn in flight");
    state.queue_send();

    apply(&mut state, Event::SessionReset, &mut Tx::default());
    assert!(state.editing_turn.is_none());
    assert_eq!(
        state.composer.text,
        "Edited turn in flight\n\nSaved pre-edit draft"
    );
}

// Bug C5: finish_resume() must emit failure events for dropped MainAfterClosed and FindOlder reads
// so recovering_main_chat / chat_loading / search.reading_history never wedge permanently.
#[test]
fn c5_finish_resume_unwedges_main_after_closed_and_find_older_reads() {
    // 1. Dropped ChatRead::MainAfterClosed un-wedges recovering_main_chat and chat_loading.
    let events = worker::run_finish_resume_with_main_after_closed("closed-tab");
    assert_eq!(events.len(), 1);
    let mut state = ready_state();
    state.thread = Some("closed-tab".into());
    state.chat_view = 9;
    state.recovering_main_chat = true;
    state.chat_loading = true;
    for event in events {
        assert!(apply(&mut state, event, &mut Tx::default()));
    }
    assert!(!state.recovering_main_chat);
    assert!(!state.chat_loading);
    let words: serde_json::Value =
        serde_json::from_str(include_str!("../../../shared/locales/en.json")).unwrap();
    let error = state.chat_read_error.unwrap();
    assert!(words["ui"][&error].is_string(), "untranslated: {error}");

    // 2. Dropped ChatRead::Older(Some(location, serial)) un-wedges search.reading_history.
    let scope = Scope::new(7, "alpha", None);
    let location = SearchLocation {
        scope,
        entry_id: 5,
        assistant: false,
        card: None,
    };
    let events = worker::run_finish_resume_with_find_older(location.clone(), 3);
    assert_eq!(events.len(), 1);
    let mut state = ready_state();
    state.search.location = Some(location);
    state.search.page_serial = 3;
    state.search.reading_history = true;
    for event in events {
        assert!(apply(&mut state, event, &mut Tx::default()));
    }
    assert!(!state.search.reading_history);
    assert!(state.search.location.is_none());
    let error = state.error.unwrap();
    assert!(words["ui"][&error].is_string(), "untranslated: {error}");
}

// Bug C6: worker.rs must clear self.retries on complete_send(Ok) so a 2nd Regenerate on a turn
// with attachments generates a fresh request_id instead of reusing the completed one.
#[test]
fn c6_complete_send_clears_retries_for_second_regenerate_with_attachments() {
    let scope = Scope::new(7, "alpha", None);
    let mut snapshot = SendSnapshot::capture(
        scope,
        "Analyze attached file",
        &["att-1".to_owned()],
        References::default(),
        Default::default(),
    )
    .unwrap();
    snapshot.source_entry = Some(42);
    snapshot.replaces = Some("task-42".into());

    let (first_id, after_err_id, second_id) = worker::run_retry_send_completion_cycle(&snapshot);
    assert_eq!(
        first_id, after_err_id,
        "transient send failure must keep the same idempotency request_id"
    );
    assert_ne!(
        first_id, second_id,
        "successful send must clear retries so a 2nd Regenerate gets a fresh request_id"
    );
}

// Bug C8: FindRead carries serial (rejecting stale find responses after reopen) and stale
// Event::SearchPage failures must not abort a newly selected match.
#[test]
fn c8_find_read_serial_and_stale_search_page_failure_do_not_abort_new_match() {
    let mut state = ready_state();
    state.messages = vec![json!({"id": 100, "role": "user", "task_id": "t100", "text": "hello"})];
    state.older = Some(100);

    // 1. FindRead serial prevents stale response after closing and reopening the find bar.
    state.search.find.open = true;
    state.search.find.input = TextEdit::new("hello");
    assert!(search::poll(&mut state, 0.0, &mut Tx::default()));
    search::poll(&mut state, 0.3, &mut Tx::default());
    let first_read = state.search.find.read.clone().unwrap();

    state.search.find = Default::default();
    state.search.find.open = true;
    state.search.find.input = TextEdit::new("hello");
    assert!(search::poll(&mut state, 0.4, &mut Tx::default()));
    let second_read = state.search.find.read.clone().unwrap();
    assert_ne!(first_read.serial, second_read.serial);
    assert!(
        !search::found(
            &mut state,
            first_read,
            Ok(vec![FindHit {
                entry_id: 100,
                from: "user".into(),
                task_id: "t100".into(),
            }]),
            &mut Tx::default()
        ),
        "stale FindRead with old serial must be ignored"
    );
    assert!(state.search.find.hits.is_none());

    // 2. Switching to another unloaded older match while FindOlder(5) fails must not abort match 4.
    let scope = state.composition_scope().unwrap();
    let loc_5 = SearchLocation {
        scope: scope.clone(),
        entry_id: 5,
        assistant: false,
        card: None,
    };
    let loc_4 = SearchLocation {
        scope: scope.clone(),
        entry_id: 4,
        assistant: false,
        card: None,
    };
    state.search.location = Some(loc_4.clone());
    state.search.page_serial = 1;
    state.search.reading_history = true;
    state.actions.clear();

    let changed = apply(
        &mut state,
        Event::SearchPage {
            location: loc_5.clone(),
            serial: 1,
            reply: Err("offline".into()),
        },
        &mut Tx::default(),
    );
    assert!(changed);
    assert_eq!(state.search.location.as_ref(), Some(&loc_4));
    assert!(
        state.error.is_none(),
        "old match failure must not surface an error"
    );
    assert!(state.search.reading_history);
    assert_eq!(state.search.page_serial, 2);
    assert!(state.actions.iter().any(|action| matches!(
        action,
        Action::Scoped { action, .. }
            if matches!(action.as_ref(), Action::FindOlder { location, serial: 2 } if location == &loc_4)
    )));

    // 3. A stale serial failure must neither clear reading_history nor abort the active match.
    let changed = apply(
        &mut state,
        Event::SearchPage {
            location: loc_4.clone(),
            serial: 1,
            reply: Err("stale timeout".into()),
        },
        &mut Tx::default(),
    );
    assert!(!changed);
    assert_eq!(state.search.location.as_ref(), Some(&loc_4));
    assert!(state.search.reading_history);
    assert!(state.error.is_none());

    // 4. Switching to a match newer than max_message_entry_id: old failure leaves it pending.
    let loc_200 = SearchLocation {
        scope,
        entry_id: 200,
        assistant: false,
        card: None,
    };
    state.search.location = Some(loc_200.clone());
    state.search.page_serial = 2;
    state.search.reading_history = true;
    state.actions.clear();
    let changed = apply(
        &mut state,
        Event::SearchPage {
            location: loc_5,
            serial: 2,
            reply: Err("offline".into()),
        },
        &mut Tx::default(),
    );
    assert!(!changed);
    assert_eq!(state.search.location.as_ref(), Some(&loc_200));
    assert!(!state.search.reading_history);
    assert!(state.error.is_none());
    assert!(state.actions.is_empty());
}

// Bug C9: Action::ShowAnswer must invalidate cached bookmarks, recent cards, and dev-context meter.
#[cfg(unix)]
#[test]
fn c9_show_answer_invalidates_bookmarks_recent_cards_and_dev_context() {
    use crate::composition::ShowAnswer;
    use crate::model::{bookmarks_path, recent_cards_path};
    let mut state = ready_state();
    state.developer = true;
    let bookmarks = bookmarks_path("alpha");
    let recent = recent_cards_path("alpha");
    let dev_ctx = crate::view::dev_context_path("alpha", None);
    state
        .panel_cache
        .insert(bookmarks.clone(), json!({"items": []}));
    state
        .panel_cache
        .insert(recent.clone(), json!({"items": []}));

    let (session, result) = worker::run_mutation_job_against_ok_server(|session| {
        MutationJob::from_action(
            Some(&state),
            1,
            Action::ShowAnswer(ShowAnswer {
                scope: Scope::new(session, "alpha", None),
                task: "task-1".into(),
                answer: "task-1-v2".into(),
            }),
        )
    });
    state.backend_session = Some(session);
    state.replies.bookmarks_read = Some((1, Some(session)));
    state.replies.recent_read = Some((1, 1, false));
    state.replies.dev_context_read = Some((1, Some(session)));
    let ui_apply = result.expect("ShowAnswer succeeds");
    assert!(ui_apply.run(&mut state, &mut Tx::default()));

    assert!(!state.panel_cache.contains_key(&bookmarks));
    assert!(!state.panel_cache.contains_key(&recent));
    assert!(state.replies.bookmarks_read.is_none());
    assert!(state.replies.recent_read.is_none());
    assert!(
        state.actions.iter().any(|action| matches!(
            action,
            Action::Scoped { session: s, action }
                if *s == session
                    && matches!(action.as_ref(), Action::ReadPanel(path) if path == &dev_ctx)
        )),
        "ShowAnswer must trigger a fresh dev-context panel read for the selected bot"
    );
}

// Bug C11: long_send and uploads must be cleared when Action::UploadBytes fails to dispatch
// (stale session or closed worker channel) and when a thread is closed.
#[test]
fn c11_failed_upload_bytes_dispatch_and_thread_close_clear_long_send_and_uploads() {
    // 1. Stale session dispatch clears long_send and uploads.
    let mut state = ready_state();
    let _rx = attach_mock_bridge(&mut state, 8); // Bridge is on session 8, action scoped to 7.
    let att_scope = AttachmentScope {
        session: 7,
        bot: "alpha".into(),
        thread: None,
        key: "alpha".into(),
    };
    state.uploads.insert(
        "alpha".into(),
        vec![PendingUpload {
            key: "up-1".into(),
            name: crate::model::LONG_MESSAGE_FILE.into(),
            size: Some(64_000),
        }],
    );
    state
        .long_send
        .insert("alpha".into(), ("up-1".into(), SendOrigin::Composer));
    state.actions.push(Action::Scoped {
        session: 7,
        action: Box::new(Action::UploadBytes {
            scope: att_scope.clone(),
            key: "up-1".into(),
            name: crate::model::LONG_MESSAGE_FILE.into(),
            bytes: vec![b'a'; 10],
        }),
    });
    assert!(state.long_send_active());
    poll_updates(&mut state, 0.0, &mut Tx::default());
    assert!(
        !state.long_send_active(),
        "stale session UploadBytes must clear long_send"
    );
    assert!(state.uploads["alpha"].is_empty());

    // 2. Closed worker command channel clears long_send and uploads.
    let mut state = ready_state();
    let rx = attach_mock_bridge(&mut state, 7);
    drop(rx); // Close channel!
    state.uploads.insert(
        "alpha".into(),
        vec![PendingUpload {
            key: "up-2".into(),
            name: crate::model::LONG_MESSAGE_FILE.into(),
            size: Some(64_000),
        }],
    );
    state
        .long_send
        .insert("alpha".into(), ("up-2".into(), SendOrigin::Composer));
    state.actions.push(Action::Scoped {
        session: 7,
        action: Box::new(Action::UploadBytes {
            scope: att_scope,
            key: "up-2".into(),
            name: crate::model::LONG_MESSAGE_FILE.into(),
            bytes: vec![b'b'; 10],
        }),
    });
    assert!(state.long_send_active());
    poll_updates(&mut state, 0.0, &mut Tx::default());
    assert!(
        !state.long_send_active(),
        "closed channel UploadBytes must clear long_send"
    );
    assert!(state.uploads["alpha"].is_empty());

    // 3. Closing a thread clears its long_send entry.
    let mut state = ready_state();
    state.thread = Some("tab-1".into());
    state
        .long_send
        .insert("alpha#tab-1".into(), ("up-3".into(), SendOrigin::Composer));
    assert!(apply_thread_closed(
        &mut state,
        7,
        Conversation::new("alpha", Some("tab-1"))
    ));
    assert!(!state.long_send.contains_key("alpha#tab-1"));
}

// Bug U5: Submitting /compact directly while running, compacting, or on a non-compactable thread
// must show a refusal error and never send literal "/compact" as a chat message.
#[test]
fn u5_direct_compact_submit_never_falls_through_to_literal_chat_send() {
    // 1. Bot is currently running.
    let mut state = ready_state();
    state.running = true;
    state.queued_messages = Some(vec![]);
    state.composer = TextEdit::new("/compact");
    state.queue_send();
    assert!(
        !state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. })),
        "/compact while running must never send literal text"
    );
    assert_eq!(state.error.as_deref(), Some("回复完成后可压缩"));
    assert_eq!(state.composer.text, "/compact");

    // 2. Compaction is already running.
    let mut state = ready_state();
    state.handoff_in_flight = Some(Scope::new(7, "alpha", None));
    state.composer = TextEdit::new("/compact");
    state.queue_send();
    assert!(
        !state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
    assert_eq!(state.error.as_deref(), Some("正在压缩上下文…"));

    // 3. Non-compactable thread (chat-only member on :shared).
    let mut state = ready_state();
    state.bots[0]["team"] = json!({"private": true, "role": "member"});
    state.thread = Some(crate::composition::SHARED_CHAT_THREAD.into());
    state.attachment_ready.insert("alpha#:shared".into());
    state.composer = TextEdit::new("/compact");
    state.queue_send();
    assert!(
        !state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
    assert_eq!(state.error.as_deref(), Some("当前对话暂不支持压缩"));
}

// Bug U2-controller: When Event::MentionFiles finishes an earlier in-flight @c search while the
// composer already holds @composer, controller must re-sync mentions to fetch @composer.
#[test]
fn u2_mention_files_event_resyncs_latest_query_when_user_typed_ahead() {
    let mut state = ready_state();
    let scope = state.composition_scope().unwrap();
    state.composer = TextEdit::new("@composer");
    state.composer.set_selection(9, 9);
    state.mention_loading = true;
    state.mention_read = 1;
    state.actions.clear();

    let changed = apply(
        &mut state,
        Event::MentionFiles {
            scope: scope.clone(),
            path: format!("{}c", crate::composition::SEARCH_PREFIX),
            read: 1,
            reply: Ok(json!({"entries": []})),
        },
        &mut Tx::default(),
    );
    assert!(changed);
    assert!(
        state.mention_loading,
        "re-sync after Event::MentionFiles must immediately kick off the newer @composer search"
    );
    assert_eq!(state.mention_read, 2);
    assert!(state.actions.iter().any(|action| matches!(
        action,
        Action::Scoped { session: 7, action }
            if matches!(
                action.as_ref(),
                Action::LoadMentionFiles { scope: req_scope, path, read: 2 }
                    if req_scope == &scope
                        && path == &format!("{}composer", crate::composition::SEARCH_PREFIX)
            )
    )));
}

fn sent_message(words: &str) -> SendSnapshot {
    SendSnapshot::capture(
        Scope::new(7, "alpha", None),
        words,
        &[],
        References::default(),
        Default::default(),
    )
    .unwrap()
}

/// The first of two sent messages being edited, with `draft` put aside for it.
fn editing(draft: &str) -> State {
    let mut state = ready_state();
    for (task, words) in [("turn-1", "Original prompt"), ("turn-2", "Another prompt")] {
        state.retry_sources.insert(task.into(), sent_message(words));
    }
    state.composer = TextEdit::new(draft);
    state.begin_edit_turn("turn-1");
    assert_eq!(state.composer.text, "Original prompt");
    state
}

#[test]
fn drafts_saved_during_an_edit_hold_the_one_it_put_aside() {
    // Longer than a saved draft may be.
    let long = "x".repeat(24_001);
    for (edited, kept) in [
        ("Original prompt", "Saved draft"),
        (" ", "Saved draft"),
        ("Edited prompt", "Edited prompt\n\nSaved draft"),
        (long.as_str(), "Saved draft"),
    ] {
        let mut state = editing("Saved draft");
        state.composer = TextEdit::new(edited);
        assert_eq!(saved(&state)["drafts"]["alpha"], kept, "{edited:.20}");
    }
    assert!(saved(&editing(""))["drafts"].get("alpha").is_none());

    // Words added to the draft behind the edit are worth saving too.
    let mut state = editing("Saved draft");
    let before = preferences_fingerprint(&state);
    state.append_draft(&Conversation::new("alpha", None), "Late reply");
    assert_ne!(preferences_fingerprint(&state), before);
}

#[test]
fn leaving_a_chat_during_an_edit_keeps_its_words_files_and_repositories() {
    let away: [fn(&mut State); 3] = [
        |s| s.select_bot("beta".into()),
        |s| s.select_thread(Some("other".into())),
        State::deselect_bot,
    ];
    for leave in away {
        for (edited, kept) in [
            ("Edited prompt", "Edited prompt\n\nSaved draft"),
            ("Original prompt", "Saved draft"),
        ] {
            let mut state = ready_state();
            state
                .retry_sources
                .insert("turn-1".into(), sent_message("Original prompt"));
            state.composer = TextEdit::new("Saved draft");
            state
                .draft_attachments
                .insert("alpha".into(), vec![json!({"id": "before"})]);
            state
                .draft_repositories
                .insert("alpha".into(), vec!["org/before".into()]);
            state.begin_edit_turn("turn-1");
            state.composer = TextEdit::new(edited);
            state
                .draft_attachments
                .insert("alpha".into(), vec![json!({"id": "during"})]);
            state
                .draft_repositories
                .insert("alpha".into(), vec!["org/during".into()]);

            leave(&mut state);
            assert!(state.editing_turn.is_none());
            assert_eq!(state.drafts["alpha"], kept);
            assert_eq!(
                state.draft_attachments["alpha"],
                [json!({"id": "before"}), json!({"id": "during"})]
            );
            assert_eq!(
                state.draft_repositories["alpha"],
                ["org/before", "org/during"]
            );
        }
    }
}

#[test]
fn a_draft_put_aside_follows_a_conversation_that_becomes_the_members_own() {
    let mut state = ready_state();
    state.bots[0]["team"] = json!({"role": "member"});
    state.drafts.insert("alpha".into(), "Earlier draft".into());
    state.thread = Some("u-me".into());
    let named = "alpha#u-me";
    state.attachment_ready.insert(named.into());
    let mut sent = sent_message("Original prompt");
    sent.scope = Scope::new(7, "alpha", Some("u-me"));
    state.retry_sources.insert("turn-1".into(), sent);
    state.composer = TextEdit::new("Saved draft");
    state
        .draft_attachments
        .insert(named.into(), vec![json!({"id": "before"})]);
    state
        .draft_repositories
        .insert(named.into(), vec!["org/before".into()]);
    let mentions = crate::composition::Mentions {
        plugins: Some(vec!["mail".into()]),
        ..Default::default()
    };
    state
        .composition
        .set_mentions(
            Conversation::new("alpha", Some("u-me")),
            Some(mentions.clone()),
        )
        .unwrap();
    state.plan_mode.insert(named.into(), true);
    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Edited prompt ");
    state.composer.set_selection(6, 14);

    let scope = state.attachment_scope().unwrap();
    let view = state.chat_view;
    let own = json!({"bot_id": "alpha", "private_thread": "u-me", "threads": [], "entries": []});
    apply_prepared_chat(
        &mut state,
        view,
        "alpha".into(),
        Some("u-me".into()),
        *prepared_fixture(own),
        &mut Tx::default(),
    );
    assert_eq!(state.draft_key(), "alpha");
    assert!(state.editing_turn.is_none());
    let words = "Edited prompt\n\nSaved draft\n\nEarlier draft";
    assert_eq!(state.composer.text, words);
    assert_eq!((state.composer.anchor, state.composer.focus), (6, 13));
    assert_eq!(state.drafts["alpha"], words);
    assert_eq!(state.selected_repositories(), ["org/before"]);
    assert_eq!(state.selected_attachments(), [json!({"id": "before"})]);
    assert_eq!(state.plan_mode.get("alpha"), Some(&true));
    let own = Conversation::new("alpha", None);
    assert_eq!(state.composition.references(&own).mentions, Some(mentions));

    // A file that was still on its way when the name went.
    let late = Event::Uploaded {
        scope,
        key: "late".into(),
        reply: Ok(json!({"id": "late"})),
    };
    apply(&mut state, late, &mut Tx::default());
    assert_eq!(
        state.selected_attachments(),
        [json!({"id": "before"}), json!({"id": "late"})]
    );
}

#[test]
fn cancelling_an_edit_keeps_what_was_attached_during_it() {
    let mut state = editing("Saved draft");
    state.composer = TextEdit::new("Edited prompt");
    state
        .draft_attachments
        .insert("alpha".into(), vec![json!({"id": "during"})]);
    state
        .draft_repositories
        .insert("alpha".into(), vec!["org/during".into()]);
    state.cancel_edit_turn();
    assert_eq!(state.composer.text, "Saved draft");
    assert_eq!(state.selected_attachments(), [json!({"id": "during"})]);
    assert_eq!(state.selected_repositories(), ["org/during"]);
}

#[test]
fn an_edit_waits_until_the_files_of_the_draft_have_arrived() {
    let mut state = ready_state();
    state
        .retry_sources
        .insert("turn-1".into(), sent_message("Original prompt"));
    state.composer = TextEdit::new("Saved draft");
    state.attachment_ready.remove("alpha");
    state.begin_edit_turn("turn-1");
    assert!(state.editing_turn.is_none());
    state.attachment_ready.insert("alpha".into());
    state.uploads.insert(
        "alpha".into(),
        vec![PendingUpload {
            key: "up".into(),
            name: "a.txt".into(),
            size: None,
        }],
    );
    state.begin_edit_turn("turn-1");
    assert!(state.editing_turn.is_none());
    state.uploads.clear();
    state.begin_edit_turn("turn-1");
    assert!(state.editing_turn.is_some());
}

#[test]
fn starting_an_edit_during_another_keeps_what_was_typed() {
    let mut state = editing("Saved draft");
    state.composer = TextEdit::new("Edited prompt");
    state.begin_edit_turn("turn-1");
    assert_eq!(state.composer.text, "Edited prompt");
    state.begin_edit_turn("turn-2");
    assert_eq!(state.composer.text, "Another prompt");
    state.cancel_edit_turn();
    assert_eq!(state.composer.text, "Edited prompt\n\nSaved draft");
}

#[test]
fn a_failed_edited_send_keeps_what_the_next_message_got_meanwhile() {
    for (next, back, left) in [
        ("Saved draft", "Edited prompt", "Saved draft"),
        ("", "Edited prompt", ""),
        (
            "Saved draft and more",
            "Edited prompt\n\nSaved draft and more",
            "Edited prompt\n\nSaved draft and more",
        ),
    ] {
        let mut state = editing("Saved draft");
        let _rx = attach_mock_bridge(&mut state, 7);
        state.composer = TextEdit::new("Edited prompt");
        state.queue_send();
        assert_eq!(state.composer.text, "Saved draft");

        // The next message goes on while the edited one is on its way.
        state.composer = TextEdit::new(next);
        state
            .draft_attachments
            .insert("alpha".into(), vec![json!({"id": "next"})]);
        assert!(state.rollback_pending_send(false));
        assert_eq!(state.composer.text, back, "{next}");
        // Nothing being typed is taken out of sight: only an untouched draft waits again.
        assert_eq!(state.editing_turn.is_some(), back != left, "{next}");
        assert_eq!(
            state.selected_attachments().is_empty(),
            back != left,
            "{next}"
        );
        state.cancel_edit_turn();
        assert_eq!(state.composer.text, left, "{next}");
        assert_eq!(state.selected_attachments(), [json!({"id": "next"})]);
    }
}

/// The queued `Action::Send`, as the worker confirms it.
fn confirmed(state: &mut State) -> Event {
    let sends = |action: &Action| matches!(action, Action::Send { .. });
    let at = state.actions.iter().position(sends).expect("a queued send");
    let Action::Send {
        key,
        sent,
        attachment_ids,
        snapshot,
        ..
    } = state.actions.remove(at)
    else {
        unreachable!()
    };
    Event::Sent {
        task_id: None,
        key,
        sent,
        attachment_ids,
        snapshot: Box::new(snapshot),
    }
}

/// A message that went up as a file is sent while events are applied, when no bridge is there
/// to clear the composer ahead of the answer.
#[test]
fn an_edited_message_confirmed_late_keeps_both_what_was_typed_since_and_the_draft() {
    let mut state = editing("Saved draft");
    state.composer = TextEdit::new("Edited prompt");
    state.queue_send();
    let event = confirmed(&mut state);
    state.composer = TextEdit::new("Edited prompt, and more");
    apply(&mut state, event, &mut Tx::default());
    assert!(state.editing_turn.is_none());
    assert_eq!(state.composer.text, ", and more\n\nSaved draft");
}

#[test]
fn an_edit_whose_words_come_back_unsent_ends_with_them_in_the_draft_once() {
    // Sent in place of the original, or the original itself, regenerated during the edit.
    for (edited, unsent, kept) in [
        (
            "Edited prompt",
            "Edited prompt",
            "Edited prompt\n\nSaved draft",
        ),
        (
            "Original prompt",
            "Original prompt",
            "Saved draft\n\nOriginal prompt",
        ),
        (
            "Edited prompt",
            "Original prompt",
            "Edited prompt\n\nSaved draft\n\nOriginal prompt",
        ),
    ] {
        let mut state = editing("Saved draft");
        state.composer = TextEdit::new(edited);
        apply(
            &mut state,
            Event::Unsent {
                scope: Scope::new(7, "alpha", None),
                text: unsent.into(),
                references: References::default(),
            },
            &mut Tx::default(),
        );
        assert!(state.editing_turn.is_none());
        assert_eq!(state.composer.text, kept);
    }
}

#[test]
fn a_confirmed_message_takes_only_its_own_repositories_off_the_composer() {
    // Cleared as it was sent: what the composer holds by now is the next message's.
    let mut state = ready_state();
    state.retry_sources.insert(
        "turn-1".into(),
        sent_message("See https://github.com/org/app"),
    );
    state
        .draft_repositories
        .insert("alpha".into(), vec!["org/app".into()]);
    let _rx = attach_mock_bridge(&mut state, 7);
    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Compare https://github.com/org/app");
    state.queue_send();
    assert_eq!(state.selected_repositories(), ["org/app"]);
    let event = confirmed(&mut state);
    apply(&mut state, event, &mut Tx::default());
    assert_eq!(state.selected_repositories(), ["org/app"]);

    // Cleared as it is confirmed: only the links that went with it.
    let mut state = ready_state();
    state.composer = TextEdit::new("Look at this");
    state
        .draft_repositories
        .insert("alpha".into(), vec!["org/app-server".into()]);
    state.queue_send();
    let event = confirmed(&mut state);
    state
        .draft_repositories
        .get_mut("alpha")
        .unwrap()
        .push("org/app".into());
    apply(&mut state, event, &mut Tx::default());
    assert_eq!(state.selected_repositories(), ["org/app"]);
}
