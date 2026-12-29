use super::*;

fn mailbox() -> MailState {
    let mut state = MailState {
        session: Some(7),
        current: Some("mail-1".into()),
        ..Default::default()
    };
    state.boxes.insert(
        "mail-1".into(),
        Mailbox {
            status: Some(MailStatus {
                address: Some("owner@example.invalid".into()),
                bot: Some("assistant".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    state.open_assistant = Some(1);
    state.in_flight = Some(InFlight::new(1, Some("mail-1".into()), None));
    state
}
#[test]
fn an_in_flight_preview_cannot_reset_the_filter_opened_from_a_bookmark() {
    let mut state = mailbox();
    let read = |state: &MailState, folder: &str, filter| {
        reply(
            state,
            Kind::Read,
            Ok(Outcome::Refreshed {
                status: status(state),
                folders: vec![],
                page: Some(Page::default()),
                folder: folder.into(),
                filter,
            }),
        )
    };
    let stale = read(&state, "INBOX", Filter::All);
    state.open_filter("Archive".into(), Filter::Unread);
    complete(&mut state, stale);
    assert_eq!(state.mailbox().unwrap().folder, "Archive");
    assert!(state.mailbox().unwrap().page().is_none());
    let requested = state.actions.pop_front().unwrap();
    let current = read(&state, "Archive", Filter::Unread);
    assert_eq!(requested.scope(), current.scope.as_ref());
    complete(&mut state, current);
    let b = state.mailbox().unwrap();
    assert_eq!(b.filter, Filter::Unread);
    assert!(b.page().is_some());
    assert!(!state.busy_for("mail-1") && !state.busy);
}

#[test]
fn a_saved_filter_updates_its_own_folder_only_while_the_mailbox_still_matches() {
    let mut state = mailbox();
    let b = state.mailbox_mut().unwrap();
    b.needs_refresh = false;
    b.folders.push(Folder {
        name: "Archive".into(),
        label: "Archive".into(),
        role: None,
    });
    let key = Mailbox::list_key("Archive", Filter::Unread, "");
    let source = state.folder_scope("mail-1", "Archive").unwrap();
    assert!(state.folder_scope("mail-1", "Missing").is_none());
    let update = |s: &mut MailState| {
        apply(
            s,
            Some(&source),
            Kind::Read,
            Outcome::Listed {
                key: key.clone(),
                page: Page::default(),
                skip: 0,
            },
        )
    };
    update(&mut state);
    assert_eq!(state.mailbox().unwrap().folder, "INBOX");
    assert!(state.mailbox_mut().unwrap().pages.remove(&key).is_some());
    state.mailbox_mut().unwrap().revision += 1;
    update(&mut state);
    assert!(state.mailbox().unwrap().pages.is_empty());
    state.mailbox_mut().unwrap().revision -= 1;
    state
        .mailbox_mut()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .address = Some("another@example.invalid".into());
    update(&mut state);
    assert!(state.mailbox().unwrap().pages.is_empty());
}
fn reply(state: &MailState, kind: Kind, result: Result<Outcome, String>) -> Reply {
    Reply {
        id: 1,
        epoch: 1,
        scope: state.scope(),
        kind,
        mail_changes: state.mailbox().and_then(|b| b.changes),
        result,
    }
}
#[test]
fn a_failed_sender_read_ends_loading_only_in_the_requesting_session() {
    let mut s = mailbox();
    s.boxes.get_mut("mail-1").unwrap().status = None;
    let scope = s.scope().unwrap();
    s.read_approval(scope.clone(), None);
    let path = scope.approval_path(None).unwrap();
    let cache = |s: &MailState| s.boxes["mail-1"].approval_reads[&path].1.is_some();
    assert!(!cache(&s));
    let mut stale = reply(&s, Kind::Approval, Err(String::new()));
    stale.scope.as_mut().unwrap().session += 1;
    complete(&mut s, stale);
    assert!(!cache(&s));
    let failed = reply(&s, Kind::Approval, Err(String::new()));
    complete(&mut s, failed);
    assert!(cache(&s));
    let status = reply(
        &s,
        Kind::Approval,
        Ok(Outcome::Status(MailStatus::default())),
    );
    complete(&mut s, status);
    assert!(!s.boxes["mail-1"].approval_reads.contains_key(&path));
}

fn status(state: &MailState) -> MailStatus {
    state.boxes["mail-1"].status.clone().unwrap()
}
fn no_navigation(state: &MailState) {
    assert!(
        !state
            .effects
            .iter()
            .any(|e| matches!(e, MailEffect::SelectBot(_)))
    );
    assert!(state.confirmation.is_none());
}

#[test]
fn a_new_letter_click_supersedes_an_in_flight_body_read() {
    let mut state = mailbox();
    let b = state.mailbox_mut().unwrap();
    b.pages.insert(
        b.key(),
        Page {
            list: vec![Summary {
                id: "41".into(),
                seen: Some(false),
                ..Default::default()
            }],
            more: false,
        },
    );
    let opened = |state: &MailState, id: &str| {
        reply(
            state,
            Kind::Read,
            Ok(Outcome::Read(
                Letter {
                    id: id.into(),
                    seen: Some(true),
                    ..Default::default()
                },
                None,
            )),
        )
    };
    let first = opened(&state, "41");
    state.read("42".into());
    complete(&mut state, first);
    let b = state.mailbox().unwrap();
    assert_eq!(b.page().unwrap().list[0].seen, Some(true));
    assert!(b.letter.is_none());
    assert!(state.effects.is_empty());

    assert!(matches!(
        state.actions.pop_front(),
        Some(MailAction::Letter { id, .. }) if id == "42"
    ));
    let second = opened(&state, "42");
    complete(&mut state, second);
    assert_eq!(state.mailbox().unwrap().letter.as_ref().unwrap().id, "42");
    assert!(
        matches!(state.effects.pop_front(), Some(MailEffect::Opened(island)) if island == "mail-1")
    );
}

#[test]
fn reading_inbox_updates_only_its_folder_and_unread_filter() {
    let mut state = mailbox();
    let b = state.mailbox_mut().unwrap();
    let unread = Page {
        list: vec![Summary {
            id: "7".into(),
            seen: Some(false),
            ..Default::default()
        }],
        more: false,
    };
    for key in ["INBOX\0All\0", "INBOX\0Unread\0", "Archive\0All\0"] {
        b.pages.insert(key.into(), unread.clone());
    }
    let done = reply(
        &state,
        Kind::Read,
        Ok(Outcome::Read(
            Letter {
                id: "7".into(),
                seen: Some(true),
                ..Default::default()
            },
            None,
        )),
    );
    complete(&mut state, done);
    let pages = &state.mailbox().unwrap().pages;
    assert_eq!(pages["INBOX\0All\0"].list[0].seen, Some(true));
    assert!(pages["INBOX\0Unread\0"].list.is_empty());
    assert_eq!(pages["Archive\0All\0"].list[0].seen, Some(false));
}

#[test]
fn a_local_reply_does_not_consume_a_remote_mailbox_change() {
    for (mutate, during) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut state = mailbox();
        let list = |count| [serde_json::json!({"id":"mail-1","mail_changes":count})];
        let summary = |id: &str, date: &str, seen| {
            serde_json::from_value::<Summary>(serde_json::json!({
                "id":id,"date":date,"seen":seen
            }))
            .unwrap()
        };
        let b = state.mailbox_mut().unwrap();
        b.pages.insert(
            b.key(),
            Page {
                list: vec![
                    summary("remote", "3", false),
                    summary("local", "2", false),
                    summary("older", "1", false),
                ],
                more: true,
            },
        );
        b.selected.insert("local".into());
        b.letter = Some(Letter {
            id: "local".into(),
            ..Default::default()
        });
        state.changed_elsewhere(&list(5));
        let outcome = if mutate {
            Outcome::Changed {
                ids: vec!["local".into()],
                seen: Some(true),
                flagged: None,
                removed: false,
            }
        } else {
            Outcome::Status(status(&state))
        };
        let done = reply(&state, Kind::Read, Ok(outcome));
        let count = if mutate { 7 } else { 6 };
        if during {
            state.changed_elsewhere(&list(count));
            assert!(state.actions.is_empty());
        }
        complete(&mut state, done);
        let selected = state.mailbox().unwrap().selected.clone();
        state.changed_elsewhere(&list(count));
        assert!(
            matches!(state.actions.pop_front(), Some(MailAction::Refresh { .. })),
            "a remote change around a local reply must refresh the visible list"
        );
        let done = reply(
            &state,
            Kind::Read,
            Ok(Outcome::Refreshed {
                status: status(&state),
                folders: vec![],
                page: Some(Page {
                    list: vec![
                        summary("remote", "3", true),
                        summary("local", "2", mutate),
                        summary("older", "1", true),
                    ],
                    more: true,
                }),
                folder: "INBOX".into(),
                filter: Filter::All,
            }),
        );
        complete(&mut state, done);
        let b = state.mailbox().unwrap();
        let page = &b.pages[&b.key()];
        assert_eq!(
            page.list
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["remote", "local", "older"]
        );
        assert_eq!(page.list[0].seen, Some(true));
        assert_eq!(page.list[1].seen, Some(mutate));
        assert_eq!(page.list[2].seen, Some(true));
        assert!(page.more);
        assert_eq!(b.selected, selected);
        assert_eq!(b.letter.as_ref().unwrap().id, "local");
        assert!(!b.behind);
        state.changed_elsewhere(&list(count));
        assert!(state.actions.is_empty());
    }
}

#[test]
fn a_refresh_does_not_consume_a_newer_mailbox_change() {
    let mut state = mailbox();
    state.in_flight = None;
    let list = |count| [serde_json::json!({"id":"mail-1","mail_changes":count})];
    state.changed_elsewhere(&list(5));
    state.changed_elsewhere(&list(6));
    assert!(matches!(
        state.actions.pop_front(),
        Some(MailAction::Refresh { .. })
    ));
    let done = reply(
        &state,
        Kind::Read,
        Ok(Outcome::Refreshed {
            status: status(&state),
            folders: vec![],
            page: None,
            folder: "INBOX".into(),
            filter: Filter::All,
        }),
    );
    state.in_flight = Some(InFlight::job(done.id));
    state.changed_elsewhere(&list(7));
    complete(&mut state, done);
    state.changed_elsewhere(&list(7));
    assert!(
        matches!(state.actions.pop_front(), Some(MailAction::Refresh { .. })),
        "a change observed during refresh must trigger another list read"
    );
    let done = reply(
        &state,
        Kind::Read,
        Ok(Outcome::Refreshed {
            status: status(&state),
            folders: vec![],
            page: None,
            folder: "INBOX".into(),
            filter: Filter::All,
        }),
    );
    complete(&mut state, done);
    state.changed_elsewhere(&list(7));
    assert!(state.actions.is_empty() && !state.mailbox().unwrap().behind);
}

#[test]
fn a_refresh_reply_preserves_settings_opened_while_it_was_in_flight() {
    let mut state = mailbox();
    let done = reply(
        &state,
        Kind::Read,
        Ok(Outcome::Refreshed {
            status: status(&state),
            folders: vec![],
            page: None,
            folder: "INBOX".into(),
            filter: Filter::All,
        }),
    );
    state.settings_page = true;
    let b = state.mailbox_mut().unwrap();
    b.name = TextEdit::new("unsaved name");
    b.signature = TextEdit::new("unsaved signature");
    complete(&mut state, done);
    let b = state.mailbox().unwrap();
    assert_eq!(b.name.text, "unsaved name");
    assert_eq!(b.signature.text, "unsaved signature");
    assert!(b.behind);
    state.settings_page = false;
    state.changed_elsewhere(&[]);
    assert!(matches!(
        state.actions.pop_front(),
        Some(MailAction::Refresh { .. })
    ));
}

#[test]
fn a_mailbox_changed_on_another_device_reads_its_list_again() {
    let list = |count: u64| [serde_json::json!({"id":"mail-1","kind":"mail","mail_changes":count})];
    let read = |state: &mut MailState, result: Result<(), &str>| {
        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::Refresh { .. })
        ));
        let result = result
            .map(|()| Outcome::Refreshed {
                status: status(state),
                folders: vec![],
                page: None,
                folder: "INBOX".into(),
                filter: Filter::All,
            })
            .map_err(str::to_owned);
        let done = reply(state, Kind::Read, result);
        complete(state, done);
    };
    let mut state = mailbox();
    state.in_flight = None;
    // The first count seen is where this device starts from.
    state.changed_elsewhere(&list(5));
    state.changed_elsewhere(&list(5));
    assert!(state.actions.is_empty());
    // It moved with nothing of ours going on: read on another device, or by a Bot.
    state.changed_elsewhere(&list(6));
    // The read failed: the list is still behind, and is asked for again after a wait.
    read(&mut state, Err("imap down"));
    assert!(state.boxes["mail-1"].behind);
    for _ in 0..12 {
        state.changed_elsewhere(&list(6));
        assert!(state.actions.is_empty());
    }
    state.changed_elsewhere(&list(6));
    read(&mut state, Ok(()));
    assert!(!state.boxes["mail-1"].behind);
    state.changed_elsewhere(&list(6));
    assert!(state.actions.is_empty());
    // Even a local operation cannot rule out a simultaneous remote change.
    let opened = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
    complete(&mut state, opened);
    state.changed_elsewhere(&list(7));
    read(&mut state, Ok(()));
    // A count received during a request is remembered until the mailbox is free.
    state.in_flight = Some(InFlight::job(2));
    state.changed_elsewhere(&list(8));
    state.in_flight = None;
    state.changed_elsewhere(&list(8));
    read(&mut state, Ok(()));
    // The settings page keeps what is being typed: the list is read once it is left.
    state.settings_page = true;
    state.changed_elsewhere(&list(9));
    assert!(state.actions.is_empty() && state.boxes["mail-1"].behind);
    state.settings_page = false;
    state.changed_elsewhere(&list(9));
    read(&mut state, Ok(()));
    assert!(!state.boxes["mail-1"].behind);
    // Back from another app, where a letter may have been read: the list is read again.
    state.changed_elsewhere(&list(9));
    assert!(state.actions.is_empty());
    state.refocused();
    state.changed_elsewhere(&list(9));
    read(&mut state, Ok(()));
    // A mailbox not on screen waits; opening it reads it anyway.
    state.current = None;
    state.changed_elsewhere(&list(10));
    assert!(state.actions.is_empty() && state.boxes["mail-1"].behind);
}

#[test]
fn a_visible_mailbox_rechecks_the_provider_without_a_local_change() {
    let mut state = mailbox();
    state.in_flight = None;
    let b = state.mailbox_mut().unwrap();
    b.changes = Some(5);
    b.last_list = Some(Instant::now() - Duration::from_secs(120));
    state.changed_elsewhere(&[serde_json::json!({"id":"mail-1","mail_changes":5})]);
    assert!(matches!(
        state.actions.front(),
        Some(MailAction::Refresh { .. })
    ));
}

#[test]
fn a_request_for_one_mailbox_does_not_hide_a_change_to_another() {
    let list = |a: u64, b: u64| {
        [
            serde_json::json!({"id":"mail-1","kind":"mail","mail_changes":a}),
            serde_json::json!({"id":"mail-2","kind":"mail","mail_changes":b}),
        ]
    };
    let mut state = mailbox();
    state.boxes.insert("mail-2".into(), Mailbox::default());
    state.changed_elsewhere(&list(1, 1));
    // Ours is out to the first mailbox while the second is read on another device.
    state.changed_elsewhere(&list(2, 2));
    assert!(state.boxes["mail-1"].behind && state.boxes["mail-2"].behind);
    // Back, and the second mailbox is now the one on screen: it reads its list again.
    let done = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
    complete(&mut state, done);
    state.current = Some("mail-2".into());
    state.changed_elsewhere(&list(2, 2));
    assert!(matches!(
        state.actions.pop_front(),
        Some(MailAction::Refresh { scope, .. }) if scope.island == "mail-2"
    ));
}

#[test]
fn attachment_read_failure_allows_retry_without_replaying_an_uncertain_send() {
    let mut state = mailbox();
    let mut draft = Compose::new(DraftData::default());
    let revision = draft.revision;
    draft.uncertain = true;
    state.drafts.insert("mail-1".into(), draft);
    for was_uncertain in [true, false] {
        let result = reply(
            &state,
            Kind::Send(revision),
            Ok(Outcome::DraftNotSubmitted {
                revision,
                was_uncertain,
                error: "file unavailable".into(),
            }),
        );
        complete(&mut state, result);
        assert_eq!(state.drafts["mail-1"].uncertain, was_uncertain);
        assert_eq!(state.error.as_deref(), Some("file unavailable"));
    }
}

#[test]
fn a_send_that_timed_out_in_japanese_waits_for_a_look_at_sent() {
    let mut state = mailbox();
    state
        .drafts
        .insert("mail-1".into(), Compose::new(DraftData::default()));
    // api.rs's timed-out write as a Japanese UI shows it.
    let timeout = "リクエストがタイムアウトし、操作の結果は不明です。まず最新の状態を確認してください。再試行する場合は、内容を変えずに手動でやり直してください。";
    let revision = state.drafts["mail-1"].revision;
    let failed = reply(&state, Kind::Send(revision), Err(timeout.into()));
    complete(&mut state, failed);
    let draft = &state.drafts["mail-1"];
    assert!(draft.uncertain && !draft.checked_sent);
}

#[test]
fn failed_assistant_read_cannot_be_consumed_by_a_later_refresh() {
    let mut state = mailbox();
    let failed = reply(&state, Kind::Assistant, Err("status read failed".into()));
    complete(&mut state, failed);
    assert!(state.open_assistant.is_none());
    let refreshed = Outcome::Refreshed {
        status: status(&state),
        folders: vec![],
        page: None,
        folder: "INBOX".into(),
        filter: Filter::All,
    };
    let refreshed = reply(&state, Kind::Read, Ok(refreshed));
    complete(&mut state, refreshed);
    no_navigation(&state);
}

#[test]
fn only_the_requested_read_can_open_or_offer_the_assistant() {
    for bot in [Some("assistant".to_owned()), None] {
        let mut state = mailbox();
        let ordinary = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
        let ordinary = Reply { id: 2, ..ordinary };
        complete(&mut state, ordinary);
        no_navigation(&state);
        assert_eq!(state.open_assistant, Some(1));
        let mut latest = status(&state);
        latest.bot = bot.clone();
        let requested = reply(&state, Kind::Assistant, Ok(Outcome::Status(latest)));
        complete(&mut state, requested);
        assert!(state.open_assistant.is_none());
        assert_eq!(
            state
                .effects
                .iter()
                .any(|e| matches!(e, MailEffect::SelectBot(id) if id == "assistant")),
            bot.is_some()
        );
        assert_eq!(
            matches!(state.confirmation, Some(Confirmation::MakeBot(_))),
            bot.is_none()
        );
    }
}

#[test]
fn hide_cancels_both_queued_and_dispatched_assistant_reads() {
    let mut state = mailbox();
    let scope = state.scope().unwrap();
    state
        .actions
        .push_back(MailAction::ReadAssistant(scope.clone()));
    state.actions.push_back(MailAction::ReadStatus(scope));
    let late = reply(&state, Kind::Assistant, Ok(Outcome::Status(status(&state))));
    state.hide();
    assert!(state.open_assistant.is_none());
    assert!(matches!(
        state.actions.front(),
        Some(MailAction::ReadStatus(_))
    ));
    assert_eq!(state.actions.len(), 1);
    complete(&mut state, late);
    no_navigation(&state);
}

#[test]
fn leaving_mailbox_cancels_navigation_even_if_the_reply_updates_its_cache() {
    let mut state = mailbox();
    let late = reply(&state, Kind::Assistant, Ok(Outcome::Status(status(&state))));
    state.open("mail-2".into());
    complete(&mut state, late);
    assert_eq!(state.current.as_deref(), Some("mail-2"));
    assert!(state.open_assistant.is_none());
    no_navigation(&state);
}

#[test]
fn hiding_before_dispatch_does_not_leave_mail_busy() {
    let mut state = mailbox();
    state.in_flight = None;
    let scope = state.scope().unwrap();
    state.enqueue(MailAction::ReadAssistant(scope));
    state.hide();
    assert!(state.actions.is_empty());
    assert!(!state.busy);
    assert!(state.open_assistant.is_none());
}

#[test]
fn a_microsoft_sign_in_waits_on_the_browser_in_its_own_mailbox() {
    let mut state = mailbox();
    state.open_assistant = None;
    let scope = state.scope().unwrap();
    let page = || Outcome::Authorization {
        url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?state=attempt"
            .parse()
            .unwrap(),
        state: "attempt".into(),
        address: "owner@example.invalid".into(),
    };
    let answer = |result| Reply {
        id: 1,
        epoch: 1,
        scope: Some(scope.clone()),
        kind: Kind::Login,
        mail_changes: None,
        result,
    };
    // A page for a mailbox that has changed since it was asked for opens nothing.
    let mut stale = scope.clone();
    stale.revision += 1;
    apply(&mut state, Some(&stale), Kind::Login, page());
    assert!(state.microsoft.is_none());

    complete(&mut state, answer(Ok(page())));
    assert_eq!(
        state.microsoft.as_ref().unwrap().address,
        "owner@example.invalid"
    );
    assert!(microsoft_due(&mut state).is_none(), "not asked at once");

    // The wait is its mailbox's, whichever one is on screen.
    state.activate(Some("mail-2".into()));
    fn waiting(state: &mut MailState) -> &mut MailUi {
        state.ui_mut("mail-1")
    }
    waiting(&mut state).microsoft.as_mut().unwrap().next = Instant::now();
    let Some(MailAction::MicrosoftWait {
        scope: asked,
        state: attempt,
    }) = microsoft_due(&mut state)
    else {
        panic!("a sign-in that is due is asked about");
    };
    assert_eq!(
        (asked.island.as_str(), attempt.as_str()),
        ("mail-1", "attempt")
    );
    assert!(microsoft_due(&mut state).is_none(), "nor twice in a row");

    // Still out in the browser: what is on screen stays as it is.
    state.error = Some("别处的报错".into());
    complete(&mut state, answer(Ok(Outcome::Pending)));
    assert_eq!(state.error.as_deref(), Some("别处的报错"));
    assert!(waiting(&mut state).microsoft.is_some());

    // The server gave up on it: the wait ends where it began, with the reason.
    complete(&mut state, answer(Err("这次登录已经过期，重新开始".into())));
    assert_eq!(state.current.as_deref(), Some("mail-2"));
    assert!(waiting(&mut state).microsoft.is_none());
    assert_eq!(
        waiting(&mut state).error.as_deref(),
        Some("这次登录已经过期，重新开始")
    );
    assert_eq!(state.error.as_deref(), Some("别处的报错"));

    // Back signed in: the same end as a password login, and the wait is over.
    state.activate(Some("mail-1".into()));
    complete(&mut state, answer(Ok(page())));
    assert!(state.microsoft.is_some());
    complete(&mut state, answer(Ok(Outcome::Islands(vec![]))));
    assert!(state.microsoft.is_none());
    assert_eq!(state.offer_bot.as_deref(), Some("mail-1"));
    assert!(matches!(
        state.actions.front(),
        Some(MailAction::Refresh { .. })
    ));

    // A backend that restarted knows nothing of the attempt.
    state.actions.clear();
    let scope = state.scope().unwrap();
    apply(&mut state, Some(&scope), Kind::Login, page());
    assert!(state.microsoft.is_some());
    assert!(state.set_session(8));
    assert!(state.microsoft.is_none());
}

#[test]
fn a_question_about_deleting_a_mailbox_stays_until_it_is_gone() {
    let asked = |state: &MailState| match &state.confirmation {
        Some(Confirmation::DeleteMailbox(scope)) => Some(scope.address.clone()),
        _ => None,
    };
    let mut state = mailbox();
    state.open_assistant = None;
    state.in_flight = None;
    state.drafts.insert(
        "mail-1".into(),
        Compose::new(DraftData {
            text: "未发".into(),
            ..Default::default()
        }),
    );
    state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
    let unread = reply(&state, Kind::Read, Err("读不到".into()));
    complete(&mut state, unread);
    assert!(state.actions.is_empty(), "a failed read is not repeated");
    state.confirm().unwrap();
    state.confirm().unwrap();
    assert_eq!(state.actions.len(), 1, "a second click sends nothing");
    state.actions.clear();

    // It signed out, but the widget could not be deleted: the question stays with the
    // reason and asks about the empty mailbox that is left.
    let failed = reply(&state, Kind::Mutation, Err("删不掉".into()));
    complete(&mut state, failed);
    assert!(matches!(
        state.actions.pop_front(),
        Some(MailAction::ReadStatus(_))
    ));
    let left = Ok(Outcome::Status(MailStatus::default()));
    let left = reply(&state, Kind::Read, left);
    complete(&mut state, left);
    // Coming back to the window reads the list again, but not behind the question.
    state.refocused();
    state.refresh_changed("mail-1");
    assert!(state.actions.is_empty());
    assert_eq!(asked(&state), Some(None));
    assert_eq!(state.error.as_deref(), Some("删不掉"));
    assert!(state.drafts.contains_key("mail-1"));

    state.confirm().unwrap();
    assert!(state.error.is_none());
    assert!(matches!(
        state.actions.pop_front(),
        Some(MailAction::DeleteMailbox(scope)) if scope.address.is_none()
    ));
    let gone = reply(&state, Kind::Mutation, Ok(Outcome::LoggedOut(vec![])));
    complete(&mut state, gone);
    assert!(!state.confirming() && state.boxes.is_empty() && state.drafts.is_empty());
}

#[test]
fn signing_back_into_the_same_mailbox_cancels_deletion_and_keeps_the_draft() {
    let mut state = mailbox();
    state.drafts.insert(
        "mail-1".into(),
        Compose::new(DraftData {
            text: "unfinished".into(),
            ..Default::default()
        }),
    );
    state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
    let mut again = status(&state);
    again.login_id = "new".into();
    let changed = reply(&state, Kind::Read, Ok(Outcome::Status(again)));
    complete(&mut state, changed);
    assert!(!state.confirming());
    assert!(state.drafts.contains_key("mail-1"));
}

#[test]
fn a_question_about_deleting_a_mailbox_learns_its_account_but_never_turns_to_another() {
    let mut state = mailbox();
    let known = status(&state);
    let mut other = known.clone();
    other.address = Some("other@example.invalid".into());
    state.boxes.insert("mail-1".into(), Mailbox::default());
    state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
    let read = reply(&state, Kind::Read, Ok(Outcome::Status(known.clone())));
    complete(&mut state, read);
    assert!(matches!(
        &state.confirmation,
        Some(Confirmation::DeleteMailbox(asked)) if asked.address == known.address
    ));
    // Its letters are still to be read when it is opened.
    assert!(state.boxes["mail-1"].needs_refresh);
    let changed = reply(&state, Kind::Read, Ok(Outcome::Status(other)));
    complete(&mut state, changed);
    assert!(!state.confirming());

    // An empty mailbox has no letters, and reading them would close the question.
    state.boxes.insert("mail-1".into(), Mailbox::default());
    state.confirmation = state.scope().map(Confirmation::DeleteMailbox);
    let empty = Ok(Outcome::Status(MailStatus::default()));
    let empty = reply(&state, Kind::Read, empty);
    complete(&mut state, empty);
    assert!(state.confirming() && !state.boxes["mail-1"].needs_refresh);

    // Left before the answer, the question does not come back, and the letters of a mailbox
    // that was not known are still to be read. What Settings or the chat reads is not that.
    for (before, kind, settings, unread) in [
        (None, Kind::Read, false, true),
        (Some(known.clone()), Kind::Read, false, false),
        (None, Kind::Read, true, false),
        (None, Kind::Approval, false, false),
    ] {
        let mailbox = Mailbox {
            status: before,
            ..Mailbox::default()
        };
        state.boxes.insert("mail-1".into(), mailbox);
        state.confirmation = None;
        state.settings_page = settings;
        let late = reply(&state, kind, Ok(Outcome::Status(known.clone())));
        complete(&mut state, late);
        assert!(!state.confirming());
        assert_eq!(state.boxes["mail-1"].needs_refresh, unread);
    }
}

#[test]
fn changed_account_does_not_open_another_accounts_assistant() {
    let mut state = mailbox();
    let mut changed = status(&state);
    changed.address = Some("other@example.invalid".into());
    let changed = reply(&state, Kind::Assistant, Ok(Outcome::Status(changed)));
    complete(&mut state, changed);
    no_navigation(&state);
}

#[test]
fn an_approval_read_leaves_the_mailbox_on_screen_as_it_is() {
    let mut state = mailbox();
    state.error = Some("没发出去".into());
    state.notice = Some("已保存".into());
    let kept = |state: &MailState| {
        state.error.as_deref() == Some("没发出去") && state.notice.as_deref() == Some("已保存")
    };
    let asked = state.scope().unwrap();
    state.read_approval(asked.clone(), Some("7".into()));
    let action = state.actions.back().unwrap();
    assert!(matches!(action, MailAction::ReadApproval { .. }));
    assert!(matches!(kind(action), Kind::Approval));
    assert!(kept(&state));
    let path = asked.approval_path(Some("7")).unwrap();
    let read = Outcome::Approval {
        path: path.clone(),
        value: serde_json::Value::Null,
    };
    let read = reply(&state, Kind::Approval, Ok(read));
    complete(&mut state, read);
    assert!(kept(&state));
    assert!(state.boxes["mail-1"].approval_reads[&path].1.is_some());
    state.in_flight = Some(InFlight::job(1));
    let failed = reply(&state, Kind::Approval, Err("读不到".into()));
    complete(&mut state, failed);
    assert!(kept(&state));
    assert_eq!(state.current.as_deref(), Some("mail-1"));

    // A read the mailbox itself asked for still reports its failure and clears it.
    state.in_flight = Some(InFlight::job(1));
    let failed = reply(&state, Kind::Read, Err("读不到".into()));
    complete(&mut state, failed);
    assert_eq!(state.error.as_deref(), Some("读不到"));
    state.in_flight = Some(InFlight::job(1));
    let read = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));
    complete(&mut state, read);
    assert!(state.error.is_none());
}

