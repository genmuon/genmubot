use super::*;
use crate::model::{AttachmentScope, PendingUpload};

fn state() -> State {
    let mut state = State {
        ready: true,
        selected: Some("alpha".into()),
        backend_session: Some(7),
        ..State::default()
    };
    state.attachment_ready.insert("alpha".into());
    state
}
fn scope(state: &State) -> AttachmentScope {
    state.attachment_scope().unwrap()
}
fn file(id: &str) -> Value {
    json!({"id":id,"filename":format!("{id}.txt"),"size_bytes":4,"bot_id":"alpha","status":"draft"})
}
fn apply_event(state: &mut State, event: Event) {
    apply(state, event, &mut Tx::default());
}

#[test]
fn attachment_only_send_captures_file_ids_text_and_conversation_at_click() {
    let mut state = state();
    state
        .draft_attachments
        .insert("alpha".into(), vec![file("first")]);
    state.queue_send();
    state.select_bot("beta".into());
    state
        .draft_attachments
        .insert("beta".into(), vec![file("later")]);
    assert!(
        matches!(&state.actions[0],Action::Send{session,bot,thread,key,sent,attachment_ids,..}if *session==7&&bot=="alpha"&&thread.is_none()&&key=="alpha"&&sent.is_empty()&&attachment_ids==&["first"])
    );
}
#[test]
fn send_success_removes_only_snapshot_files_and_retains_later_uploads() {
    let mut state = state();
    state
        .draft_attachments
        .insert("alpha".into(), vec![file("sent"), file("later")]);
    apply_event(
        &mut state,
        Event::Sent {
            task_id: None,
            key: "alpha".into(),
            sent: "".into(),
            attachment_ids: vec!["sent".into()],
            snapshot: Box::new(
                crate::composition::SendSnapshot::capture(
                    crate::composition::Scope::new(0, "alpha", None),
                    "",
                    &["sent".into()],
                    Default::default(),
                    Default::default(),
                )
                .unwrap(),
            ),
        },
    );
    assert_eq!(state.selected_attachments(), &[file("later")]);
    assert_eq!(state.attachment_revisions["alpha"], 1);
}
#[test]
fn upload_arriving_after_tab_switch_only_updates_its_original_draft() {
    let mut state = state();
    let origin = scope(&state);
    state.uploads.insert(
        "alpha".into(),
        vec![PendingUpload {
            key: "pending".into(),
            name: "a.txt".into(),
            size: None,
        }],
    );
    state.select_bot("beta".into());
    apply_event(
        &mut state,
        Event::Uploaded {
            scope: origin,
            key: "pending".into(),
            reply: Ok(file("uploaded")),
        },
    );
    assert!(state.selected_attachments().is_empty());
    assert!(state.uploads["alpha"].is_empty());
    assert_eq!(state.draft_attachments["alpha"], vec![file("uploaded")]);
    assert!(!state.busy);
}
#[test]
fn read_revision_cannot_resurrect_an_attachment_deleted_while_reading() {
    let mut state = state();
    let origin = scope(&state);
    state.attachment_reads.insert("alpha".into(), 1);
    state
        .draft_attachments
        .insert("alpha".into(), vec![file("removed")]);
    apply_event(
        &mut state,
        Event::AttachmentRemoved {
            scope: origin.clone(),
            id: "removed".into(),
            reply: Ok(json!({"deleted":true})),
        },
    );
    apply_event(
        &mut state,
        Event::Drafts {
            scope: origin,
            revision: 0,
            read: 1,
            reply: Ok(vec![file("removed")]),
        },
    );
    assert!(state.selected_attachments().is_empty());
    assert!(state.attachments_ready());
}
#[test]
fn old_read_cannot_override_newer_failure_or_ready_state() {
    let mut state = state();
    let origin = scope(&state);
    state.attachment_reads.insert("alpha".into(), 2);
    state.attachment_ready.clear();
    apply_event(
        &mut state,
        Event::Drafts {
            scope: origin.clone(),
            revision: 0,
            read: 2,
            reply: Err("fixture latest read failed".into()),
        },
    );
    apply_event(
        &mut state,
        Event::Drafts {
            scope: origin,
            revision: 0,
            read: 1,
            reply: Ok(vec![file("stale")]),
        },
    );
    assert!(!state.attachments_ready());
    assert!(state.selected_attachments().is_empty());
    assert!(state.attachment_errors["alpha"].contains("latest"));
}
#[test]
fn read_merges_existing_scoped_drafts_without_duplicates() {
    let mut state = state();
    let origin = scope(&state);
    state.attachment_reads.insert("alpha".into(), 1);
    state
        .draft_attachments
        .insert("alpha".into(), vec![file("a")]);
    apply_event(
        &mut state,
        Event::Drafts {
            scope: origin,
            revision: 0,
            read: 1,
            reply: Ok(vec![file("a"), file("b")]),
        },
    );
    assert_eq!(state.selected_attachments(), &[file("a"), file("b")]);
}

#[test]
fn an_attachment_removed_on_another_device_is_not_sent_again() {
    let mut state = state();
    let origin = scope(&state);
    state.attachment_reads.insert("alpha".into(), 1);
    state
        .draft_attachments
        .insert("alpha".into(), vec![file("removed")]);
    state.composer = rune::TextEdit::new("Next message");
    apply_event(
        &mut state,
        Event::Drafts {
            scope: origin,
            revision: 0,
            read: 1,
            reply: Ok(Vec::new()),
        },
    );
    assert!(state.selected_attachments().is_empty());
    state.queue_send();
    assert!(matches!(
        state.actions.last(),
        Some(Action::Send { attachment_ids, .. }) if attachment_ids.is_empty()
    ));
}

#[test]
fn an_attachment_refresh_does_not_discard_a_pending_upload() {
    let mut state = state();
    let origin = scope(&state);
    state.attachment_reads.insert("alpha".into(), 1);
    state.uploads.insert(
        "alpha".into(),
        vec![PendingUpload {
            key: "pending".into(),
            name: "new.txt".into(),
            size: None,
        }],
    );
    apply_event(
        &mut state,
        Event::Drafts {
            scope: origin.clone(),
            revision: 0,
            read: 1,
            reply: Ok(Vec::new()),
        },
    );
    assert!(state.attachment_busy());
    apply_event(
        &mut state,
        Event::Uploaded {
            scope: origin,
            key: "pending".into(),
            reply: Ok(file("new")),
        },
    );
    assert_eq!(state.selected_attachments(), &[file("new")]);
    assert!(!state.attachment_busy());
}
#[test]
fn failed_removal_keeps_the_chip_and_unlocks_only_its_removal() {
    let mut state = state();
    state
        .draft_attachments
        .insert("alpha".into(), vec![file("keep")]);
    state.queue_remove_attachment("keep".into());
    assert!(state.attachment_busy());
    let origin = scope(&state);
    apply_event(
        &mut state,
        Event::AttachmentRemoved {
            scope: origin,
            id: "keep".into(),
            reply: Err("fixture uncertain".into()),
        },
    );
    assert_eq!(state.selected_attachments(), &[file("keep")]);
    assert!(!state.attachment_busy());
}