#[test]
fn a_successful_read_clears_only_its_own_mailbox_error() {
    let mut state = mailbox();
    state.error = Some("First read failed".into());
    let read = reply(&state, Kind::Read, Ok(Outcome::Status(status(&state))));

    state.boxes.insert("mail-2".into(), Mailbox::default());
    state.activate(Some("mail-2".into()));
    state.error = Some("Second read failed".into());
    complete(&mut state, read);

    assert_eq!(state.current.as_deref(), Some("mail-2"));
    assert_eq!(state.error.as_deref(), Some("Second read failed"));
    assert!(state.ui_for("mail-1").unwrap().error.is_none());
}

#[test]
fn an_approval_read_for_another_mailbox_touches_neither() {
    let mut state = mailbox();
    // reply() takes the scope on screen: keep the one the card asked with.
    let asked = state.scope().unwrap();
    let read = Outcome::Approval {
        path: asked.approval_path(Some("7")).unwrap(),
        value: serde_json::Value::Null,
    };
    state.boxes.insert("mail-2".into(), Mailbox::default());
    state.activate(Some("mail-2".into()));
    state.error = Some("别处的报错".into());
    for result in [Ok(read), Err("读不到".into())] {
        state.in_flight = Some(InFlight::job(1));
        let answer = Reply {
            scope: Some(asked.clone()),
            ..reply(&state, Kind::Approval, result)
        };
        complete(&mut state, answer);
        assert_eq!(state.current.as_deref(), Some("mail-2"));
        assert_eq!(state.error.as_deref(), Some("别处的报错"));
        assert!(state.ui_for("mail-1").unwrap().error.is_none());
    }
}