#[test]
fn closing_a_tab_clears_only_confirmed_drafts_and_keeps_a_failed_cleanup_recoverable() {
    let mut state = state();
    state.thread = Some("tab".into());
    state.pending.insert("alpha".into(), vec!["tab".into()]);
    state.composer = TextEdit::new("retain until the tab actually closes");
    let target = crate::composition::Conversation::new("alpha", Some("tab"));
    let key = target.key();
    let origin = scope(&state);
    state
        .draft_attachments
        .insert(key.clone(), vec![file("removed"), file("keep")]);
    state
        .draft_attachments
        .insert("alpha#sibling".into(), vec![file("sibling")]);
    state
        .draft_attachments
        .insert("beta#tab".into(), vec![file("other-bot")]);
    state.attachment_ready.insert(key.clone());
    state.attachment_reads.insert(key.clone(), 42);
    apply_event(
        &mut state,
        Event::AttachmentRemoved {
            scope: origin.clone(),
            id: "removed".into(),
            reply: Ok(json!({"deleted":true,"id":"removed"})),
        },
    );
    apply_event(
        &mut state,
        Event::AttachmentRemoved {
            scope: origin.clone(),
            id: "keep".into(),
            reply: Err("fixture uncertain deletion".into()),
        },
    );
    assert_eq!(state.draft_attachments[&key], vec![file("keep")]);
    assert_eq!(state.thread.as_deref(), Some("tab"));
    assert_eq!(state.pending["alpha"], vec!["tab"]);
    assert_eq!(state.composer.text, "retain until the tab actually closes");
    let closed_stale = target.clone();
    apply_event(
        &mut state,
        Event::Ui(super::UiApply::state(move |s| {
            super::apply_thread_closed(s, 6, closed_stale)
        })),
    );
    assert_eq!(state.draft_attachments[&key], vec![file("keep")]);
    apply_event(
        &mut state,
        Event::AttachmentRemoved {
            scope: origin,
            id: "keep".into(),
            reply: Ok(json!({"deleted":true,"id":"keep"})),
        },
    );
    apply_event(
        &mut state,
        Event::Ui(super::UiApply::state(move |s| {
            super::apply_thread_closed(s, 7, target)
        })),
    );
    assert!(!state.draft_attachments.contains_key(&key));
    assert!(!state.attachment_ready.contains(&key));
    assert!(!state.attachment_reads.contains_key(&key));
    assert!(!state.attachment_errors.contains_key(&key));
    assert_eq!(
        state.draft_attachments["alpha#sibling"],
        vec![file("sibling")]
    );
    assert_eq!(state.draft_attachments["beta#tab"], vec![file("other-bot")]);
}
#[test]
fn uploads_use_ten_file_limit_across_existing_and_queued_batches() {
    let mut state = state();
    state.draft_attachments.insert(
        "alpha".into(),
        (0..8).map(|i| file(&format!("{i}"))).collect(),
    );
    state.queue_files(vec![PathBuf::from("one.txt"), PathBuf::from("two.txt")]);
    assert_eq!(state.pending_uploads().len(), 2);
    state.queue_files(vec![PathBuf::from("excess.txt")]);
    assert_eq!(state.pending_uploads().len(), 2);
    assert!(state.error.as_deref().unwrap().contains("10"));
    assert!(!state.busy);
    state.queue_send();
    assert!(
        !state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
}
#[test]
fn picker_result_cannot_attach_after_backend_restart() {
    let mut state = state();
    let origin = scope(&state);
    state.backend_session = Some(8);
    state.queue_files_for(origin, vec!["secret-local-file.txt".into()]);
    assert!(state.pending_uploads().is_empty());
    assert!(state.actions.is_empty());
}
#[test]
fn session_reset_discards_attachment_state_and_ignores_old_upload_results() {
    let mut state = state();
    let origin = scope(&state);
    state.composer = TextEdit::new("保留文本草稿");
    state
        .draft_attachments
        .insert("alpha".into(), vec![file("old")]);
    apply_event(&mut state, Event::SessionReset);
    apply_event(&mut state, Event::Connected(8));
    apply_event(
        &mut state,
        Event::Uploaded {
            scope: origin,
            key: "old".into(),
            reply: Ok(file("stale")),
        },
    );
    assert!(state.selected_attachments().is_empty());
    assert!(!state.attachments_ready());
    assert_eq!(state.composer.text, "保留文本草稿");
}
#[test]
fn a_message_too_long_to_send_goes_as_a_text_file_with_a_short_line() {
    let mut state = state();
    let long = "长".repeat(11_000);
    state.composer = TextEdit::new(&long);
    state.queue_send();
    let Some(Action::Scoped { action, .. }) = state.actions.pop() else {
        panic!("the long text should upload as a file, not send");
    };
    let Action::UploadBytes {
        scope,
        key,
        name,
        bytes,
    } = *action
    else {
        panic!("upload expected");
    };
    assert_eq!(name, crate::model::LONG_MESSAGE_FILE);
    assert_eq!(bytes, long.as_bytes());
    assert!(state.error.is_none());
    // The words stay put until the file is safely up.
    assert_eq!(state.composer.text, long);
    apply_event(
        &mut state,
        Event::Uploaded {
            scope,
            key,
            reply: Ok(file("long")),
        },
    );
    let sent = state.actions.iter().find_map(|action| match action {
        Action::Send {
            snapshot,
            attachment_ids,
            ..
        } => Some((snapshot.original_text.clone(), attachment_ids.clone())),
        _ => None,
    });
    let (text, files) = sent.expect("a short message is sent with the file");
    assert!(text.contains(crate::model::LONG_MESSAGE_FILE), "{text}");
    assert!(!crate::composition::too_long(&text));
    assert_eq!(files, vec!["long".to_owned()]);
}
#[test]
fn a_long_message_whose_conversation_was_left_waits_there_with_its_file() {
    let mut state = state();
    state.composer = TextEdit::new("长".repeat(11_000));
    let draft = state.draft_key();
    state.queue_send();
    let Some(Action::Scoped { action, .. }) = state.actions.pop() else {
        panic!("upload expected");
    };
    let Action::UploadBytes { scope, key, .. } = *action else {
        panic!("upload expected");
    };
    // Starting a second long upload in another conversation does not clobber the first one.
    state.thread = Some("other".into());
    state.attachment_ready.insert(state.draft_key());
    state.composer = rune::TextEdit::new("字".repeat(12_000));
    state.queue_send();
    assert_eq!(state.long_send.len(), 2);
    apply_event(
        &mut state,
        Event::Uploaded {
            scope,
            key,
            reply: Ok(file("long")),
        },
    );
    assert!(!state.long_send.contains_key(&draft));
    assert_eq!(state.long_send.len(), 1);
    assert!(
        state.drafts[&draft].contains(crate::model::LONG_MESSAGE_FILE),
        "the short line waits for Send there"
    );
    assert!(
        !state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. }))
    );
}

#[test]
fn an_edit_ended_while_its_long_message_goes_up_is_not_sent() {
    let ends: [fn(&mut State); 2] = [State::cancel_edit_turn, |s| s.select_bot("beta".into())];
    for end in ends {
        let mut state = state();
        let sent = crate::composition::SendSnapshot::capture(
            crate::composition::Scope::new(7, "alpha", None),
            "Original prompt",
            &[],
            Default::default(),
            Default::default(),
        )
        .unwrap();
        state.retry_sources.insert("turn-1".into(), sent);
        state.composer = TextEdit::new("Saved draft");
        state.begin_edit_turn("turn-1");
        state.composer = TextEdit::new("长".repeat(11_000));
        state.queue_send();
        let Some(Action::Scoped { action, .. }) = state.actions.pop() else {
            panic!("upload expected");
        };
        let Action::UploadBytes { scope, key, .. } = *action else {
            panic!("upload expected");
        };

        end(&mut state);
        assert!(state.long_send.is_empty());
        assert!(!state.attachment_busy());
        let draft = state.drafts["alpha"].clone();
        assert!(draft.ends_with("Saved draft"));
        state.actions.clear();
        apply_event(
            &mut state,
            Event::Uploaded {
                scope,
                key,
                reply: Ok(file("long")),
            },
        );
        assert_eq!(state.drafts["alpha"], draft);
        assert!(
            !state
                .composer
                .text
                .contains(crate::model::LONG_MESSAGE_FILE)
        );
        assert!(
            state
                .draft_attachments
                .get("alpha")
                .is_none_or(Vec::is_empty)
        );
        // The file is no draft's: it goes from the server too.
        assert!(matches!(
            state.actions.as_slice(),
            [Action::Scoped { action, .. }]
                if matches!(action.as_ref(), Action::RemoveAttachment { id, .. } if id == "long")
        ));
    }
}

mod draft_isolation_properties {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    #[derive(Clone, Debug)]
    enum ChatOp {
        SwitchBot(usize),
        SwitchThread(Option<usize>),
        Attach(String),
        RemoteSync(usize, Option<usize>, Vec<String>),
        LateUpload(usize, Option<usize>, String),
        SendActive,
    }

    fn bot_id(idx: usize) -> String {
        format!("bot-{idx}")
    }