#[test]
fn an_approval_read_that_first_learns_the_account_is_still_the_cards() {
    let mut state = mailbox();
    let known = status(&state);
    state.boxes.get_mut("mail-1").unwrap().status = None;
    state.error = Some("没发出去".into());
    let asked = state.scope().unwrap();
    state.read_approval(asked, Some("7".into()));
    let action = state.actions.back().unwrap();
    assert!(matches!(action, MailAction::ReadApproval { scope, .. } if scope.address.is_none()));
    assert!(matches!(kind(action), Kind::Approval));
    let learned = reply(&state, Kind::Approval, Ok(Outcome::Status(known)));
    complete(&mut state, learned);
    assert_eq!(state.error.as_deref(), Some("没发出去"));
    assert!(state.boxes["mail-1"].status.is_some());
}

#[test]
fn a_password_kept_after_a_failed_sign_in_goes_when_its_mailbox_is_left() {
    let password = |state: &MailState| state.ui_for("mail-1").unwrap().login.password.text.clone();
    let typed = |state: &mut MailState| {
        state.login.password = rune::TextEdit::new("synthetic-login-only").secure();
    };
    let mut state = mailbox();
    typed(&mut state);
    let failed = reply(&state, Kind::Login, Err("synthetic failure".into()));
    complete(&mut state, failed);
    // It stays for another try, also when the same mailbox opens again.
    state.activate(Some("mail-1".into()));
    assert_eq!(password(&state), "synthetic-login-only");
    state.error = None;
    state.activate(Some("mail-2".into()));
    assert!(password(&state).is_empty());

    // The mailbox was left before its sign-in failed.
    let mut state = mailbox();
    typed(&mut state);
    let failed = reply(&state, Kind::Login, Err("synthetic failure".into()));
    state.activate(Some("mail-2".into()));
    assert_eq!(password(&state), "synthetic-login-only");
    complete(&mut state, failed);
    assert!(password(&state).is_empty());
    assert_eq!(state.current.as_deref(), Some("mail-2"));
}