    fn thread_id(idx: Option<usize>) -> Option<String> {
        idx.map(|n| format!("th-{n}"))
    }

    fn key_for(bot: &str, thread: Option<&str>) -> String {
        match thread {
            Some(t) => format!("{bot}#{t}"),
            None => bot.to_owned(),
        }
    }

    fn op_strategy() -> impl Strategy<Value = ChatOp> {
        prop_oneof![
            3 => (0usize..4).prop_map(ChatOp::SwitchBot),
            3 => prop::option::of(0usize..3).prop_map(ChatOp::SwitchThread),
            4 => "[a-z0-9]{3,8}".prop_map(ChatOp::Attach),
            2 => (0usize..4, prop::option::of(0usize..3), prop::collection::vec("[a-z0-9]{3,8}", 0..=3))
                .prop_map(|(b, t, ids)| ChatOp::RemoteSync(b, t, ids)),
            2 => (0usize..4, prop::option::of(0usize..3), "[a-z0-9]{3,8}")
                .prop_map(|(b, t, id)| ChatOp::LateUpload(b, t, id)),
            2 => Just(ChatOp::SendActive),
        ]
    }

    proptest! {
        #[test]
        fn chat_switching_and_cross_device_drafts_never_leak_attachments_across_chats(
            ops in prop::collection::vec(op_strategy(), 1..60),
        ) {
            let mut s = State {
                ready: true,
                backend_session: Some(7),
                bots: (0..4)
                    .map(|i| json!({"id": bot_id(i), "name": format!("Bot {i}"), "provider": "codex"}))
                    .collect(),
                selected: Some(bot_id(0)),
                ..State::default()
            };
            s.attachment_ready.insert(s.draft_key());

            let mut expected: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut seq = 0usize;

            for op in ops {
                match op {
                    ChatOp::SwitchBot(idx) => {
                        let target_bot = bot_id(idx);
                        let prev_key = s.draft_key();
                        let prev_ids: Vec<String> = s
                            .selected_attachments()
                            .iter()
                            .filter_map(|v| v["id"].as_str().map(str::to_owned))
                            .collect();
                        s.select_bot(target_bot);
                        let new_key = s.draft_key();
                        let active_ids: Vec<String> = s
                            .selected_attachments()
                            .iter()
                            .filter_map(|v| v["id"].as_str().map(str::to_owned))
                            .collect();
                        let want = expected.get(&new_key).cloned().unwrap_or_default();
                        prop_assert_eq!(&active_ids, &want);
                        if new_key != prev_key {
                            for id in &prev_ids {
                                prop_assert!(
                                    !active_ids.contains(id),
                                    "switched from {prev_key} to {new_key} and leaked attachment {id}"
                                );
                            }
                        }
                    }
                    ChatOp::SwitchThread(th) => {
                        let prev_key = s.draft_key();
                        let prev_ids: Vec<String> = s
                            .selected_attachments()
                            .iter()
                            .filter_map(|v| v["id"].as_str().map(str::to_owned))
                            .collect();
                        s.select_thread(thread_id(th));
                        let new_key = s.draft_key();
                        let active_ids: Vec<String> = s
                            .selected_attachments()
                            .iter()
                            .filter_map(|v| v["id"].as_str().map(str::to_owned))
                            .collect();
                        let want = expected.get(&new_key).cloned().unwrap_or_default();
                        prop_assert_eq!(&active_ids, &want);
                        if new_key != prev_key {
                            for id in &prev_ids {
                                prop_assert!(
                                    !active_ids.contains(id),
                                    "switched thread from {prev_key} to {new_key} and leaked attachment {id}"
                                );
                            }
                        }
                    }
                    ChatOp::Attach(raw_id) => {
                        let key = s.draft_key();
                        if expected.get(&key).map_or(0, Vec::len) >= 10 {
                            continue;
                        }
                        seq += 1;
                        let id = format!("{key}::att-{seq}-{raw_id}");
                        let bot = s.selected.clone().unwrap();
                        let item = json!({
                            "id": id,
                            "filename": format!("{id}.txt"),
                            "size_bytes": 4,
                            "bot_id": bot,
                            "status": "draft",
                        });
                        s.draft_attachments.entry(key.clone()).or_default().push(item);
                        s.attachment_ready.insert(key.clone());
                        expected.entry(key).or_default().push(id);
                    }
                    ChatOp::RemoteSync(b_idx, th_idx, raw_ids) => {
                        let b = bot_id(b_idx);
                        let th = thread_id(th_idx);
                        let target_key = key_for(&b, th.as_deref());
                        let next_read = s.attachment_reads.get(&target_key).copied().unwrap_or(0) + 1;
                        s.attachment_reads.insert(target_key.clone(), next_read);
                        let rev = s.attachment_revisions.get(&target_key).copied().unwrap_or(0);
                        let mut unique_ids = Vec::new();
                        for r in raw_ids {
                            seq += 1;
                            let id = format!("{target_key}::sync-{seq}-{r}");
                            unique_ids.push(id);
                        }
                        let payload: Vec<Value> = unique_ids
                            .iter()
                            .map(|id| json!({"id": id, "filename": format!("{id}.txt"), "size_bytes": 4, "bot_id": b, "status": "draft"}))
                            .collect();
                        let scope = AttachmentScope {
                            session: 7,
                            bot: b,
                            thread: th,
                            key: target_key.clone(),
                        };
                        apply_event(
                            &mut s,
                            Event::Drafts {
                                scope,
                                revision: rev,
                                read: next_read,
                                reply: Ok(payload),
                            },
                        );
                        if unique_ids.is_empty() {
                            expected.remove(&target_key);
                        } else {
                            expected.insert(target_key, unique_ids);
                        }
                    }
                    ChatOp::LateUpload(b_idx, th_idx, raw_id) => {
                        let b = bot_id(b_idx);
                        let th = thread_id(th_idx);
                        let target_key = key_for(&b, th.as_deref());
                        if expected.get(&target_key).map_or(0, Vec::len) >= 10 {
                            continue;
                        }
                        seq += 1;
                        let id = format!("{target_key}::up-{seq}-{raw_id}");
                        let up_key = format!("up-{seq}");
                        s.uploads.entry(target_key.clone()).or_default().push(PendingUpload {
                            key: up_key.clone(),
                            name: format!("{id}.txt"),
                            size: None,
                        });
                        let scope = AttachmentScope {
                            session: 7,
                            bot: b.clone(),
                            thread: th,
                            key: target_key.clone(),
                        };
                        apply_event(
                            &mut s,
                            Event::Uploaded {
                                scope,
                                key: up_key,
                                reply: Ok(json!({"id": id, "filename": format!("{id}.txt"), "size_bytes": 4, "bot_id": b, "status": "draft"})),
                            },
                        );
                        expected.entry(target_key).or_default().push(id);
                    }
                    ChatOp::SendActive => {
                        let key = s.draft_key();
                        s.chat_loading = false;
                        s.attachment_ready.insert(key.clone());
                        s.composer = rune::TextEdit::new("hello");
                        s.actions.clear();
                        s.queue_send();
                        let sent_ids = s.actions.iter().find_map(|a| match a {
                            Action::Send { attachment_ids, .. } => Some(attachment_ids.clone()),
                            Action::Scoped { action, .. } => match action.as_ref() {
                                Action::Send { attachment_ids, .. } => Some(attachment_ids.clone()),
                                _ => None,
                            },
                            _ => None,
                        });
                        let want = expected.get(&key).cloned().unwrap_or_default();
                        prop_assert_eq!(sent_ids, Some(want));
                    }
                }

                // Invariant after EVERY step: active attachments belong exclusively to the active draft_key.
                let active_key = s.draft_key();
                let active_ids: Vec<String> = s
                    .selected_attachments()
                    .iter()
                    .filter_map(|v| v["id"].as_str().map(str::to_owned))
                    .collect();
                let want = expected.get(&active_key).cloned().unwrap_or_default();
                prop_assert_eq!(&active_ids, &want);
                for id in &active_ids {
                    prop_assert!(
                        id.starts_with(&format!("{active_key}::")),
                        "foreign attachment {id} appeared in active chat {active_key}"
                    );
                }
            }
        }
    }
}
