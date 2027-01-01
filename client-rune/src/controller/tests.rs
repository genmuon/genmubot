use super::*;

/// Keep the real child lifecycle while avoiding an executable write just before
/// every parallel spawn. Every owner still gets its own port, home and session.
#[cfg(unix)]
pub(crate) fn ready_backend(
    port: u16,
    home: &std::path::Path,
) -> (std::sync::Arc<genmubot_client_core::Server>, u32) {
    use genmubot_client_core::State as Backend;
    let server = std::sync::Arc::new(genmubot_client_core::Server::start(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ready-backend.sh"),
        port,
        home.to_owned(),
        home.join("backend.log"),
        "Fixture failed".into(),
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match server.state() {
            Backend::Ready(session) => return (server, session),
            Backend::Starting if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            state => {
                server.quit();
                panic!("Owned fixture failed to start on port {port}: {state:?}");
            }
        }
    }
}

fn poll_once(state: &mut State) {
    poll(state, 0.0, &mut Tx::default());
}

#[test]
fn review_done_expiry_redraws() {
    let (mut s, _commands, _events) = connected();
    s.review_done_until = Some(Instant::now() + Duration::from_secs(30));
    poll_once(&mut s);
    assert!(!poll_updates(&mut s, 0.0, &mut Tx::default()));
    s.review_done_until = Some(Instant::now());
    assert!(poll_updates(&mut s, 0.0, &mut Tx::default()));
    assert!(s.review_done_until.is_none());
}

#[test]
fn compact_drop_waits_for_the_current_draft_and_resumes_only_once() {
    for case in ["ok", "changed", "error", "full"] {
        let mut s = State::default();
        crate::fixtures::space(&mut s, "mine");
        s.fixture = false;
        s.deselect_bot();
        s.select_bot("fixture-main".into());
        let scope = s.attachment_scope().unwrap();
        let read = s.attachment_reads[&scope.key];
        s.pending_drop = Some((
            scope.clone(),
            crate::view::chat_drop::Item::File {
                path: "mine/report.pdf".into(),
                name: "report.pdf".into(),
                folder: false,
            },
        ));
        assert!(!apply_drafts(
            &mut s,
            scope.clone(),
            0,
            read - 1,
            Ok(vec![])
        ));
        assert!(s.pending_drop.is_some());
        if case == "changed" {
            s.select_bot("fixture-work".into());
            s.select_bot("fixture-main".into());
        }
        let result = match case {
            "error" => Err("draft offline".into()),
            "full" => Ok(vec![Value::Null; crate::attachments::MAX_DRAFT_FILES]),
            _ => Ok(vec![]),
        };
        let read = s.attachment_reads[&scope.key];
        assert!(apply_drafts(&mut s, scope.clone(), 0, read, result));
        assert!(s.pending_drop.is_none());
        assert!(apply_drafts(&mut s, scope.clone(), 0, read, Ok(vec![])));
        assert_eq!(
            s.pending_uploads().len(),
            usize::from(case == "ok"),
            "{case}"
        );
    }
}

fn apply_fixture_chat(
    state: &mut State,
    view: u64,
    bot: String,
    thread: Option<String>,
    body: Value,
    tx: &mut Tx,
) -> bool {
    apply_prepared_chat(state, view, bot, thread, *prepared_fixture(body), tx)
}

#[test]
fn queue_edits_survive_an_in_flight_claim_without_overwriting_an_unrelated_draft() {
    let mut s = State {
        ready: true,
        fixture: true,
        selected: Some("alpha".into()),
        bots: vec![json!({"id":"alpha","name":"Alpha"})],
        composer: rune::TextEdit::new("Draft"),
        ..State::default()
    };
    let edit = || crate::model::QueueEditor {
        task: "q".into(),
        expected: "then".into(),
        text: rune::TextEdit::new("my revised message"),
    };
    s.queue_editor = Some(edit());
    let body = json!({"bot":{"id":"alpha"},"queued":[],
        "entries":[{"kind":"user_message","id":1,"task_id":"q","content":"then"}]});
    apply_fixture_chat(
        &mut s,
        0,
        "alpha".into(),
        None,
        body.clone(),
        &mut Tx::default(),
    );
    assert_eq!(
        s.queue_editor.as_ref().unwrap().text.text,
        "my revised message"
    );
    let mut rt = rune::Runtime::new(
        s,
        crate::view::view,
        (390., 810.),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    assert_eq!(rt.state.composer.text, "Draft");
    let [x, y, w, h] = rt.presented("queue-edit-save").unwrap().0;
    rt.pointer_down(x + w / 2., y + h / 2.);
    rt.pointer_up(x + w / 2., y + h / 2.);
    rt.frame(0.);
    assert_eq!(rt.state.composer.text, "Draft\n\nmy revised message");
    assert!(rt.state.queue_editor.is_none() && rt.state.actions.is_empty());
    let mut body = body;
    body["entries"][0]["content"] = "my revised message".into();
    rt.state.queue_editor = Some(edit());
    rt.state.queue_editor.as_mut().unwrap().text.focused = true;
    rt.state.composer.focused = false;
    apply_fixture_chat(
        &mut rt.state,
        0,
        "alpha".into(),
        None,
        body,
        &mut Tx::default(),
    );
    assert!(rt.state.queue_editor.is_none() && rt.state.composer.focused);
}

#[test]
fn queue_reflows_in_place_only_after_a_confirmed_change_in_this_chat() {
    let snapshot = |ids: &[&str]| {
        json!({"bot":{"id":"alpha"}, "queued":ids.iter().map(|id| json!({
            "task":id, "text":id, "has_attachments":false
        })).collect::<Vec<_>>()})
    };
    for size in [(390.0, 840.0), (1180.0, 800.0)] {
        for reduced in [false, true] {
            let mut s = State {
                ready: true,
                fixture: true,
                bots: vec![json!({"id":"alpha","name":"Alpha"})],
                selected: Some("alpha".into()),
                composer: rune::TextEdit::new("Draft"),
                ..State::default()
            };
            apply_fixture_chat(
                &mut s,
                0,
                "alpha".into(),
                None,
                snapshot(&["one", "two", "three"]),
                &mut Tx::default(),
            );
            let mut rt = rune::Runtime::new(s, crate::view::view, size, rune::Env::new(false, 1.0));
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let input = rt.presented("composer-input").unwrap().0;
            let bottom = |rt: &rune::Runtime<State>| {
                let [_, y, _, h] = rt.presented("composer").unwrap().0;
                y + h
            };
            let base = bottom(&rt);
            let check_rule = |rt: &rune::Runtime<State>, task: &str| {
                let [x, y, w, h] = rt.presented(&format!("queued-{task}")).unwrap().0;
                let rule = rt.presented(&format!("queue-rule-{task}")).unwrap().0;
                assert_eq!(rule, [x, y + h - 1.0, w, 1.0]);
            };
            for task in ["one", "two", "three"] {
                check_rule(&rt, task);
            }
            let top = rt.presented("queued-one").unwrap().0[1];
            let last = rt.presented("queued-three").unwrap().0;
            rt.update(|s, tx| {
                tx.instant();
                assert!(apply_fixture_chat(
                    s,
                    0,
                    "alpha".into(),
                    None,
                    snapshot(&["one", "three"]),
                    tx
                ));
            });
            rt.frame(0.0);
            rt.frame(0.05);
            let during = rt.presented("queued-one").unwrap().0[1];
            assert!(rt.find("queue-cancel-two").is_none());
            assert_eq!(rt.presented("composer-input").unwrap().0, input);
            assert_eq!(rt.presented("queued-three").unwrap().0, last);
            rt.settle_all();
            rt.frame(0.0);
            let end = rt.presented("queued-one").unwrap().0[1];
            check_rule(&rt, "one");
            check_rule(&rt, "three");
            assert!(rt.presented("queue-rule-two").is_none());
            assert!(end > top);
            if reduced {
                assert_eq!(during, end);
            } else {
                assert!(
                    top < during && during < end,
                    "{size:?}: {top} -> {during} -> {end}"
                );
            }
            rt.update(|s, tx| {
                tx.instant();
                assert!(apply_fixture_chat(
                    s,
                    0,
                    "alpha".into(),
                    None,
                    snapshot(&["one", "three", "four"]),
                    tx
                ));
            });
            rt.frame(0.0);
            rt.frame(0.05);
            let inserted = rt.presented("queued-one").unwrap().0[1];
            if reduced {
                assert_eq!(inserted, top);
            } else {
                assert!(top < inserted && inserted < end);
            }
            assert!(rt.find("queue-cancel-four").is_some());
            assert_eq!(rt.presented("composer-input").unwrap().0, input);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.presented("queued-one").unwrap().0[1], top);
            check_rule(&rt, "four");
            rt.update(|s, tx| {
                tx.instant();
                assert!(apply_fixture_chat(
                    s,
                    0,
                    "alpha".into(),
                    None,
                    snapshot(&[]),
                    tx
                ));
            });
            rt.frame(0.0);
            assert!(rt.find("queue-cancel-four").is_none());
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.composer.text, "Draft");
            assert!(rt.presented("queue-rule-four").is_none());
            // A short draft stays on the same line as the last queue row leaves.
            assert_eq!(rt.presented("composer-input").unwrap().0, input);
            assert!((bottom(&rt) - base).abs() < 1.0);
        }
    }
}

pub(crate) fn apply_ev(state: &mut State, event: Event) -> bool {
    apply(state, event, &mut Tx::default())
}

fn panel_ev(path: &str, value: Result<Value, &str>) -> Event {
    Event::Panel {
        path: path.into(),
        value: value.map_err(Into::into),
    }
}

fn panel_for(session: u32, path: &str, value: Result<Value, &str>) -> Event {
    Event::PanelFor {
        session,
        path: path.into(),
        value: value.map_err(Into::into),
    }
}

fn snap_ev(boot: Value, bots: Vec<Value>, islands: Vec<Value>) -> Event {
    Event::Snapshot {
        boot,
        bots,
        groups: vec![],
        islands,
    }
}

fn pref_scope(owner: &str, primary: &str) -> genmubot_client_core::PreferenceScope {
    genmubot_client_core::PreferenceScope {
        owner: owner.into(),
        primary: primary.into(),
    }
}

fn prefs_ev(session: u32, owner: &str, primary: &str, value: Value) -> Event {
    Event::Preferences {
        session,
        scope: pref_scope(owner, primary),
        connection: primary.into(),
        value,
    }
}

fn send_reconnect(
    events: &mpsc::Sender<Event>,
    session: u32,
    owner: &str,
    primary: &str,
    value: Value,
) {
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(session)).unwrap();
    events
        .send(prefs_ev(session, owner, primary, value))
        .unwrap();
}

fn send_ready(events: &mpsc::Sender<Event>, message: &str) {
    events
        .send(Event::Status {
            ready: true,
            message: message.into(),
        })
        .unwrap();
}

/// The account `name` connects with the saved settings `value` and one Bot, "alpha".
fn sign_in(
    rt: &mut rune::Runtime<State>,
    events: &mpsc::Sender<Event>,
    session: u32,
    name: &str,
    value: &Value,
) {
    let [owner, primary] = ["account", "primary"].map(|part| format!("{part}-{name}"));
    send_reconnect(events, session, &owner, &primary, value.clone());
    send_ready(events, "connected");
    let bots = vec![json!({"id": "alpha", "name": "Alpha"})];
    events.send(snap_ev(json!({}), bots, vec![])).unwrap();
    for _ in 0..3 {
        rt_poll(rt);
        rt.frame(0.0);
    }
}

fn set_edit(state: &mut State, key: &str, value: &str) {
    state.edits.insert(key.into(), TextEdit::new(value));
}

fn has_read(state: &State, route: &str) -> bool {
    state.actions.iter().any(|a| match a {
        Action::ReadPanel(p) => p == route,
        Action::Scoped { action, .. } => {
            matches!(action.as_ref(), Action::ReadPanel(p) if p == route)
        }
        _ => false,
    })
}

fn count_reads(state: &State, route: &str) -> usize {
    state
        .actions
        .iter()
        .filter(|a| match a {
            Action::ReadPanel(p) => p == route,
            Action::Scoped { action, .. } => {
                matches!(action.as_ref(), Action::ReadPanel(p) if p == route)
            }
            _ => false,
        })
        .count()
}

fn saved_prefs(receive: &mpsc::Receiver<Command>, only: Option<u32>) -> Value {
    receive
        .try_iter()
        .find_map(|c| match c {
            Command::Preferences { session, value } if only.is_none_or(|s| s == session) => {
                Some(value)
            }
            _ => None,
        })
        .unwrap()
}

fn runtime(state: State, size: (f32, f32)) -> rune::Runtime<State> {
    rune::Runtime::new(state, crate::view::view, size, rune::Env::new(false, 1.0))
}

fn settle(rt: &mut rune::Runtime<State>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn rt_poll(rt: &mut rune::Runtime<State>) {
    rt.update(|s, tx| {
        poll(s, 0.0, tx);
    });
}

#[test]
fn checklist_tracks_real_replies_and_keeps_the_result_outside_its_history() {
    fn snapshot(n: usize) -> Value {
        let live = n < 2;
        let mut rows = Vec::new();
        let mut items = Vec::new();
        for (i, title) in ["Read the inbox", "Prepare the report"].iter().enumerate() {
            let status = if i < n {
                "completed"
            } else if i == n {
                "in_progress"
            } else {
                "pending"
            };
            rows.push(json!([title, status, 0, []]));
            items.push(json!({"text":title,"status":status}));
        }
        let mut body = json!({
            "bot":{"id":"fixture-main"},
            "tasks":[{"id":"report","bot_id":"fixture-main","status":if live {"running"} else {"completed"}}],
            "entries":[
                {"id":1,"kind":"user_message","content":"Prepare a report","task_id":"report"},
                {"id":2,"kind":"task_event","task_id":"report","event":{"kind":"output","data":{"type":"item.updated","item":{"type":"todo_list","items":items}}}}
            ]
        });
        if live {
            body["thinking"] = json!([{"id":"report","bot_id":"fixture-main","plan":rows}]);
        } else {
            body["entries"].as_array_mut().unwrap().push(json!({
                "id":3,"kind":"task_event","task_id":"report","event":{"kind":"output",
                "data":{"type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"Report ready"}]}}}
            }));
        }
        body
    }
    for (width, reduced) in [(390.0, false), (1180.0, false), (320.0, true)] {
        let mut state = State::default();
        crate::fixtures::chat(&mut state);
        state.chat_view = 42;
        state.thread = None;
        let mut rt = runtime(state, (width, 800.0));
        rt.poll = Some(crate::view::poll_motion);
        rt.set_system_reduced_motion(reduced);
        let update = |rt: &mut rune::Runtime<State>, n| {
            rt.update(|s, tx| {
                assert!(apply_fixture_chat(
                    s,
                    42,
                    "fixture-main".into(),
                    None,
                    snapshot(n),
                    tx
                ));
            });
            rt.frame(0.0);
        };
        update(&mut rt, 0);
        settle(&mut rt);
        let id = "checklist-42-report";
        assert!(rt.find(id).is_none());
        let (x, y) = rt.find("chat-side-toggle").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        // The step at work is a pill on the trail; done, it draws in to a tick.
        let stop = format!("{id}-stop-0");
        let from = rt.presented(&stop).unwrap().0;
        update(&mut rt, 1);
        rt.frame(0.10);
        let during = rt.presented(&stop).unwrap().0;
        settle(&mut rt);
        let docked = rt.presented(&stop).unwrap().0;
        assert_eq!(docked[2], 20.0);
        if reduced {
            assert_eq!(during, docked);
        } else {
            assert!(
                from[2] > during[2] && during[2] > docked[2],
                "{from:?} {during:?} {docked:?}"
            );
        }
        assert!(rt.find(&format!("{id}-item-0")).is_none());
        assert!(rt.find(&format!("{id}-item-1")).is_some());
        update(&mut rt, 2);
        assert_eq!(rt.state.motion.landing.contains_key("report"), !reduced);
        if width == 1180.0 {
            let list = format!("{id}-list");
            assert!(rt.find(&list).is_some());
            rt.set_system_reduced_motion(true);
            rt.frame(0.0);
            assert!(rt.find(&list).is_none());
            assert!(rt.find(id).is_some());
            rt.update_if(|s, tx| crate::view::poll_motion(s, 0.0, tx));
            rt.set_system_reduced_motion(false);
            rt.frame(0.0);
            assert!(rt.find(&list).is_none());
        }
        for _ in 0..50 {
            rt.frame(0.02);
        }
        assert!(rt.state.motion.landing.is_empty());
        assert!(rt.find(&format!("{id}-list")).is_none());
        for open in [true, false] {
            let (x, y) = rt.find(id).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(&mut rt);
            assert_eq!(rt.find(&format!("{id}-item-0")).is_some(), open);
            assert_eq!(rt.find(&format!("{id}-item-1")).is_some(), open);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Report ready"))
            );
        }
    }
}

/// An edition's change, wanted as long as `.0` says. It opens another workbench.
pub(super) struct Change(pub(super) bool);
impl crate::hooks::ExtAction for Change {
    fn is_mutation(&self) -> bool {
        true
    }
    fn waits_for_computers(&self) -> bool {
        true
    }
    fn retires_dictation(&self) -> bool {
        true
    }
    fn is_current(&self, _: &State) -> bool {
        self.0
    }
    fn failed(&self, s: &mut State, error: &str) -> bool {
        s.notice = Some(error.into());
        true
    }
    fn mutate(&self, ctx: &mut crate::hooks::WorkerMutationContext<'_>) {
        ctx.request_workbench_switch(false, None);
    }
    fn run(
        &self,
        _: u32,
        _: Result<genmubot_client_core::Api, String>,
        _: crate::hooks::WorkerSpawner<'_>,
        _: Arc<dyn Fn(crate::hooks::HookEvent) + Send + Sync>,
    ) {
    }
}

#[test]
fn an_editions_change_is_dropped_refused_or_sent_as_it_says() {
    let change = |wanted| Action::Ext(Arc::new(Change(wanted)));
    let (mut state, bridge) = test_support::connected();

    // Nobody wants it any more: it goes without a word.
    state.dispatch(change(false));
    poll_once(&mut state);
    assert!(bridge.next_mutation().is_none());
    assert_eq!(
        (&state.notice, &state.error, state.busy),
        (&None, &None, false)
    );

    // A Bot is on its way to another computer.
    let busy = Some("有其他操作正在进行，请稍后重试。".to_owned());
    state.pending_computer_moves.insert("alpha".into(), 1);
    state.dispatch(change(true));
    poll_once(&mut state);
    assert!(bridge.next_mutation().is_none());
    assert_eq!(state.notice.take(), busy);
    assert_eq!(state.error.take(), busy);
    state.pending_computer_moves.clear();

    // It ends the dictation, and the next one finds its place taken.
    let scope = crate::composition::Scope::new(0, "alpha", None);
    state.pending_dictation = Some((1, scope));
    state.dispatch(change(true));
    state.dispatch(change(true));
    poll_once(&mut state);
    assert!(bridge.next_mutation().is_some() && bridge.next_mutation().is_none());
    assert!(state.pending_dictation.is_none());
    assert_eq!(state.notice, busy);
}

#[test]
fn a_page_answer_of_an_ended_session_changes_nothing() {
    for path in [
        "/genmu",
        "/settings",
        "/connectors",
        "/computers?bot=b",
        "/providers",
        "/providers?bot=b",
        "/providers?computer=studio",
        "/routines",
        "/routines/r-1/runs",
        "/memory/history?scope=shared",
        "/team/templates-saved",
        crate::view::panels::storage::BACKUPS,
        crate::view::panels::providers::TEAM_SYNC_NODES,
        crate::model::USAGE_LIMITS,
        USAGE_BUDGET,
        WAITING,
    ] {
        let mut state = State {
            backend_session: Some(8),
            ready: true,
            ..State::default()
        };
        state.panel_cache.insert(path.into(), json!({"kept": true}));
        for late in [Ok(json!({"late": true})), Err("late")] {
            assert!(!apply_ev(&mut state, panel_for(7, path, late)), "{path}");
            assert_eq!(state.panel_cache.len(), 1, "{path}");
            assert_eq!(state.panel_cache[path], json!({"kept": true}), "{path}");
            assert!(
                state.error.is_none() && state.waiting_retry.is_none(),
                "{path}"
            );
        }
    }

    // In its own session a list already on screen is replaced, the models of a team Bot too.
    let mut state = State {
        backend_session: Some(8),
        ..State::default()
    };
    let path = "/providers?bot=b";
    state.panel_cache.insert(path.into(), json!({"kept": true}));
    assert!(apply_ev(
        &mut state,
        panel_for(8, path, Ok(json!({"providers": []})))
    ));
    assert_eq!(state.panel_cache[path], json!({"providers": []}));
}

#[test]
fn a_failed_initial_github_preview_read_releases_the_task_cards_loading_marker() {
    let mut state = State {
        backend_session: Some(7),
        ..State::default()
    };
    let path = "/bots/b/turns/t/github-ci?url=https%3A%2F%2Fgithub.com%2Fo%2Fr%2Fpull%2F1&preview_only=true";
    state.panel_cache.insert(path.into(), Value::Null);
    assert!(apply_ev(
        &mut state,
        panel_for(7, path, Err("temporary read failure"))
    ));
    assert_eq!(state.panel_cache[path]["error"], "temporary read failure");
    assert!(state.error.is_none());
}

#[test]
fn a_following_portrait_updates_after_the_active_conversation_model_receipt() {
    use rune::{Env, Runtime};

    let state = State {
        fixture: true,
        backend_session: Some(7),
        selected: Some("alpha".into()),
        thread: Some("draft".into()),
        bots: vec![json!({
            "id": "alpha", "avatar_material": "portrait-auto-deepseek",
            "provider": "claude", "vendor": "deepseek", "model": "deepseek-v4-pro"
        })],
        ..State::default()
    };
    let mut rt = Runtime::new(
        state,
        |s, _| crate::art::avatar(s, &s.bots[0], 64.0, false),
        (150.0, 150.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("ai-portrait-deepseek").is_some());
    rt.update(|s, tx| {
        assert!(apply(
            s,
            Event::Ui(UiApply::state(|s| {
                apply_company_model_saved(
                    s,
                    7,
                    json!({
                        "bot": "alpha", "thread": "draft", "available": true,
                        "provider": "claude", "vendor": "anthropic", "model": "claude-opus-4"
                    }),
                )
            })),
            tx,
        ));
    });
    rt.frame(0.0);
    assert!(rt.find("ai-portrait-claude").is_some());
    assert!(rt.find("ai-portrait-deepseek").is_none());
    assert_eq!(
        rt.state.bots[0]["avatar_material"],
        "portrait-auto-deepseek"
    );
    assert!(rt.state.actions.is_empty());
}

#[test]
fn a_chat_read_point_only_acknowledges_the_loaded_uncovered_conversation() {
    let mut state = State {
        ready: true,
        selected: Some("b".into()),
        ..State::default()
    };
    assert!(shown_chat(&state, true).is_none());
    state.chat_read_point = Some(ChatReadPoint {
        tab: "".into(),
        cursor: 7,
    });
    assert!(shown_chat(&state, false).is_none());
    state.chat_away = true;
    assert!(shown_chat(&state, true).is_none());
    state.chat_away = false;
    state.stage.open = Some(crate::view::stage::COMPANY);
    assert!(shown_chat(&state, true).is_none());
    state.stage.open = None;
    state.panel = Some("settings".into());
    assert!(shown_chat(&state, true).is_none());
    state.panel = None;
    assert_eq!(shown_chat(&state, true).unwrap().1.cursor, 7);
    // Open discussion collaborations open directly in conversation and acknowledge unread.
    state.bots.push(json!({"id":"b","members":["one","two"]}));
    assert_eq!(shown_chat(&state, true).unwrap().1.cursor, 7);
    // Active commander boards hold unread acknowledgement until the user opens records or acts.
    state.bots[0]["room_mode"] = json!("commander");
    state.bots[0]["coordination"] = json!({
        "plan_id":"p1",
        "phase":"review",
        "commander":"one",
        "tasks":[{"bot_id":"two","title":"Ship","status":"completed"}]
    });
    assert!(shown_chat(&state, true).is_none());
    state.record_last_read_entry();
    assert!(!state.last_read_entries.contains_key("b"));
    crate::view::coordination::open_records(&mut state);
    assert_eq!(shown_chat(&state, true).unwrap().1.cursor, 7);
    assert_eq!(state.last_read_entries.get("b"), Some(&7));
    state.select_thread(Some("u-tanaka-b".into()));
    assert!(shown_chat(&state, true).is_none());
}

#[test]
fn reloading_after_a_team_scope_change_clears_the_old_private_entry() {
    let mut state = State {
        ready: true,
        selected: Some("b".into()),
        chat_view: 7,
        private_thread: Some("u-tanaka-b".into()),
        chat_read_point: Some(ChatReadPoint {
            tab: "u-tanaka-b".into(),
            cursor: 12,
        }),
        ..State::default()
    };
    let mut tx = Tx::default();
    assert!(!apply(
        &mut state,
        Event::ChatReloading { view: 6 },
        &mut tx
    ));
    assert_eq!(state.private_thread.as_deref(), Some("u-tanaka-b"));
    assert!(apply(&mut state, Event::ChatReloading { view: 7 }, &mut tx));
    assert!(state.private_thread.is_none() && state.chat_read_point.is_none());
}

#[test]
fn session_reset_allows_the_same_mail_approval_read_once_in_the_new_session() {
    use crate::mail_operations::{Folder, MailAction, MailStatus, Mailbox};

    let approval = json!({"id":"approval-entry","role":"approval","text":"修改邮件",
        "action":{"id":"approve-1","connector":"mail","payload_hash":"h","status":"pending",
            "request":{"method":"PATCH","path":"/box/messages/7","query":{"folder":"INBOX"},"body":{"seen":true}}}});
    let mut state = State {
        fixture: true,
        ready: true,
        backend_session: Some(7),
        selected: Some("alpha".into()),
        bots: vec![json!({"id":"alpha","name":"Main","main":true})],
        messages: vec![approval.clone()],
        ..State::default()
    };
    state.mail.session = Some(7);
    state.mail.boxes.insert(
        "box".into(),
        Mailbox {
            status: Some(MailStatus {
                address: Some("account-a@example.invalid".into()),
                ..Default::default()
            }),
            folders: vec![Folder {
                name: "INBOX".into(),
                label: "Inbox".into(),
                role: Some("inbox".into()),
            }],
            ..Default::default()
        },
    );
    let mut rt = runtime(state, (1120.0, 780.0));
    let mail_reads = |state: &State, session| {
        state
            .mail
            .actions
            .iter()
            .filter(|a| matches!(a, MailAction::ReadApproval { scope, ids: Some(ids) }
                if scope.session == session && scope.island == "box" && scope.folder == "INBOX" && ids == "7"))
            .count()
    };
    let frames = |rt: &mut rune::Runtime<State>| {
        for _ in 0..4 {
            rt.invalidate();
            rt.frame(0.0);
        }
    };
    frames(&mut rt);
    settle(&mut rt);
    let card = rt.find("approval-mail-change").unwrap();
    assert_eq!(mail_reads(&rt.state, 7), 1);
    let path = "/mail/box/messages?folder=INBOX&ids=7";
    assert!(rt.state.mail.boxes["box"].approval_reads.contains_key(path));
    rt.state.mail.actions.clear();
    frames(&mut rt);
    assert_eq!(
        mail_reads(&rt.state, 7),
        0,
        "frames must reuse the pending read"
    );

    rt.update(|state, tx| {
        assert!(apply(state, Event::SessionReset, tx));
        assert!(state.mail.boxes["box"].approval_reads.is_empty());
        assert!(state.mail.actions.is_empty());
        assert!(apply(state, Event::Connected(8), tx));
        assert!(state.mail.set_session(8));
        state.ready = true;
        state.selected = Some("alpha".into());
        state.replace_messages(vec![approval.clone()]);
    });
    frames(&mut rt);
    settle(&mut rt);
    assert_eq!(
        rt.find("approval-mail-change"),
        Some(card),
        "reset must read even when the card has not moved"
    );
    assert_eq!(
        mail_reads(&rt.state, 8),
        1,
        "the same path must read again after reset"
    );
    assert_eq!(mail_reads(&rt.state, 7), 0);
    rt.state.mail.actions.clear();
    frames(&mut rt);
    assert_eq!(
        mail_reads(&rt.state, 8),
        0,
        "the new session must also deduplicate frames"
    );
}

#[test]
fn successful_cat_claim_keeps_its_visible_entry_scene_through_the_bot_switch() {
    let state = State {
        fixture: true,
        ready: true,
        bots_loaded: true,
        backend_session: Some(4),
        selected: Some("main".into()),
        bots: vec![json!({"id":"main","name":"Main","main":true})],
        boot: json!({"_rune_fixture_animation":true}),
        images: Some(rune::ImageCache::new(std::sync::Arc::new(|| {}))),
        ..State::default()
    };
    let mut rt = runtime(state, (1180.0, 800.0));
    rt.poll = Some(poll);
    rt.frame(0.0);
    let cat = json!({"id":"cat","name":"小猫","special":"cat","avatar_shape":"shape_13"});
    rt.update(|s, tx| {
        let stale_cat = cat.clone();
        assert!(!apply(
            s,
            Event::Ui(UiApply::state(move |s| {
                apply_cat_claimed(s, 3, stale_cat, None)
            })),
            tx
        ));
        assert!(crate::art::cat_arrival(s, 1180.0, 800.0).is_none());
        let ok_cat = cat.clone();
        assert!(apply(
            s,
            Event::Ui(UiApply::state(move |s| {
                apply_cat_claimed(s, 4, ok_cat, None)
            })),
            tx
        ));
    });
    for frame in 0..270 {
        rt.frame(1.0 / 60.0);
        if frame == 72 || frame == 144 {
            let entry = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("cat-arrival"))
                .expect("successful claim must retain the entry while selecting its conversation");
            assert!(entry.rect[0] < 1180.0 && entry.rect[0] + entry.rect[2] > 0.0);
            assert!(entry.rect[1] >= 0.0 && entry.rect[1] + entry.rect[3] <= 800.0);
            assert_eq!(rt.state.selected.as_deref(), Some("cat"));
        }
    }
    assert!(
        rt.elements()
            .into_iter()
            .all(|e| e.key.as_deref() != Some("cat-arrival")),
        "the finite entry must expire after 4.2 seconds"
    );
}

pub(crate) fn connected() -> (State, mpsc::Receiver<Command>, mpsc::Sender<Event>) {
    let (commands, receive) = mpsc::channel();
    let (events, incoming) = mpsc::channel();
    let mut state = State {
        ready: true,
        selected: Some("alpha".into()),
        backend_session: Some(0),
        ..State::default()
    };
    state.attachment_ready.insert("alpha".into());
    state.bridge = Some(Bridge {
        commands: Arc::new(commands),
        events: incoming,
        events_pending: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        profile: None,
        last_snapshot_saved: Cell::new(None),
        last_preferences: Value::Null,
        last_preferences_fingerprint: None,
        last_prefs_check_commit: 0,
        next_prefs_check_time: 0.0,
        pending_draft_flush: None,
        unsent_kept: Cell::new(None),
        chat_read_sent: None,
        mail_draft_revision: None,
        cached_mail_drafts: RefCell::new(None),
        cached_mail_cache: RefCell::new(None),
        attempts: HashMap::new(),
        pending_operations: HashMap::new(),
        next_operation: 0,
        preferences_loaded: false,
        carry_setup_preferences: false,
        workbench: None,
        session: Some(0),
        control: lifecycle::Control::default(),
        worker: None,
    });
    (state, receive, events)
}
fn restored_preferences(session: u32, value: Value) -> Event {
    prefs_ev(session, "account-a", "primary-a", value)
}

fn sent(command: Command) -> (u64, String, String, String) {
    match command {
        Command::Send {
            operation,
            bot,
            sent,
            body,
            ..
        } => (
            operation,
            bot,
            sent,
            body["request_id"].as_str().unwrap().into(),
        ),
        _ => panic!("expected send"),
    }
}

#[test]
fn clicking_send_captures_the_target_before_a_bot_switch() {
    let (mut state, receive, _) = connected();
    state.composer = TextEdit::new("给 A 的消息");
    state.queue_send();
    state.drafts.insert("beta".into(), "给 B 的草稿".into());
    state.select_bot("beta".into());
    poll_once(&mut state);
    let (_, bot, content, _) = sent(receive.recv().unwrap());
    assert_eq!(bot, "alpha");
    assert_eq!(content, "给 A 的消息");
    assert_eq!(state.composer.text, "给 B 的草稿");
}

#[test]
fn changing_a_bots_computer_only_blocks_that_bots_send_and_settings() {
    use crate::bot_operations::{BotAction, BotError};

    let (mut state, receive, events) = connected();
    state.composer = TextEdit::new("Alpha draft");
    let move_alpha = BotAction::SetComputer {
        bot: "alpha".into(),
        computer: Some("studio".into()),
        copy: true,
    };
    state.dispatch(Action::BotOperation(move_alpha.clone()));
    poll_once(&mut state);
    assert!(!state.busy);
    let (session, operation) = receive
        .try_iter()
        .find_map(|command| match command {
            Command::Mutation {
                action: Action::BotOperation(BotAction::SetComputer { bot, .. }),
                session,
                operation,
                ..
            } if bot == "alpha" => Some((session, operation)),
            _ => None,
        })
        .unwrap();
    assert!(state.computer_move_pending("alpha"));

    let rejection = |attempt| Event::BotOperation {
        action: CapturedBotAction(move_alpha.clone()),
        result: Err(BotError {
            message: "Alpha move failed".into(),
            mutation_attempted: false,
            readback: None,
        }),
        move_receipt: Some((session, attempt)),
    };
    events.send(rejection(operation - 1)).unwrap();
    poll_once(&mut state);
    assert!(state.error.is_none());
    assert!(state.computer_move_pending("alpha"));

    state.queue_send();
    state.dispatch(Action::ChooseModel {
        id: "alpha".into(),
        body: json!({"model":"new-alpha-model"}),
    });
    state.dispatch(Action::BotOperation(BotAction::Rename {
        bot: "alpha".into(),
        name: "New Alpha".into(),
    }));
    poll_once(&mut state);
    assert_eq!(state.composer.text, "Alpha draft");
    assert!(
        receive
            .try_iter()
            .all(|command| !matches!(command, Command::Send { .. } | Command::Mutation { .. }))
    );

    state.select_bot("beta".into());
    state.chat_loading = false;
    state.attachment_ready.insert("beta".into());
    state.composer = TextEdit::new("Beta draft");
    state.queue_send();
    poll_once(&mut state);
    assert!(receive.try_iter().any(|command| matches!(
        command,
        Command::Send { bot, sent, .. } if bot == "beta" && sent == "Beta draft"
    )));
    events.send(rejection(operation)).unwrap();
    poll_once(&mut state);
    assert!(!state.computer_move_pending("alpha"));
    assert!(state.error.is_none());
    assert_eq!(state.composer.text, "");
    assert_eq!(
        state.pending_send.as_ref().map(|p| p.sent.as_str()),
        Some("Beta draft")
    );
    assert_eq!(state.drafts["alpha"], "Alpha draft");
}
#[test]
fn queued_send_never_crosses_a_backend_restart() {
    let (mut state, receive, events) = connected();
    state.composer = TextEdit::new("保留的旧会话草稿");
    state.queue_send();
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    send_ready(&events, "新会话");
    poll_once(&mut state);
    assert!(
        receive
            .try_iter()
            .all(|command| !matches!(command, Command::Send { .. }))
    );
    assert_eq!(state.composer.text, "保留的旧会话草稿");
    assert!(state.error.as_deref().unwrap().contains("手动重试"));
    assert!(!state.busy);
}
#[test]
fn uncertain_send_keeps_draft_and_id_until_an_explicit_retry() {
    let (mut state, receive, events) = connected();
    state.composer = TextEdit::new("不要丢失");
    state.queue_send();
    poll_once(&mut state);
    let (op, _, _, request) = sent(receive.recv().unwrap());
    events
        .send(Event::Finished {
            operation: op,
            reply: Err("结果未知".into()),
        })
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.composer.text, "不要丢失");
    assert!(receive.try_recv().is_err());
    state.queue_send();
    poll_once(&mut state);
    let (_, _, _, retry) = sent(receive.recv().unwrap());
    assert_eq!(request, retry);
}
#[test]
fn two_successful_identical_messages_are_two_distinct_requests() {
    let (mut state, receive, events) = connected();
    state.composer = TextEdit::new("再说一遍");
    state.queue_send();
    poll_once(&mut state);
    let (op, _, content, request) = sent(receive.recv().unwrap());
    events
        .send(Event::Sent {
            task_id: None,
            key: "alpha".into(),
            snapshot: Box::new(
                crate::composition::SendSnapshot::capture(
                    crate::composition::Scope::new(0, "alpha", None),
                    &content,
                    &[],
                    Default::default(),
                    Default::default(),
                )
                .unwrap(),
            ),
            sent: content,
            attachment_ids: vec![],
        })
        .unwrap();
    events
        .send(Event::Finished {
            operation: op,
            reply: Ok(()),
        })
        .unwrap();
    poll_once(&mut state);
    assert!(state.composer.text.is_empty());
    state.composer = TextEdit::new("再说一遍");
    state.queue_send();
    poll_once(&mut state);
    let (_, _, _, second) = sent(receive.recv().unwrap());
    assert_ne!(request, second);
}
#[test]
fn a_read_failure_does_not_unlock_a_pending_write_or_clear_the_chat() {
    let (mut state, _, events) = connected();
    state.messages = vec![json!({"id":"visible","text":"保留对话"})];
    state
        .bridge
        .as_mut()
        .unwrap()
        .pending_operations
        .insert(8, PendingOperation::Blocking);
    state.busy = true;
    events.send(Event::ReadError("读取超时".into())).unwrap();
    events
        .send(Event::Status {
            ready: false,
            message: "稍后重连".into(),
        })
        .unwrap();
    poll_once(&mut state);
    assert!(state.busy);
    assert_eq!(state.messages.len(), 1);
    events
        .send(Event::Finished {
            operation: 8,
            reply: Ok(()),
        })
        .unwrap();
    poll_once(&mut state);
    assert!(!state.busy);
}
#[test]
fn late_thread_close_only_cleans_its_original_bot() {
    let (mut state, _, events) = connected();
    state.selected = Some("beta".into());
    state.thread = Some("one".into());
    state.composer = TextEdit::new("B草稿");
    state.drafts.insert("alpha#one".into(), "A草稿".into());
    state.drafts.insert("beta#one".into(), "B草稿".into());
    state.thread_of.insert("alpha".into(), "one".into());
    state.thread_of.insert("beta".into(), "one".into());
    events
        .send(Event::Ui(UiApply::state(|s| {
            apply_thread_closed(
                s,
                0,
                crate::composition::Conversation::new("alpha", Some("one")),
            )
        })))
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.thread.as_deref(), Some("one"));
    assert_eq!(state.composer.text, "B草稿");
    assert!(!state.drafts.contains_key("alpha#one"));
    assert!(state.drafts.contains_key("beta#one"));
    assert!(!state.thread_of.contains_key("alpha"));
    assert_eq!(state.thread_of["beta"], "one");
}
#[test]
fn startup_does_not_overwrite_unread_preferences_with_defaults() {
    let (mut state, receive, events) = connected();
    poll_once(&mut state);
    assert!(receive.try_recv().is_err());
    events.send(restored_preferences(0, json!({"selected":"alpha","theme":"dark","language":"zh","drafts":{"alpha":"恢复草稿"},"pending":{"alpha":["new-tab"]}}))).unwrap();
    poll_once(&mut state);
    assert!(state.dark);
    assert_eq!(state.composer.text, "恢复草稿");
    assert_eq!(state.pending["alpha"], ["new-tab"]);
}
#[test]
fn a_late_chat_response_cannot_replace_another_bot() {
    let (mut state, _, events) = connected();
    state.messages = vec![json!({"id":"current","text":"当前"})];
    events
        .send(Event::ChatPrepared {
            view: state.chat_view,
            bot: "other".into(),
            thread: None,
            prepared: prepared_fixture(json!({"entries":[]})),
        })
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.messages[0]["id"], "current");
}
#[test]
fn only_the_current_chat_read_ends_loading_even_after_returning_to_the_same_bot() {
    let (mut state, _, _) = connected();
    let mut tx = Tx::default();
    let empty = |view, thread| Event::ChatPrepared {
        view,
        bot: "alpha".into(),
        thread,
        prepared: prepared_fixture(json!({"entries":[]})),
    };

    state.select_bot("alpha".into());
    let first = state.chat_view;
    state.select_bot("beta".into());
    state.select_bot("alpha".into());
    assert!(state.chat_loading);
    assert!(!apply(&mut state, empty(first, None), &mut tx));
    assert!(state.chat_loading);

    let current = state.chat_view;
    assert!(apply(&mut state, empty(current, None), &mut tx));
    assert!(!state.chat_loading && state.messages.is_empty());

    state.select_thread(Some("tab".into()));
    assert!(state.chat_loading);
    assert!(!apply(
        &mut state,
        Event::ChatReadFailed {
            view: current,
            error: "旧对话失败".into(),
        },
        &mut tx,
    ));
    assert!(state.chat_read_error.is_none());
    let tab = state.chat_view;
    assert!(apply(
        &mut state,
        Event::ChatReadFailed {
            view: tab,
            error: "稍后重试".into(),
        },
        &mut tx,
    ));
    assert!(!state.chat_loading);
    assert_eq!(state.chat_read_error.as_deref(), Some("稍后重试"));
    assert!(apply(&mut state, empty(tab, Some("tab".into())), &mut tx));
    assert!(state.chat_read_error.is_none());
}
#[cfg(unix)]
#[test]
fn isolated_profiles_reject_links_to_existing_data_files() {
    use std::os::unix::fs::symlink;
    let real = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let database = real.path().join("database");
    std::fs::write(&database, "production-sentinel").unwrap();
    let data = profile.path().join(".genmubot/data");
    std::fs::create_dir_all(&data).unwrap();
    symlink(&database, data.join("genmubot.sqlite3")).unwrap();
    assert!(isolated_profile(profile.path().into(), Some(real.path().into())).is_err());
    assert_eq!(
        std::fs::read_to_string(database).unwrap(),
        "production-sentinel"
    );
}
#[cfg(unix)]
#[test]
fn links_and_many_files_in_bot_workspaces_do_not_block_startup() {
    use std::os::unix::fs::symlink;
    let real = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let bin = profile
        .path()
        .join(".genmubot/data/bot-workspaces/bot/node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    symlink("../tool.js", bin.join("tool")).unwrap();
    for i in 0..50_001 {
        std::fs::write(bin.join(format!("f{i}")), "").unwrap();
    }
    assert!(isolated_profile(profile.path().into(), Some(real.path().into())).is_ok());
}
#[test]
fn path_segments_cannot_inject_a_query_or_fragment() {
    assert_eq!(
        crate::composition::encode("a?b#中文"),
        "a%3Fb%23%E4%B8%AD%E6%96%87"
    );
}

#[test]
fn an_approval_clicked_before_restart_cannot_be_sent_to_the_next_session() {
    let (mut state, receive, events) = connected();
    state.dispatch(Action::Approve {
        bot: "b".into(),
        id: "old-card".into(),
        payload_hash: "old-hash".into(),
        allow: true,
    });
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    events
        .send(Event::Status {
            ready: true,
            message: "new session".into(),
        })
        .unwrap();
    poll_once(&mut state);
    assert!(
        !receive
            .try_iter()
            .any(|command| matches!(command, Command::Mutation { .. }))
    );
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|error| error.contains("手动重试"))
    );
    assert!(!state.busy);
}

#[test]
fn mail_takeover_waits_for_rejection_and_preserves_the_draft_on_failure() {
    use crate::mail_operations::{Compose, DraftData, MailStatus, Mailbox};

    for (width, failure) in [
        (1120.0, None),
        (390.0, Some("这条邮件请求已经处理，无法接手。")),
        (1120.0, Some("后台连接已结束。")),
    ] {
        let (mut state, commands, events) = connected();
        state.fixture = true;
        state.settled = true;
        state.bots_loaded = true;
        state.bots = vec![json!({"id":"alpha","name":"Main","main":true})];
        state.islands = vec![json!({"id":"mail-1","kind":"mail","name":"Mail"})];
        state.mail.boxes.insert(
            "mail-1".into(),
            Mailbox {
                status: Some(MailStatus {
                    address: Some("owner@example.invalid".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let action = json!({
            "id":"letter","connector":"mail","status":"pending","payload_hash":"shown-hash","home":"alpha",
            "request":{"method":"POST","path":"/mail-1/send","body":{
                "to":"reader@example.invalid","subject":"周报","text":"请查收"
            }}
        });
        if width < 760.0 {
            state.selected = None;
            state.waiting = vec![action];
        } else {
            state.replace_messages(vec![json!({
                "id":"entry","role":"approval","text":"发邮件","action":action
            })]);
        }
        let mut rt = runtime(state, (width, 780.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        settle(&mut rt);
        let (x, y) = rt.find("edit-letter-letter").unwrap();
        rt.state.fixture = false;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt_poll(&mut rt);
        assert!(rt.state.mail.drafts.is_empty() && rt.state.panel.is_none());
        let Some(Command::Mutation {
            operation,
            session,
            action:
                Action::TakeMailApproval {
                    id,
                    payload_hash,
                    island,
                    draft,
                },
            ..
        }) = commands
            .try_iter()
            .find(|c| matches!(c, Command::Mutation { .. }))
        else {
            panic!("expected scoped mail approval rejection at width {width}");
        };
        assert_eq!(
            (id.as_str(), payload_hash.as_str()),
            ("letter", "shown-hash")
        );
        if failure.is_none() {
            events
                .send(Event::Ui(UiApply::state(move |s| {
                    apply_mail_approval_rejected(s, session, island, draft)
                })))
                .unwrap();
        } else {
            let own = DraftData {
                text: "自己的草稿".into(),
                ..Default::default()
            };
            rt.state.mail.drafts.insert(island, Compose::new(own));
        }
        let reply = failure.map_or(Ok(()), |e| Err(e.into()));
        events.send(Event::Finished { operation, reply }).unwrap();
        rt_poll(&mut rt);
        let text = rt.state.mail.drafts["mail-1"].data().text;
        assert_eq!(rt.state.error.as_deref(), failure);
        if failure.is_some() {
            assert!(rt.state.panel.is_none());
            assert_eq!(text, "自己的草稿");
            if width < 760.0 {
                rt.frame(0.0);
                assert!(rt.find("bot-error-toast").is_some());
            }
        } else {
            assert_eq!(rt.state.panel.as_deref(), Some(crate::view::mail::CARD));
            assert_eq!(text, "请查收");
        }
        assert!(!rt.state.busy);
    }
}

#[test]
fn explicit_quit_captures_the_latest_editor_only_after_preferences_loaded() {
    let (mut state, receive, _) = connected();
    state.composer = TextEdit::new("最后一次输入");
    flush_preferences(&state);
    assert!(receive.try_recv().is_err());
    state.bridge.as_mut().unwrap().preferences_loaded = true;
    flush_preferences(&state);
    match receive.recv().unwrap() {
        Command::Preferences { value, .. } => assert_eq!(value["drafts"]["alpha"], "最后一次输入"),
        _ => panic!("expected captured preferences"),
    }
}

fn composing(text: &str, word: &str) -> TextEdit {
    let mut edit = TextEdit::new(text);
    edit.set_caret(text.len());
    edit.ime(&rune::Ime::Preedit(
        word.into(),
        Some((0, word.len())),
        Vec::new(),
    ));
    edit
}

#[test]
fn what_is_typed_is_kept_when_the_app_quits_with_the_server_there_or_away() {
    use crate::mail_operations::{Compose, DraftData};
    for there in [true, false] {
        let (mut state, receive, _) = connected();
        let scope = pref_scope("account-a", "primary-a");
        let bridge = state.bridge.as_mut().unwrap();
        bridge.preferences_loaded = there;
        bridge.workbench = Some(WorkbenchConnection {
            scope: scope.clone(),
            connection: "primary-a".into(),
        });
        state.composer = composing("草稿", "ni");
        let mut letter = Compose::new(DraftData::default());
        letter.text = composing("信", "hao");
        state.mail.drafts.insert("mail-1".into(), letter);
        flush_preferences(&state);
        let value = match receive.recv().unwrap() {
            Command::Preferences { value, .. } if there => value,
            Command::Typed { scope: of, value } if !there && of == scope => value,
            _ => panic!("expected what was typed"),
        };
        assert_eq!(value["drafts"]["alpha"], "草稿ni");
        assert_eq!(value["mailDrafts"]["mail-1"]["text"], "信hao");
        // A phone only went to the background.
        assert_eq!(state.composer.text, "草稿");
        assert!(state.composer.preedit().is_some());
    }
}

#[test]
fn what_was_not_sent_is_kept_after_a_pause_and_let_go_once_it_is() {
    use genmubot_client_core::{collab::live::Replica, live::Link};
    let (mut state, receive, _) = connected();
    state.bridge.as_mut().unwrap().preferences_loaded = true;
    let kept = |state: &mut State, now: f64| {
        poll(state, now, &mut Tx::default());
        let saved = receive.try_iter().filter_map(|command| match command {
            Command::Preferences { value, .. } => Some(value.get("unsent").is_some()),
            _ => None,
        });
        saved.last()
    };
    assert_eq!(kept(&mut state, 0.0), Some(false));
    let page = json!({"kind": "page", "writable": true, "generation": "g", "state": "AAA="});
    let mut replica = Replica::join(&page).unwrap();
    replica.set("typed").unwrap();
    let link = Arc::new(Link::detached("mine/a.md", replica));
    state.documents.insert("mine/a.md".into(), link.clone());
    assert_eq!(kept(&mut state, 1.0), None, "it may be sent any moment");
    assert_eq!(kept(&mut state, 1.5), Some(true));
    assert_eq!(kept(&mut state, 3.0), None);
    {
        let mut shared = link.shared.lock().unwrap();
        let replica = shared.replica.as_mut().unwrap();
        replica.outgoing(None).unwrap();
        replica.posted();
    }
    assert_eq!(kept(&mut state, 4.0), None);
    assert_eq!(kept(&mut state, 4.5), Some(false));
}

#[test]
fn the_routine_filter_survives_reopen_and_reconnect_only_in_its_workbench() {
    use crate::view::panels::{
        self,
        routines::{self, Filter},
    };
    let (mut state, _commands, events) = connected();
    let disk = json!({"routineFilter":"paused"});
    send_reconnect(&events, 1, "a", "first", disk.clone());
    poll_once(&mut state);
    assert_eq!(state.routines.filter, Filter::Paused);
    routines::open(&mut state);
    let before = preferences_fingerprint(&state);
    state.routines.filter = Filter::Failing;
    assert_ne!(before, preferences_fingerprint(&state));
    panels::close(&mut state);
    routines::open(&mut state);
    assert_eq!(state.routines.filter, Filter::Failing);
    let mut restarted = State::default();
    apply_ev(&mut restarted, restored_preferences(0, saved(&state)));
    assert_eq!(restarted.routines.filter, Filter::Failing);
    send_reconnect(&events, 2, "a", "first", disk);
    poll_once(&mut state);
    assert_eq!(state.routines.filter, Filter::Failing);
    send_reconnect(&events, 3, "a", "second", json!({}));
    poll_once(&mut state);
    assert_eq!(state.routines.filter, Filter::All);
    state.routines.filter = Filter::Enabled;
    send_reconnect(
        &events,
        4,
        "b",
        "second",
        json!({"routineFilter":"removed"}),
    );
    poll_once(&mut state);
    assert_eq!(state.routines.filter, Filter::All);
}

#[test]
fn what_this_device_kept_is_taken_up_when_the_app_starts_and_not_after_a_reconnect() {
    let (mut state, _commands, events) = connected();
    let path = "mine/a.md";
    let kept = json!({"unsent": {"notes": {path: {"text": "half a comment"}}}});
    send_reconnect(&events, 1, "account-a", "primary-a", kept.clone());
    poll_once(&mut state);
    assert_eq!(state.pages[path].notes.edit.text, "half a comment");
    // Sent since: what is on disk is older than the app.
    state.pages.clear();
    send_reconnect(&events, 2, "account-a", "primary-a", kept);
    poll_once(&mut state);
    assert!(state.pages.is_empty());
}

#[test]
fn sign_out_queues_the_latest_draft_before_leaving_from_either_entry() {
    for panel in ["owner-menu", "settings"] {
        let (mut state, receive, _) = connected();
        state.bridge.as_mut().unwrap().preferences_loaded = true;
        state.panel = Some(panel.into());
        state.accounts = Some(vec![(2, "b@example.test".into(), None)]);
        state.composer = TextEdit::new("just typed, not sent or saved yet");
        state.dispatch(Action::AccountSignOut);
        poll_once(&mut state);
        let commands: Vec<_> = receive.try_iter().collect();
        let leaving = commands
            .iter()
            .position(|command| {
                matches!(
                    command,
                    Command::Mutation {
                        action: Action::AccountSignOut,
                        ..
                    }
                )
            })
            .expect("sign-out must be dispatched");
        assert!(leaving > 0);
        let Command::Preferences { session, value } = &commands[leaving - 1] else {
            panic!("the latest editor must be queued before sign-out")
        };
        assert_eq!(*session, 0);
        assert_eq!(
            value["drafts"]["alpha"],
            "just typed, not sent or saved yet"
        );
        assert!(value.get("mailDrafts").is_some());
        assert!(value.get("mailCache").is_some());
        assert_eq!(state.leave_after_sign_out, Some(2), "{panel}");
    }
}

#[test]
fn the_pr_count_per_repository_survives_restart_and_a_bad_one_is_dropped() {
    use genmubot_client_core::desktop_preferences::{
        workbench_preference_delta, workbench_preferences,
    };

    let mut state = State::default();
    let defaults = saved(&state);
    state.repositories.pr_count = Some(30);
    let selected = saved(&state);
    assert_eq!(
        workbench_preference_delta(Some(&defaults), &selected),
        json!({"projectUpdateCount":30})
    );

    crate::view::repositories::reset(&mut state);
    let preferences = workbench_preferences(&saved(&state));
    assert_eq!(preferences["projectUpdateCount"], 30);
    assert_eq!(
        workbench_preference_delta(Some(&selected), &preferences),
        json!({})
    );
    let stored = serde_json::to_string(&preferences).unwrap();
    let mut restarted = State::default();
    apply_ev(
        &mut restarted,
        restored_preferences(0, serde_json::from_str(&stored).unwrap()),
    );
    assert_eq!(restarted.repositories.pr_count, Some(30));
    for bad in [json!(0), json!(101), json!("30")] {
        let mut preferences = saved(&state);
        preferences["projectUpdateCount"] = bad;
        let mut restarted = State::default();
        apply_ev(&mut restarted, restored_preferences(0, preferences));
        assert_eq!(restarted.repositories.pr_count, None);
    }
}

#[test]
fn selected_threads_and_their_drafts_survive_bot_switches_and_restart() {
    let mut state = State::default();
    state.select_bot("alpha".into());
    state.select_thread(Some("saved-alpha".into()));
    state.composer = TextEdit::new("alpha thread draft");
    state.select_bot("beta".into());
    state.select_thread(Some("saved-beta".into()));
    state.composer = TextEdit::new("beta thread draft");
    state.select_bot("alpha".into());
    assert_eq!(state.thread.as_deref(), Some("saved-alpha"));
    assert_eq!(state.composer.text, "alpha thread draft");
    state.folded_groups.insert("work".into());

    let preferences = saved(&state);
    assert_eq!(
        preferences["threadOf"],
        json!({"alpha":"saved-alpha","beta":"saved-beta"})
    );
    let mut restarted = State::default();
    apply_ev(&mut restarted, restored_preferences(0, preferences));
    assert_eq!(restarted.selected.as_deref(), Some("alpha"));
    assert_eq!(restarted.thread.as_deref(), Some("saved-alpha"));
    assert_eq!(restarted.composer.text, "alpha thread draft");
    assert!(restarted.folded_groups.contains("work"));
    assert!(matches!(
        restarted.actions.as_slice(),
        [Action::SelectBot(id, Some(tab), _)] if id == "alpha" && tab == "saved-alpha"
    ));
    restarted.select_bot("beta".into());
    assert_eq!(restarted.thread.as_deref(), Some("saved-beta"));
    assert_eq!(restarted.composer.text, "beta thread draft");
    restarted.select_thread(None);
    assert!(saved(&restarted)["threadOf"].get("beta").is_none());
    restarted.select_bot("alpha".into());
    restarted.select_bot("beta".into());
    assert!(restarted.thread.is_none());
}

#[test]
fn snapshots_leave_a_fresh_profile_unselected_until_the_user_picks_a_bot() {
    let snapshot = || {
        snap_ev(
            Value::Null,
            vec![json!({"id":"main","main":true}), json!({"id":"alpha"})],
            vec![],
        )
    };
    let mut state = State::default();
    apply_ev(&mut state, snapshot());
    assert!(state.selected.is_none() && state.actions.is_empty());

    state.select_bot("alpha".into());
    state.actions.clear();
    apply_ev(&mut state, snapshot());
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert!(state.actions.is_empty());
}

#[test]
fn the_one_widget_a_bot_saves_opens_beside_the_chat() {
    let snapshot = |islands: &[(&str, &str)]| {
        snap_ev(
            Value::Null,
            vec![json!({"id":"main","main":true})],
            islands
                .iter()
                .map(|(id, version)| {
                    json!({"id": id, "name": "天气", "bot_id": "main", "version": version})
                })
                .collect(),
        )
    };
    let shown = |state: &State, id: &str| crate::view::island_dock::is_shown(state, id);
    let mut state = State {
        selected: Some("main".into()),
        ..State::default()
    };
    apply_ev(&mut state, snapshot(&[("old", "v1")]));
    assert!(
        !shown(&state, "old"),
        "the first list is what was already there"
    );
    apply_ev(&mut state, snapshot(&[("old", "v1"), ("new", "v1")]));
    assert!(shown(&state, "new"));
    apply_ev(&mut state, snapshot(&[("old", "v2"), ("new", "v1")]));
    assert!(
        shown(&state, "old"),
        "a changed one opens as a new one does"
    );
    apply_ev(
        &mut state,
        snapshot(&[("old", "v2"), ("new", "v1"), ("a", "v1"), ("b", "v1")]),
    );
    assert!(
        !shown(&state, "a") && !shown(&state, "b"),
        "several at once stay bookmarks"
    );
    let marked = ["a", "b"].map(String::from);
    assert_eq!(state.island_dock.fresh, marked.into());
}

#[test]
fn a_saved_widget_that_does_not_open_by_itself_marks_its_bookmark() {
    for (case, selected, width, hidden) in [
        ("another Bot's chat", Some("main"), 1180.0, false),
        ("a group with that Bot", Some("room"), 1180.0, false),
        ("no chat", None, 1180.0, false),
        ("its own chat on a phone", Some("helper"), 390.0, false),
        ("its own chat, widgets hidden", Some("helper"), 1180.0, true),
    ] {
        let (mut state, _commands, _events) = connected();
        state.settled = true;
        state.selected = selected.map(str::to_owned);
        state.island_dock.collapsed = hidden;
        let mut rt = runtime(state, (width, 800.0));
        rt.frame(0.0);
        for islands in [
            vec![],
            vec![json!({"id":"new","name":"天气","bot_id":"helper","version":"v1"})],
        ] {
            let bots = vec![
                json!({"id":"main","main":true}),
                json!({"id":"helper"}),
                json!({"id":"room","provider":"room","members":["main","helper"]}),
            ];
            rt.update(|s, _| {
                apply_ev(s, snap_ev(Value::Null, bots, islands));
            });
        }
        assert_eq!(rt.state.selected.as_deref(), selected, "{case}");
        let shown = crate::view::island_dock::is_shown(&rt.state, "new");
        assert!(!shown && rt.state.island_dock.collapsed == hidden, "{case}");
        assert!(rt.state.island_dock.fresh.contains("new"), "{case}");
    }
}

#[test]
fn a_new_mark_lasts_until_the_widget_is_opened_deleted_or_left_with_its_account() {
    let bots = || vec![json!({"id":"alpha","main":true}), json!({"id":"helper"})];
    let widget = |version: &str, data: &str| json!({"id":"new","name":"天气","bot_id":"helper","version":version,"data_version":data});
    let (mut state, _commands, events) = connected();
    state.settled = true;
    let mut rt = runtime(state, (1180.0, 800.0));
    let list = |rt: &mut rune::Runtime<State>, islands: Vec<Value>| {
        events.send(snap_ev(json!({}), bots(), islands)).unwrap();
        rt_poll(rt);
        rt.frame(0.0);
        rt_poll(rt);
        rt.state.island_dock.fresh.contains("new")
    };
    let connect = |rt: &mut rune::Runtime<State>, session: u32, owner: &str| {
        let preferences = json!({"selected":"alpha"});
        send_reconnect(&events, session, owner, "primary-a", preferences);
        send_ready(&events, "connected");
        rt_poll(rt);
    };
    connect(&mut rt, 1, "account-a");
    assert!(!list(&mut rt, vec![widget("v1", "a")]), "the first list");
    assert!(!list(&mut rt, vec![widget("v1", "b")]), "only its data");
    assert!(list(&mut rt, vec![widget("v2", "b")]), "changed code");
    connect(&mut rt, 2, "account-a");
    assert!(list(&mut rt, vec![widget("v2", "c")]), "the same account");
    for key in ["island-bookmark-new", "island-minimize-new"] {
        settle(&mut rt);
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        assert!(!list(&mut rt, vec![widget("v2", "d")]), "{key}");
    }
    assert!(list(&mut rt, vec![widget("v3", "d")]), "changed again");
    assert!(!list(&mut rt, vec![]), "deleted");
    assert!(list(&mut rt, vec![widget("v3", "d")]), "made again");
    connect(&mut rt, 3, "account-b");
    assert!(!list(&mut rt, vec![widget("v3", "d")]), "another account");
}

#[test]
fn snapshots_keep_valid_saved_bot_selections_and_clear_missing_ones() {
    let mut state = State::default();
    apply_ev(
        &mut state,
        restored_preferences(0, json!({"selected":"alpha","drafts":{"alpha":"未发送"}})),
    );
    state.actions.clear();
    let main = json!({"id":"main","main":true});
    apply_ev(
        &mut state,
        snap_ev(
            Value::Null,
            vec![main.clone(), json!({"id":"alpha"})],
            vec![],
        ),
    );
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert_eq!(state.composer.text, "未发送");
    assert!(state.actions.is_empty());

    apply_ev(&mut state, snap_ev(Value::Null, vec![main], vec![]));
    assert!(state.selected.is_none());
    assert_eq!(state.drafts["alpha"], "未发送");
    assert!(matches!(state.actions.as_slice(), [Action::DeselectBot]));
    assert!(saved(&state)["selected"].is_null());
}

#[test]
fn hiding_the_selected_bot_keeps_its_draft_and_deselects_the_worker() {
    use crate::bot_operations::{BotAction, BotResult, Effect, Resource};
    let (mut state, receive, _) = connected();
    state.bots = vec![json!({"id":"main","main":true}), json!({"id":"alpha"})];
    state.composer = TextEdit::new("隐藏后仍保留");
    let hidden = json!({"id":"alpha","hidden":true});
    apply_ev(
        &mut state,
        Event::BotOperation {
            action: CapturedBotAction(BotAction::SetHidden {
                bot: "alpha".into(),
                hidden: true,
            }),
            move_receipt: None,
            result: Ok(BotResult {
                resource: Resource::Bot("alpha".into()),
                value: hidden.clone(),
                effect: Effect::Updated,
                readback: Some(Ok(hidden.clone())),
                refresh_workbench: true,
            }),
        },
    );
    apply_ev(
        &mut state,
        Event::Snapshot {
            boot: Value::Null,
            bots: vec![json!({"id":"main","main":true}), hidden],
            groups: vec![],
            islands: vec![],
        },
    );
    assert!(state.selected.is_none());
    assert_eq!(state.drafts["alpha"], "隐藏后仍保留");
    assert_eq!(saved(&state)["selectionCleared"], true);
    poll_once(&mut state);
    assert!(
        receive
            .try_iter()
            .any(|command| matches!(command, Command::Action(Action::Scoped {action,..}) if matches!(action.as_ref(),Action::DeselectBot)))
    );
}

#[test]
fn cat_claim_applies_only_in_its_session_and_restores_the_existing_bot() {
    let (mut state, receive, events) = connected();
    state.bots_loaded = true;
    let visible = json!({"id":"cat","name":"小灰","special":"cat","hidden":false,
        "avatar_shape":"shape_13","avatar_body":"#8a8f9c","avatar_face":"#f4f5f7"});
    let mut hidden = visible.clone();
    hidden["hidden"] = true.into();
    state.bots = vec![json!({"id":"alpha"}), hidden.clone()];
    state.composer = TextEdit::new("保留另一只 Bot 的草稿");
    state.dispatch(Action::ClaimCat {
        name: "小猫".into(),
        question: Some("报错：连不上".into()),
    });
    poll_once(&mut state);
    let operation = receive
        .try_iter()
        .find_map(|command| match command {
            Command::Mutation {
                session: 0,
                operation,
                action:
                    Action::ClaimCat {
                        name,
                        question: Some(q),
                    },
                ..
            } if name == "小猫" && q == "报错：连不上" => Some(operation),
            _ => None,
        })
        .unwrap();

    let stale_visible = visible.clone();
    events
        .send(Event::Ui(UiApply::state(move |s| {
            apply_cat_claimed(s, 1, stale_visible, Some("stale".into()))
        })))
        .unwrap();
    events
        .send(Event::Finished {
            operation,
            reply: Err("结果未知".into()),
        })
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert_eq!(state.bots[1], hidden);
    assert_eq!(state.error.as_deref(), Some("结果未知"));
    assert!(!state.busy);

    let ok_visible = visible.clone();
    events
        .send(Event::Ui(UiApply::state(move |s| {
            apply_cat_claimed(s, 0, ok_visible, Some("报错：连不上".into()))
        })))
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.selected.as_deref(), Some("cat"));
    assert_eq!(state.bots, vec![json!({"id":"alpha"}), visible]);
    assert_eq!(state.drafts["alpha"], "保留另一只 Bot 的草稿");
    assert!(state.composer.text.is_empty());
    assert!(receive.try_iter().any(
        |c| matches!(c, Command::Send { body, bot, .. } if bot == "cat" && body["content"] == "报错：连不上")
    ));

    events.send(Event::SessionReset).unwrap();
    poll_once(&mut state);
    assert!(!state.bots_loaded);
}

#[test]
fn hiding_another_bot_does_not_change_the_current_conversation() {
    use crate::bot_operations::{BotAction, BotResult, Effect, Resource};
    let (mut state, _, _) = connected();
    state.composer = TextEdit::new("保留在当前聊天");
    apply_ev(
        &mut state,
        Event::BotOperation {
            action: CapturedBotAction(BotAction::SetHidden {
                bot: "beta".into(),
                hidden: true,
            }),
            move_receipt: None,
            result: Ok(BotResult {
                resource: Resource::Bot("beta".into()),
                value: json!({"hidden":true}),
                effect: Effect::Updated,
                readback: None,
                refresh_workbench: true,
            }),
        },
    );
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert_eq!(state.composer.text, "保留在当前聊天");
}

#[test]
fn mail_draft_is_restored_and_saved_without_the_login_secret() {
    let (mut state, receive, events) = connected();
    let draft = crate::mail_operations::DraftData {
        to: "synthetic@example.invalid".into(),
        subject: "草稿".into(),
        text: "未发送".into(),
        folder: "INBOX".into(),
        ..Default::default()
    };
    events
        .send(restored_preferences(
            0,
            json!({ "mailDrafts": { "mail-1": draft } }),
        ))
        .unwrap();
    state.mail.login.password = TextEdit::new("synthetic-password").secure();
    poll_once(&mut state);
    assert_eq!(state.mail.drafts["mail-1"].text.text, "未发送");
    let Command::Preferences { value: initial, .. } = receive.recv().unwrap() else {
        panic!("missing preferences");
    };
    assert_eq!(initial["mailDrafts"]["mail-1"]["text"], "未发送");
    assert!(!initial.to_string().contains("synthetic-password"));

    let draft = state.mail.drafts.get_mut("mail-1").unwrap();
    draft.text = TextEdit::new("更新的草稿");
    draft.changed();
    poll_once(&mut state);
    let Command::Preferences { value: updated, .. } = receive.recv().unwrap() else {
        panic!("missing updated preferences");
    };
    assert_eq!(updated["mailDrafts"]["mail-1"]["text"], "更新的草稿");
}

#[test]
fn changing_owner_or_primary_discards_business_drafts_before_restoring_preferences() {
    use crate::composition::{Conversation, Mentions};
    for (owner, primary) in [("account-b", "primary-a"), ("account-a", "primary-b")] {
        let (mut state, receive, events) = connected();
        events
            .send(restored_preferences(0, json!({"selected":"alpha"})))
            .unwrap();
        poll_once(&mut state);
        receive.try_iter().for_each(drop);
        state.composer = TextEdit::new("A private chat");
        for (key, value) in [
            ("general-memory-append", "A private append"),
            ("general-memory-text", "A private edit"),
            ("general-memory-base", "A private base"),
            ("general-memory-section", "0"),
            ("provider-key", "A private provider"),
            ("new-bot-name", "A private bot"),
        ] {
            set_edit(&mut state, key, value);
        }
        state.waiting = vec![json!({"id":"a-private-approval","home":"alpha"})];
        state.waiting_retry = Some((Instant::now(), 1));
        state.mail.open("same-mail-id".into());
        state.mail.start_compose();
        state.mail.compose_mut().unwrap().text = TextEdit::new("A private mail");
        state.mail.notice = Some("A private notice".into());
        state.mail.confirmation = Some(crate::mail_operations::Confirmation::DiscardDraft(
            "same-mail-id".into(),
        ));
        state.mail.activate(Some("another-mail".into()));
        state.bot_details.confirm =
            Some(crate::view::bot_details::Confirmation::DeleteBot { files: false });
        let conversation = Conversation::new("alpha", None);
        state
            .composition
            .set_mentions(
                conversation.clone(),
                Some(Mentions {
                    plugins: Some(vec!["private-plugin".into()]),
                    ..Default::default()
                }),
            )
            .unwrap();
        state
            .bridge
            .as_mut()
            .unwrap()
            .attempts
            .insert("alpha".into(), ("A content".into(), "A request".into()));
        send_reconnect(&events, 1, owner, primary, json!({"selected":"alpha"}));
        poll_once(&mut state);
        assert!(state.edits.is_empty());
        assert!(state.waiting.is_empty() && state.waiting_retry.is_none());
        assert!(state.composer.text.is_empty() && state.mail.drafts.is_empty());
        assert!(state.mail.current.is_none() && state.mail.uis.is_empty());
        assert!(state.mail.boxes.is_empty() && state.mail.notice.is_none());
        assert!(state.mail.confirmation.is_none() && state.bot_details.confirm.is_none());
        assert_eq!(
            state.composition.references(&conversation),
            Default::default()
        );
        assert!(state.bridge.as_ref().unwrap().attempts.is_empty());
        let saved = saved_prefs(&receive, Some(1));
        assert_eq!(saved["mailDrafts"], json!({}));
        assert_eq!(saved["drafts"], json!({}));
        assert!(!saved.to_string().contains("A private"));
    }
}

#[test]
fn connector_widget_search_is_cleared_only_when_owner_or_primary_changes() {
    use rune::{Ime, Key, KeyEvent, Mods};

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        settle(rt);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    };
    let notion_reads = |receive: &mpsc::Receiver<Command>| {
        receive
            .try_iter()
            .filter_map(|command| {
                let Command::Action(action) = command else {
                    return None;
                };
                let action = match action {
                    Action::Scoped { action, .. } => *action,
                    action => action,
                };
                match action {
                    Action::ReadPanel(path) if path.starts_with("/connector-widgets/notion?") => {
                        Some(path)
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>()
    };
    let path = "/connector-widgets/notion?q=A+private+search";
    // What the widget reads before anything is searched: the pages opened lately.
    let recent = "/connector-widgets/notion?q=";
    for (owner, primary, changed) in [
        ("account-b", "primary-a", true),
        ("account-a", "primary-b", true),
        ("account-a", "primary-a", false),
    ] {
        let (mut state, receive, events) = connected();
        events
            .send(restored_preferences(0, json!({"selected":"alpha"})))
            .unwrap();
        poll_once(&mut state);
        receive.try_iter().for_each(drop);
        state.bots = vec![json!({"id":"alpha","name":"Main","main":true})];
        state.bots_loaded = true;
        state.settled = true;
        let islands = vec![json!({"id":"notion","kind":"notion","name":"Notion"})];
        state.islands = islands.clone();
        let mut rt = runtime(state, (1180.0, 800.0));
        click(&mut rt, "island-bookmark-notion");
        click(&mut rt, "notion-search/value/input");
        rt.ime(Ime::Commit("A private search".into()));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        // Keep an unsubmitted edit distinct from the last submitted search.
        rt.ime(Ime::Commit(" draft".into()));
        rt.frame(0.0);
        assert!(rt.state.connector_widgets.reading.contains(path));
        rt.update(|s, tx| {
            poll(s, 0.0, tx);
            s.connector_widgets.adding = Some("calendar".into());
        });
        assert_eq!(notion_reads(&receive), [recent, path]);
        // The new scope can contain the same widget id and saved layout.
        let preferences = saved(&rt.state);

        send_reconnect(&events, 1, owner, primary, preferences);
        rt_poll(&mut rt);
        assert!(rt.state.connector_widgets.reading.is_empty());
        assert_eq!(
            rt.state.connector_widgets.adding.as_deref(),
            if changed { None } else { Some("calendar") },
            "pending additions belong to {owner}/{primary}"
        );

        send_ready(&events, "connected");
        events
            .send(snap_ev(
                json!({}),
                vec![json!({"id":"alpha","name":"Main","main":true})],
                islands,
            ))
            .unwrap();
        rt_poll(&mut rt);
        rt.frame(0.0);
        assert!(rt.find("notion-search/value/input").is_some());
        assert_eq!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("A private search draft")),
            !changed,
            "the live query must follow the business scope {owner}/{primary}"
        );
        rt_poll(&mut rt);
        let reads = notion_reads(&receive);
        if changed {
            assert_eq!(
                reads,
                [recent],
                "a new scope must not receive the old query"
            );
        } else {
            assert_eq!(reads, [path], "the same scope can reload its last search");
        }
    }
}

#[test]
fn an_app_connected_from_new_widget_brings_its_widget_once() {
    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        settle(rt);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    };
    let snapshot = |bot: &str, connected: &[&str], widgets: &[&str]| {
        let connectors = ["calendar", "notion"].map(|id| {
            let status = if connected.contains(&id) {
                "connected"
            } else {
                "disconnected"
            };
            json!({"id":id,"name":id,"auth":"mcp","status":status,"fields":[]})
        });
        let widgets = widgets
            .iter()
            .map(|kind| json!({"id":format!("{kind}-widget"),"kind":kind,"name":kind}))
            .chain([json!({"id":"note","name":"Note","version":"v1"})]);
        snap_ev(
            json!({"connectors":connectors}),
            vec![json!({"id":"alpha","name":bot,"main":true})],
            widgets.collect(),
        )
    };
    for size in [(1180.0, 800.0), (390.0, 844.0)] {
        let (mut state, receive, events) = connected();
        state.selected = None;
        let changes = || {
            receive
                .try_iter()
                .filter_map(|command| match command {
                    Command::Mutation {
                        operation, action, ..
                    } => Some((operation, action)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let saved = |operation| {
            let reply = Ok(());
            events.send(Event::Finished { operation, reply }).unwrap();
        };
        let mut rt = runtime(state, size);
        events.send(restored_preferences(0, json!({}))).unwrap();
        events.send(snapshot("Main", &[], &[])).unwrap();
        rt_poll(&mut rt);
        if size.0 < 760.0 {
            click(&mut rt, "tab-widgets");
        }

        let mut had = Vec::new();
        for kind in ["calendar", "notion"] {
            click(&mut rt, "island-add");
            click(&mut rt, &format!("island-connect-{kind}"));
            // A Bot at work changes the lists while the owner signs in with the browser.
            events.send(snapshot("Busy", &had, &had)).unwrap();
            rt_poll(&mut rt);
            settle(&mut rt);
            assert!(rt.find("connection-primary").is_some(), "{kind} {size:?}");
            assert!(changes().is_empty());

            // The app is connected just as another change goes out, so its widget waits.
            let connected = [&had[..], &[kind]].concat();
            rt.update(|s, _| s.dispatch(Action::ClearIsland("note".into())));
            events.send(snapshot("Main", &connected, &had)).unwrap();
            rt_poll(&mut rt);
            let sent = changes();
            let [(other, Action::ClearIsland(_))] = &sent[..] else {
                panic!("{kind} {size:?}: {} changes", sent.len());
            };
            rt_poll(&mut rt);
            assert!(changes().is_empty());
            saved(*other);
            // "New widget" does not hold it back: the next app can be chosen there.
            if size.0 > 760.0 {
                click(&mut rt, "island-add");
            }
            rt_poll(&mut rt);
            let sent = changes();
            let [(added, Action::CreateConnectorIsland(new))] = &sent[..] else {
                panic!("{kind} {size:?}: {} changes", sent.len());
            };
            assert_eq!(new, kind);
            if size.0 > 760.0 {
                click(&mut rt, "panel-close");
            }

            had = connected;
            let list = || events.send(snapshot("Main", &had, &had)).unwrap();
            if size.0 > 760.0 {
                list();
                rt_poll(&mut rt);
            }
            events
                .send(Event::Ui(UiApply::connector_added(0, new.clone())))
                .unwrap();
            saved(*added);
            if size.0 < 760.0 {
                list();
            }
            rt_poll(&mut rt);
            rt_poll(&mut rt);
            settle(&mut rt);
            let pane = format!("island-pane-{kind}-widget");
            assert!(rt.find(&pane).is_some(), "{kind} {size:?}");
            assert!(changes().is_empty());
        }
    }
}

#[test]
fn new_lists_close_market_only_when_the_team_is_gone() {
    use crate::view::{market::sheet, stage};
    let (mut state, _commands, _events) = connected();
    let mut stays = |team: Value| {
        sheet::open(&mut state, sheet::APPS);
        apply_ev(&mut state, snap_ev(json!({"team":team}), vec![], vec![]));
        stage::shows(&state, stage::MARKET)
    };
    assert!(stays(json!(null)));
    assert!(stays(json!({"admin":true})));
    assert!(!stays(json!(null)));
}

#[test]
fn connector_widget_reply_from_previous_session_cannot_consume_current_read() {
    let path = "/connector-widgets/notion?q=shared+query";
    for old_reply in [
        Ok(json!({"pages":[{"title":"Previous scope"}]})),
        Err("previous session ended".into()),
    ] {
        let (mut state, _, events) = connected();
        events.send(restored_preferences(0, json!({}))).unwrap();
        poll_once(&mut state);
        state.connector_widgets.reading.insert(path.into());
        send_reconnect(&events, 1, "account-b", "primary-a", json!({}));
        poll_once(&mut state);
        // The new scope has started its own read of exactly the same path.
        state.connector_widgets.reading.insert(path.into());
        let send_read = |session, value| {
            let path = path.to_owned();
            events
                .send(Event::Ui(UiApply::state(move |s| {
                    apply_connector_widget_read(s, session, path, value)
                })))
                .unwrap();
        };
        send_read(0, old_reply.clone());
        poll_once(&mut state);
        assert!(state.connector_widgets.reading.contains(path));
        assert!(!state.panel_cache.contains_key(path));

        let current = json!({"pages":[{"title":"Current scope"}]});
        send_read(1, Ok(current.clone()));
        poll_once(&mut state);
        assert!(!state.connector_widgets.reading.contains(path));
        assert_eq!(state.panel_cache[path], current);

        send_read(0, old_reply);
        poll_once(&mut state);
        assert_eq!(state.panel_cache[path], current);
    }
}

/// Words typed while the server is away or starts again stay, with the caret and the keyboard.
#[test]
fn a_lost_connection_leaves_the_keyboard_in_the_message_box() {
    let home = tempfile::tempdir().unwrap();
    let prefs = genmubot_client_core::Preferences::load(Some(home.path())).unwrap();
    let mut value = prefs.navigation(&pref_scope("account-a", "primary-a"));
    value["selected"] = json!("alpha");
    let (state, receive, events) = connected();
    let mut rt = runtime(state, (1280.0, 860.0));
    sign_in(&mut rt, &events, 1, "a", &value);
    let lost = |events: &mpsc::Sender<Event>| {
        let message = "offline".into();
        events
            .send(Event::Status {
                ready: false,
                message,
            })
            .unwrap();
    };
    let type_on = |rt: &mut rune::Runtime<State>, words: &str| {
        rt_poll(rt);
        rt.frame(0.0);
        for c in words.chars() {
            rt.key(rune::KeyEvent {
                key: rune::Key::Text(c.to_string()),
                mods: Default::default(),
            });
            rt.frame(0.0);
        }
    };
    rt.update(|s, _| s.composer.focused = true);
    type_on(&mut rt, "one ");
    lost(&events);
    type_on(&mut rt, "two ");
    send_ready(&events, "connected");
    type_on(&mut rt, "three ");
    events.send(Event::SessionReset).unwrap();
    lost(&events);
    type_on(&mut rt, "four ");
    rt.state.composer.set_selection(4, 4);
    sign_in(&mut rt, &events, 2, "a", &value);
    type_on(&mut rt, "and ");
    assert_eq!(rt.state.composer.text, "one and two three four ");
    assert!(rt.state.panel.is_none());
    let sent = |command| matches!(command, Command::Send { .. });
    assert!(!receive.try_iter().any(sent));
}

#[test]
fn same_scope_reconnect_keeps_live_mail_chat_and_settings_edits() {
    let (mut state, receive, events) = connected();
    let stored = json!({"selected":"alpha", "drafts":{"alpha":"old disk chat"}, "mailDrafts":{
        "mail-1": crate::mail_operations::DraftData { text: "old disk mail".into(), ..Default::default() }
    }});
    events
        .send(restored_preferences(0, stored.clone()))
        .unwrap();
    poll_once(&mut state);
    receive.try_iter().for_each(drop);
    state.composer = TextEdit::new("new live chat");
    state.mail.drafts.get_mut("mail-1").unwrap().text = TextEdit::new("new live mail");
    set_edit(&mut state, "general-memory-text", "new live memory");
    set_edit(&mut state, "vendor-name-vendor1", "new live provider");
    let secret_keys = [
        "vendor-key-vendor1",
        "vendor-confirm-vendor1",
        "vendor-sync-node-key",
        "provider-key-opencode",
    ];
    for key in secret_keys {
        set_edit(&mut state, key, "unsaved");
    }
    state.bridge.as_mut().unwrap().attempts.insert(
        "alpha".into(),
        ("unchanged content".into(), "same request".into()),
    );
    send_reconnect(&events, 1, "account-a", "primary-a", stored);
    poll_once(&mut state);
    assert_eq!(state.composer.text, "new live chat");
    assert_eq!(state.mail.drafts["mail-1"].text.text, "new live mail");
    assert_eq!(state.edits["general-memory-text"].text, "new live memory");
    assert_eq!(state.edits["vendor-name-vendor1"].text, "new live provider");
    for key in secret_keys {
        assert!(!state.edits.contains_key(key));
    }
    assert_eq!(
        state.bridge.as_ref().unwrap().attempts["alpha"].1,
        "same request"
    );
    let saved = saved_prefs(&receive, Some(1));
    assert_eq!(saved["mailDrafts"]["mail-1"]["text"], "new live mail");
    assert_eq!(saved["drafts"]["alpha"], "new live chat");
}

#[test]
fn same_scope_reconnect_keeps_drafts_too_long_to_save() {
    let (mut state, receive, events) = connected();
    let stored = json!({"selected":"alpha"});
    events
        .send(restored_preferences(0, stored.clone()))
        .unwrap();
    poll_once(&mut state);
    let long = "x".repeat(24_001);
    state.composer = TextEdit::new(&long);
    state.drafts.insert("beta".into(), long.clone());
    receive.try_iter().for_each(drop);
    send_reconnect(&events, 1, "account-a", "primary-a", stored);
    poll_once(&mut state);
    assert!(state.composer.text == long, "the open draft is gone");
    assert!(state.drafts["beta"] == long, "the parked draft is gone");
    assert_eq!(saved_prefs(&receive, Some(1))["drafts"], json!({}));
}

#[test]
fn vendor_name_drafts_do_not_cross_execution_nodes_or_workbench_scopes() {
    for (node, known_scope, changes_account) in [
        (Some("work-computer"), true, false),
        (None, false, false),
        (None, true, true),
    ] {
        let (mut state, _, events) = connected();
        if known_scope {
            events.send(restored_preferences(0, json!({}))).unwrap();
            poll_once(&mut state);
        }
        state.providers_computer = node.map(str::to_owned);
        set_edit(&mut state, "vendor-name-vendor1", "unsaved");
        let owner = if changes_account {
            "account-b"
        } else {
            "account-a"
        };
        send_reconnect(&events, 1, owner, "primary-a", json!({}));
        poll_once(&mut state);
        assert!(!state.edits.contains_key("vendor-name-vendor1"));
    }
}

#[test]
fn team_reconnect_keeps_live_edits_until_server_or_workbench_changes() {
    use genmubot_client_core::{PreferenceScope, Preferences};

    let team = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let own = pref_scope(
        &format!("team:{team}/tanaka"),
        &format!("team:{team}/tanaka"),
    );
    let delegated = pref_scope(&own.owner, &format!("team:{team}/sato"));
    let home = tempfile::tempdir().unwrap();
    let mut prefs = Preferences::load(Some(home.path())).unwrap();
    prefs
        .save_snapshot(&own, &json!({"drafts":{"alpha":"saved chat"}}))
        .unwrap();

    let (mut state, _, events) = connected();
    state.settled = true;
    let mut rt = runtime(state, (1180.0, 800.0));
    let connect =
        |rt: &mut rune::Runtime<State>, session, scope: &PreferenceScope, connection: &str| {
            let mut value = prefs.navigation(scope);
            value["selected"] = json!("alpha");
            value["projectUpdateRepos"] = json!([if scope == &own {
                "personal/own"
            } else {
                "personal/delegated"
            }]);
            events.send(Event::SessionReset).unwrap();
            events.send(Event::Connected(session)).unwrap();
            events
                .send(Event::Preferences {
                    session,
                    scope: scope.clone(),
                    connection: connection.into(),
                    value,
                })
                .unwrap();
            send_ready(&events, "connected");
            events
                .send(snap_ev(
                    json!({}),
                    vec![json!({"id":"alpha","name":"Main","main":true})],
                    vec![],
                ))
                .unwrap();
            rt_poll(rt);
            rt.frame(0.0);
            assert!(rt.find("composer-input/scroll/input").is_some());
        };
    let edit = |rt: &mut rune::Runtime<State>| {
        rt.update(|s, _| {
            s.composer = TextEdit::new("live chat");
            set_edit(s, "general-memory-text", "live memory");
            s.bridge
                .as_mut()
                .unwrap()
                .attempts
                .insert("alpha".into(), ("live chat".into(), "request id".into()));
            s.replies =
                crate::view::widget::Replies::restore(&json!({"edits":[["reply-x",{"n":5}]]}));
        });
    };

    connect(&mut rt, 1, &own, "nas-a");
    assert_eq!(rt.state.composer.text, "saved chat");
    assert_eq!(rt.state.repositories.chosen, ["personal/own"]);
    crate::view::repositories::reset(&mut rt.state);
    assert_eq!(rt.state.repositories.chosen, ["personal/own"]);
    edit(&mut rt);
    connect(&mut rt, 2, &own, "nas-a");
    assert_eq!(rt.state.composer.text, "live chat");
    assert_eq!(rt.state.edits["general-memory-text"].text, "live memory");
    assert_eq!(
        rt.state.bridge.as_ref().unwrap().attempts["alpha"].1,
        "request id"
    );
    // A value changed in a reply's card since the last save is not put back either.
    assert_eq!(rt.state.replies.saved()["edits"][0][1]["n"], 5);

    connect(&mut rt, 3, &own, "nas-b");
    assert_eq!(rt.state.replies.saved()["edits"], json!([]));
    assert_eq!(rt.state.composer.text, "saved chat");
    assert!(rt.state.edits.is_empty());
    assert!(rt.state.bridge.as_ref().unwrap().attempts.is_empty());

    edit(&mut rt);
    connect(&mut rt, 4, &delegated, "nas-b");
    assert!(rt.state.composer.text.is_empty() && rt.state.edits.is_empty());
    assert!(rt.state.bridge.as_ref().unwrap().attempts.is_empty());
    assert_eq!(rt.state.repositories.chosen, ["personal/delegated"]);

    connect(&mut rt, 5, &own, "nas-b");
    assert_eq!(rt.state.repositories.chosen, ["personal/own"]);
}

/// The chat's side panel stands after a restart as a wide window left it, but opens only where it
/// docks, and no shell starts by itself. A narrow window leaves what was saved alone.
#[test]
fn a_restart_brings_the_chat_side_back_where_it_docks() {
    use crate::model::ChatSideTab;
    use genmubot_client_core::Preferences;

    let scope = pref_scope("account-a", "primary-a");
    let home = tempfile::tempdir().unwrap();
    // One run of the app `width` wide: how the panel stands at its start, before `change`.
    let run = |width: f32, change: &dyn Fn(&mut State)| {
        let mut prefs = Preferences::load(Some(home.path())).unwrap();
        let mut value = prefs.navigation(&scope);
        value["selected"] = json!("alpha");
        value["developerMode"] = json!("on");
        let (state, receive, events) = connected();
        let mut rt = runtime(state, (width, 860.0));
        sign_in(&mut rt, &events, 1, "a", &value);
        let s = &rt.state;
        let sizes = [
            s.chat_side_width,
            s.chat_side_wide_width,
            s.chat_side_height,
        ];
        let start = (s.chat_side, s.chat_side_tab, sizes);
        rt.update(|s, _| change(s));
        // A reconnect reads the same file again, and the panel stays as it is.
        sign_in(&mut rt, &events, 2, "a", &value);
        let left = receive.try_iter().filter_map(|command| match command {
            Command::Preferences { value, .. } => Some(value),
            _ => None,
        });
        prefs.save_snapshot(&scope, &left.last().unwrap()).unwrap();
        start
    };
    let (unset, pulled) = ([0.0; 3], [320.0, 500.0, 400.0]);
    let start = run(1280.0, &|s| {
        (s.chat_side, s.chat_side_tab) = (true, ChatSideTab::Context);
        [
            s.chat_side_width,
            s.chat_side_wide_width,
            s.chat_side_height,
        ] = pulled;
    });
    assert_eq!(start, (false, ChatSideTab::Overview, unset));
    assert_eq!(run(390.0, &|_| {}), (false, ChatSideTab::Overview, unset));
    let start = run(1280.0, &|s| s.chat_side_tab = ChatSideTab::Terminal);
    assert_eq!(start, (true, ChatSideTab::Context, pulled));
    let start = run(1280.0, &|s| s.chat_side = false);
    assert_eq!(start, (true, ChatSideTab::Overview, pulled));
    let start = run(1280.0, &|s| s.chat_side = true);
    assert_eq!(start, (false, ChatSideTab::Overview, pulled));
    // Here it would cover the chat.
    assert_eq!(run(900.0, &|_| {}), (false, ChatSideTab::Overview, pulled));
}

/// Another account's window starts as that account left it, and what this one left stays its own.
#[test]
fn the_chat_side_of_one_account_does_not_reach_another() {
    use crate::model::ChatSideTab;
    use genmubot_client_core::Preferences;

    let home = tempfile::tempdir().unwrap();
    let prefs = Preferences::load(Some(home.path())).unwrap();
    let account = |name: &str, side: Value| {
        let mut value = prefs.navigation(&pref_scope(&format!("account-{name}"), ""));
        value["selected"] = json!("alpha");
        value["developerMode"] = json!("on");
        value["chatSide"] = side;
        value
    };
    let shut = json!({"open": false, "tab": "Overview", "size": [0.0, 0.0, 0.0]});
    let open = json!({"open": true, "tab": "Context", "size": [300.0, 0.0, 0.0]});
    for (theirs, stands) in [
        (Value::Null, (false, ChatSideTab::Overview, 0.0)),
        (shut, (false, ChatSideTab::Overview, 0.0)),
        (open.clone(), (true, ChatSideTab::Context, 300.0)),
    ] {
        let (state, receive, events) = connected();
        let mut rt = runtime(state, (1280.0, 860.0));
        sign_in(&mut rt, &events, 1, "a", &account("a", open.clone()));
        rt.update(|s, _| {
            s.chat_side_tab = ChatSideTab::Changes;
            s.chat_side_width = 420.0;
        });
        rt_poll(&mut rt);
        receive.try_iter().for_each(drop);
        sign_in(&mut rt, &events, 2, "b", &account("b", theirs.clone()));
        let s = &rt.state;
        let shown = (s.chat_side, s.chat_side_tab, s.chat_side_width);
        assert_eq!(shown, stands, "{theirs}");
        for command in receive.try_iter() {
            if let Command::Preferences { value, .. } = command {
                assert_eq!(value["chatSide"]["size"][0], stands.2, "{theirs}");
            }
        }
    }
}

/// The page of a long task may hold nothing else of it.
#[test]
fn the_changes_of_a_group_task_name_the_bot_that_made_them() {
    let mut rt = runtime(
        State {
            backend_session: Some(7),
            selected: Some("room".into()),
            ..State::default()
        },
        (1280.0, 860.0),
    );
    let event = |id: i64, event: Value| {
        json!({"id": id, "task_id": "t", "kind": "task_event",
            "created_at": "2026-12-23T01:02:00Z", "event": event})
    };
    let files = json!([{"path": "a.rs", "before": "b", "after": "a", "added": 1, "removed": 1,
        "diff": "-x\n+y\n"}]);
    let body = json!({"bot": {"id": "room"}, "older": true,
    "tasks": [{"id": "t", "status": "completed", "bot_id": "member"}],
    "entries": [
        event(1, json!({"kind": "file_changes", "data": {"files": files}})),
        event(2, json!({"kind": "completed", "data": {}})),
    ]});
    rt.update(|s, tx| {
        apply_fixture_chat(s, s.chat_view, "room".into(), None, body, tx);
    });
    let rows = &rt.state.messages;
    let changes = rows.iter().find(|row| row["role"] == "changes").unwrap();
    assert_eq!(changes["speaker"], "member");
}

/// The settings are read before the widgets are. The panel waits for those that take its room.
#[test]
fn the_chat_side_comes_back_only_where_it_fits_beside_the_widgets() {
    use genmubot_client_core::Preferences;

    let home = tempfile::tempdir().unwrap();
    let mut value = Preferences::load(Some(home.path()))
        .unwrap()
        .navigation(&pref_scope("account-a", "primary-a"));
    value["selected"] = json!("alpha");
    value["dockColumns"] = json!([["bots"], ["cal"]]);
    value["chatSide"] = json!({"open": true, "tab": "Overview", "size": [0.0, 0.0, 0.0]});
    // A cached layout can arrive before the live widgets.
    for (width, fits, left) in [
        (1180.0, false, false),
        (1600.0, true, false),
        (1180.0, false, true),
        (1600.0, true, true),
    ] {
        let (mut state, _receive, events) = connected();
        state.snapshot_preview = left;
        let mut rt = runtime(state, (width, 860.0));
        send_reconnect(&events, 1, "account-a", "primary-a", value.clone());
        for _ in 0..3 {
            rt_poll(&mut rt);
            rt.frame(0.0);
            assert!(rt.presented("startup-bots").is_some());
        }
        assert!(!rt.state.chat_side && rt.state.chat_side_saved.open);
        send_ready(&events, "connected");
        let bots = vec![json!({"id": "alpha", "name": "Alpha"})];
        let cal = json!({"id": "cal", "name": "Calendar", "kind": "calendar"});
        events.send(snap_ev(json!({}), bots, vec![cal])).unwrap();
        for _ in 0..3 {
            rt_poll(&mut rt);
            rt.frame(0.0);
            if rt.presented("workbench-canvas").is_some() {
                assert_eq!(
                    rt.presented("chat-side").is_some(),
                    fits,
                    "first frame at {width}"
                );
                break;
            }
            assert!(rt.presented("startup-bots").is_some());
        }
        settle(&mut rt);
        assert!(rt.presented("island-pane-cal").is_some());
        assert_eq!(rt.state.chat_side, fits, "{width}");
        assert_eq!(rt.presented("chat-side").is_some(), fits, "{width}");
    }
}

/// A restored panel takes the saved widths without losing its already restored height.
#[test]
fn a_chat_side_opened_during_the_start_takes_its_saved_size() {
    use crate::model::ChatSideTab;
    use genmubot_client_core::Preferences;

    let home = tempfile::tempdir().unwrap();
    let scope = pref_scope("account-a", "primary-a");
    let mut value = Preferences::load(Some(home.path()))
        .unwrap()
        .navigation(&scope);
    value["selected"] = json!("alpha");
    value["chatSide"] = json!({"open": false, "tab": "Changes", "size": [320.0, 500.0, 400.0]});
    let (mut state, _receive, events) = connected();
    state.snapshot_preview = true;
    state.snapshot_scope = Some(scope);
    state.bots = vec![json!({"id": "alpha", "name": "Alpha"})];
    state.chat_side_saved.open = true;
    state.chat_side_saved.size[2] = 250.0;
    state.chat_side_restore = true;
    let mut rt = runtime(state, (1280.0, 860.0));
    settle(&mut rt);
    rt_poll(&mut rt);
    assert!(rt.find("startup-bots").is_some());
    assert!(rt.find("chat-side-toggle").is_none());
    assert!(rt.state.chat_side);
    sign_in(&mut rt, &events, 1, "a", &value);
    assert!(rt.presented("chat-side").is_some());
    let s = &rt.state;
    assert!(s.chat_side && s.chat_side_tab == ChatSideTab::Overview);
    let sizes = [
        s.chat_side_width,
        s.chat_side_wide_width,
        s.chat_side_height,
    ];
    assert_eq!(sizes, [320.0, 500.0, 250.0]);
    assert_eq!(saved(s)["chatSide"]["size"], json!(sizes));
}

#[test]
fn late_previous_scope_preferences_and_send_receipts_cannot_change_the_new_scope() {
    let (mut state, receive, events) = connected();
    events
        .send(restored_preferences(0, json!({"selected":"alpha"})))
        .unwrap();
    poll_once(&mut state);
    send_reconnect(
        &events,
        1,
        "account-b",
        "primary-a",
        json!({"selected":"alpha","drafts":{"alpha":"shared prefix B draft"}}),
    );
    poll_once(&mut state);
    receive.try_iter().for_each(drop);
    set_edit(&mut state, "general-memory-append", "B append");
    state
        .bridge
        .as_mut()
        .unwrap()
        .attempts
        .insert("alpha".into(), ("B content".into(), "B request".into()));
    events
        .send(restored_preferences(
            0,
            json!({"selected":"alpha", "drafts":{"alpha":"A private draft"}}),
        ))
        .unwrap();
    events
        .send(Event::Sent {
            task_id: None,
            key: "alpha".into(),
            sent: "shared prefix".into(),
            attachment_ids: vec![],
            snapshot: Box::new(
                crate::composition::SendSnapshot::capture(
                    crate::composition::Scope::new(0, "alpha", None),
                    "shared prefix",
                    &[],
                    Default::default(),
                    Default::default(),
                )
                .unwrap(),
            ),
        })
        .unwrap();
    events
        .send(Event::WidgetSent {
            scope: crate::composition::Scope::new(0, "alpha", None),
            key: "alpha".into(),
            task_id: None,
        })
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.composer.text, "shared prefix B draft");
    assert_eq!(state.edits["general-memory-append"].text, "B append");
    assert_eq!(
        state.bridge.as_ref().unwrap().attempts["alpha"].1,
        "B request"
    );
    assert_eq!(
        state
            .bridge
            .as_ref()
            .unwrap()
            .workbench
            .as_ref()
            .unwrap()
            .scope
            .owner,
        "account-b"
    );
    assert!(
        receive.try_recv().is_err(),
        "late A events must not save a B snapshot"
    );
}

#[test]
fn usage_read_off_the_loop_lands_only_in_the_session_that_asked() {
    let (mut state, _, _) = connected();
    state.open_usage();
    state.read_usage_report(7);
    let session = state.backend_session.unwrap();
    let reply = |s| {
        panel_for(
            s,
            "/usage?days=7",
            Ok(json!({"days": 7, "totals": {"requests": 1}})),
        )
    };
    assert!(!apply_ev(&mut state, reply(session + 1)));
    assert!(state.usage.pending);
    assert!(apply_ev(&mut state, reply(session)));
    assert!(!state.usage.pending);
    assert_eq!(state.usage.report["totals"]["requests"], 1);
}

#[test]
fn a_storage_scan_that_fails_says_so_and_the_next_one_clears_it() {
    let (mut state, receive, events) = connected();
    let session = state.backend_session.unwrap();
    state.open_usage();
    state.show_usage_storage(true);
    poll_once(&mut state);
    assert_eq!(storage_reads(&receive), [session]);
    assert!(state.usage.storage_pending);
    events
        .send(panel_for(session, USAGE_STORAGE, Err("请求超时")))
        .unwrap();
    poll_once(&mut state);
    assert!(!state.usage.storage_pending);
    assert_eq!(state.usage.storage_error.as_deref(), Some("请求超时"));
    assert!(!state.panel_cache.contains_key(USAGE_STORAGE) && state.error.is_none());
    state.show_usage_storage(true);
    poll_once(&mut state);
    assert_eq!(storage_reads(&receive), [session]);
    assert!(state.usage.storage_pending);
    assert!(state.usage.storage_error.is_none());
    state.usage.storage_error = Some("请求超时".into());
    events
        .send(panel_for(
            session,
            USAGE_STORAGE,
            Ok(json!({"kinds": [], "free": 1})),
        ))
        .unwrap();
    poll_once(&mut state);
    assert!(!state.usage.storage_pending);
    assert!(state.usage.storage_error.is_none());
    assert_eq!(state.panel_cache[USAGE_STORAGE]["free"], 1);
}

fn storage_reads(receive: &mpsc::Receiver<Command>) -> Vec<u32> {
    receive
        .try_iter()
        .filter_map(|command| match command {
            Command::Action(Action::Scoped { session, action })
                if matches!(action.as_ref(), Action::ReadPanel(path) if path == USAGE_STORAGE) =>
            {
                Some(session)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn an_open_storage_scan_is_shared_across_panel_reopens() {
    let (mut state, receive, events) = connected();
    state.open_usage();
    state.show_usage_storage(true);
    poll_once(&mut state);
    assert_eq!(storage_reads(&receive), [0]);

    state.show_usage_storage(false);
    state.show_usage_storage(true);
    state.panel = None;
    state.open_usage();
    state.show_usage_storage(true);
    state.usage.edge = true;
    state.read_usage_panel();
    poll_once(&mut state);
    assert!(storage_reads(&receive).is_empty());
    assert!(state.usage.storage_pending);

    events
        .send(panel_for(
            0,
            USAGE_STORAGE,
            Ok(json!({"kinds": [], "free": 1})),
        ))
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.panel_cache[USAGE_STORAGE]["free"], 1);

    // Only the edge card stays open. A session reset starts a new read when it reconnects.
    state.panel = None;
    events.send(Event::SessionReset).unwrap();
    events.send(Event::Connected(1)).unwrap();
    send_ready(&events, "已连接");
    poll_once(&mut state);
    assert_eq!(storage_reads(&receive), [1]);
    assert!(state.usage.storage_pending);
    assert!(!state.panel_cache.contains_key(USAGE_STORAGE));
}

#[test]
fn storage_scans_do_not_carry_figures_errors_or_pending_reads_to_another_scope() {
    let (mut state, receive, events) = connected();
    let connect = |session, owner: &str, primary: &str| {
        events.send(Event::Connected(session)).unwrap();
        events
            .send(prefs_ev(session, owner, primary, json!({})))
            .unwrap();
        send_ready(&events, "已连接");
    };
    let reply = |session, value| {
        events
            .send(panel_for(session, USAGE_STORAGE, value))
            .unwrap();
    };
    connect(0, "account-a", "primary-a");
    poll_once(&mut state);
    state.open_usage();
    state.show_usage_storage(true);
    poll_once(&mut state);
    assert_eq!(storage_reads(&receive), [0]);
    reply(0, Ok(json!({"kinds": [], "free": 1})));
    poll_once(&mut state);
    state.show_usage_storage(true);
    poll_once(&mut state);
    assert_eq!(storage_reads(&receive), [0]);
    assert!(state.usage.storage_pending);
    assert_eq!(state.panel_cache[USAGE_STORAGE]["free"], 1);

    for (session, owner, primary, late_reply) in [
        (1, "account-b", "primary-a", Ok(json!({"free": 2}))),
        (2, "account-b", "primary-b", Err("旧工作台的错误")),
    ] {
        events.send(Event::SessionReset).unwrap();
        poll_once(&mut state);
        assert!(!state.panel_cache.contains_key(USAGE_STORAGE));
        assert!(state.usage.storage_error.is_none());
        state.show_usage_storage(true);
        assert!(!state.usage.storage_pending);
        connect(session, owner, primary);
        poll_once(&mut state);
        state.open_usage();
        state.show_usage_storage(true);
        poll_once(&mut state);
        assert_eq!(storage_reads(&receive), [session]);

        reply(session - 1, late_reply);
        poll_once(&mut state);
        assert!(state.usage.storage_pending);
        assert!(state.usage.storage_error.is_none());
        assert!(!state.panel_cache.contains_key(USAGE_STORAGE));
        if session == 1 {
            reply(1, Err("当前会话的统计失败"));
            poll_once(&mut state);
            assert_eq!(
                state.usage.storage_error.as_deref(),
                Some("当前会话的统计失败")
            );
        }
    }
    reply(2, Ok(json!({"kinds": [], "free": 3})));
    poll_once(&mut state);
    assert!(!state.usage.storage_pending);
    assert_eq!(state.panel_cache[USAGE_STORAGE]["free"], 3);
}

#[test]
fn usage_loads_the_selected_range_when_a_connection_arrives() {
    let (mut state, commands, events) = connected();
    events.send(Event::SessionReset).unwrap();
    poll_once(&mut state);
    state.open_usage();
    state.read_usage_report(7);
    poll_once(&mut state);
    assert!(commands.try_recv().is_err());

    events.send(Event::Connected(1)).unwrap();
    send_ready(&events, "已连接");
    poll_once(&mut state);
    assert!(commands.try_iter().any(|command| matches!(command,
        Command::Action(Action::Scoped { session: 1, action })
            if matches!(action.as_ref(), Action::ReadPanel(path) if path == "/usage?days=7")
    )));

    events
        .send(panel_for(
            1,
            "/usage?days=7",
            Ok(json!({"days": 7, "totals": {"requests": 3}})),
        ))
        .unwrap();
    poll_once(&mut state);
    assert!(!state.usage.pending);
    assert_eq!(state.usage.report["totals"]["requests"], 3);
}

#[test]
fn usage_reports_a_closed_command_channel() {
    let (mut state, commands, _) = connected();
    drop(commands);
    state.open_usage();
    poll_once(&mut state);
    assert!(!state.usage.pending);
    assert_eq!(state.usage.error.as_deref(), Some("后台连接已结束。"));
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[test]
fn restored_usage_widget_starts_one_read_and_never_loops_on_failure() {
    let (mut state, _, _) = connected();
    let mut tx = Tx::default();
    state.island_dock.layout.columns = vec![vec![crate::view::island_dock::USAGE.into()]];
    poll_usage(&mut state, &mut tx);
    assert!(state.usage.pending);
    assert!(!state.actions.is_empty());
    state.actions.clear();
    poll_usage(&mut state, &mut tx);
    assert!(state.actions.is_empty());
    assert!(apply(
        &mut state,
        panel_ev("/usage?days=30", Err("fixture")),
        &mut tx
    ));
    assert!(!state.usage.pending);
    assert!(state.usage.error.is_some());
    poll_usage(&mut state, &mut tx);
    assert!(state.actions.is_empty());
}

#[test]
fn usage_ignores_a_stale_range_and_polls_scanning_and_today_only_while_open() {
    let (mut state, _, _) = connected();
    state.open_usage();
    state.read_usage_report(7);
    state.actions.clear();
    let mut tx = Tx::default();
    assert!(!apply(
        &mut state,
        panel_ev(
            "/usage?days=30",
            Ok(json!({"days": 30, "totals": {"requests": 2}}))
        ),
        &mut tx
    ));
    assert!(state.usage.pending);
    assert!(state.usage.report.is_null());
    assert!(apply(
        &mut state,
        panel_ev(
            "/usage?days=7",
            Ok(json!({"days": 7, "totals": {"requests": 1}, "scanning": true}))
        ),
        &mut tx
    ));
    assert!(!state.usage.pending);
    assert!(state.usage.next_scan.is_some());
    assert!(apply(
        &mut state,
        panel_ev(USAGE_TODAY, Ok(json!({"bots": []}))),
        &mut tx
    ));
    assert!(state.usage.next_today.is_some());
    state.usage.next_scan = Some(Instant::now());
    state.usage.next_today = Some(Instant::now());
    poll_usage(&mut state, &mut tx);
    poll_usage(&mut state, &mut tx);
    assert!(
        matches!(state.actions.as_slice(), [Action::Scoped {session:0,action:report}, Action::Scoped {session:0,action:today}]
        if matches!(report.as_ref(),Action::ReadPanel(path) if path=="/usage?days=7")
            && matches!(today.as_ref(),Action::ReadPanel(path) if path==USAGE_TODAY))
    );
    state.actions.clear();
    state.panel = None;
    state.usage.next_today = Some(Instant::now());
    poll_usage(&mut state, &mut tx);
    assert!(state.actions.is_empty());
    // A report that lands after the page closed is dropped, but no longer holds back the next.
    state.read_usage_report(7);
    assert!(state.usage.pending);
    assert!(!apply(
        &mut state,
        panel_ev(
            "/usage?days=7",
            Ok(json!({"days": 7, "totals": {"requests": 9}}))
        ),
        &mut tx
    ));
    assert!(!state.usage.pending);
    assert_ne!(state.usage.report["totals"]["requests"], 9);
    // The screen edge's usage card keeps the page's data coming with the panel closed.
    state.usage.edge = true;
    poll_usage(&mut state, &mut tx);
    assert!(!state.actions.is_empty());
    state.read_usage_report(30);
    assert!(apply(
        &mut state,
        panel_ev(
            "/usage?days=30",
            Ok(json!({"days": 30, "totals": {"requests": 3}}))
        ),
        &mut tx
    ));
    assert_eq!(state.usage.report["totals"]["requests"], 3);
    // Opened again, the page shows the last report at once while it reads a fresh one.
    state.read_usage_report(7);
    apply(
        &mut state,
        panel_ev(
            "/usage?days=7",
            Ok(json!({"days": 7, "totals": {"requests": 4}})),
        ),
        &mut tx,
    );
    state.panel = None;
    state.actions.clear();
    state.open_usage();
    assert_eq!(state.usage.days, 7);
    assert_eq!(state.usage.report["totals"]["requests"], 4);
    assert!(has_read(&state, "/usage?days=7"));
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[test]
fn usage_polling_resumes_today_and_dropped_range_after_uncollapsing_and_clears_offline_computer() {
    let (mut state, _, _) = connected();
    let mut tx = Tx::default();
    state.island_dock.layout.columns = vec![vec![crate::view::island_dock::USAGE.into()]];
    crate::view::panels::usage::open_widget(&mut state);
    state.read_usage_report(7);
    state.actions.clear();

    // Collapse the dock while USAGE_TODAY and the 7-day report are still in flight.
    state.island_dock.collapsed = true;
    assert!(!state.usage_shown());
    apply(
        &mut state,
        panel_ev(USAGE_TODAY, Ok(json!({"bots": []}))),
        &mut tx,
    );
    assert!(!apply(
        &mut state,
        panel_ev(
            "/usage?days=7",
            Ok(json!({"days": 7, "totals": {"requests": 5}})),
        ),
        &mut tx,
    ));
    assert!(state.actions.is_empty());

    // Restoring the dock immediately resumes both the 7-day report and USAGE_TODAY polling.
    state.island_dock.collapsed = false;
    poll_usage(&mut state, &mut tx);
    assert!(has_read(&state, "/usage?days=7"));
    assert!(has_read(&state, USAGE_TODAY));

    // Remote computer going offline clears usage_edge_computer, and remote limit errors cache cleanly.
    state.usage_edge_computer = Some("mac-offline".into());
    assert!(apply(
        &mut state,
        panel_ev(
            "/usage/limits?computer=mac-offline",
            Err("Remote computer unreachable"),
        ),
        &mut tx,
    ));
    assert_eq!(
        state.panel_cache["/usage/limits?computer=mac-offline"]["error"],
        "Remote computer unreachable"
    );
    assert!(apply(
        &mut state,
        panel_ev("/computers", Ok(json!({"computers": [{"id": "main"}]}))),
        &mut tx,
    ));
    assert!(state.usage_edge_computer.is_none());
}

mod localization_tests {
    use super::*;

    #[test]
    #[ignore = "changes the process language; run localization_tests serially"]
    fn compact_notice_translates_on_display_and_clears_after_language_change() {
        use genmubot_client_core::i18n;
        let (mut state, _commands, _events) = connected();
        state.selected = Some("alpha".into());
        state.thread = Some("original".into());
        let scope = crate::composition::Scope::new(
            state.backend_session.unwrap(),
            "alpha",
            Some("original"),
        );
        let saved = i18n::current();
        i18n::set_language("en");
        apply_thread_compact(
            &mut state,
            scope,
            Ok(json!({"in_place":true,"task_id":"compact-1"})),
        );
        let displayed = || i18n::t_server(state.notice.as_deref().unwrap_or_default());
        let english = displayed();
        i18n::set_language("zh");
        let chinese = displayed();
        state.clear_compact_notice();
        i18n::set_language(saved);
        assert!(!english.is_empty() && english != chinese);
        assert_eq!(chinese, State::COMPACT_NOTICE);
        assert!(state.notice.is_none() && state.pending_compact_task.is_none());
    }

    #[test]
    #[ignore = "compares notices across process-wide language changes; run with localization_tests -- --ignored --test-threads=1"]
    fn a_run_end_raises_each_budget_alert_once_a_day() {
        let (mut state, commands, _events) = connected();
        let session = state.backend_session.unwrap();
        state.bots = vec![json!({"id": "alpha", "name": "Alpha"})];
        state.panel_cache.insert(
            USAGE_BUDGET.into(),
            json!({"daily_usd": 10.0, "alert": "none"}),
        );
        let mut tx = Tx::default();
        let view = state.chat_view;
        let run = |state: &mut State, tx: &mut Tx| {
            for replying in [true, false] {
                let chat = json!({"bot": {"id": "alpha"}, "entries": [], "replying": replying});
                apply_fixture_chat(state, view, "alpha".into(), None, chat, tx);
            }
        };
        let reply = |state: &mut State, budget: Value| {
            apply_ev(state, panel_for(session, USAGE_BUDGET, Ok(budget)))
        };
        let warning = crate::theme::tr("已接近设定的花费预算");
        let exceeded = crate::theme::tr("已超出设定的花费预算");

        // The whole loop: a run end is read by the worker and its warning reaches the chat.
        run(&mut state, &mut tx);
        poll_once(&mut state);
        let sent = commands
            .try_iter()
            .filter(|command| {
                matches!(command, Command::Action(Action::Scoped { action, .. })
                    if matches!(action.as_ref(), Action::ReadPanel(path) if path == USAGE_BUDGET))
            })
            .count();
        assert_eq!(sent, 1);
        assert!(reply(
            &mut state,
            json!({"daily_usd": 10.0, "alert": "warning"})
        ));
        assert_eq!(state.notice.as_deref(), Some(warning.as_str()));

        // Once the scan that read started has counted the run, a second read; the same alert is quiet.
        state.notice = None;
        let first = state.budget_reads.1.expect("the first read starts a scan");
        let reads_at = |state: &mut State, seconds: u64, tx: &mut Tx| {
            state.actions.clear();
            poll_budget(state, first + Duration::from_secs(seconds), tx);
            count_reads(state, USAGE_BUDGET)
        };
        assert_eq!(reads_at(&mut state, 4, &mut tx), 0);
        assert_eq!(reads_at(&mut state, 5, &mut tx), 1);
        reply(&mut state, json!({"daily_usd": 10.0, "alert": "warning"}));
        assert_eq!(state.notice, None);
        assert_eq!(reads_at(&mut state, 6, &mut tx), 0);

        // Another run waits until the server would scan again, and the limit shows once more.
        run(&mut state, &mut tx);
        assert_eq!(reads_at(&mut state, 30, &mut tx), 0);
        assert_eq!(reads_at(&mut state, 65, &mut tx), 1);
        state.usage.report = json!({"days": 30, "totals": {}});
        reply(&mut state, json!({"daily_usd": 10.0, "alert": "exceeded"}));
        assert_eq!(state.notice.as_deref(), Some(exceeded.as_str()));
        assert_eq!(state.usage.report["budget"]["alert"], "exceeded");
        state.notice = None;
        assert_eq!(reads_at(&mut state, 70, &mut tx), 1);
        reply(&mut state, json!({"daily_usd": 10.0, "alert": "warning"}));
        assert_eq!(state.notice, None);

        // With no budget set, a run asks nothing more.
        state.usage.report = Value::Null;
        reply(
            &mut state,
            json!({"daily_usd": null, "monthly_usd": null, "alert": "none"}),
        );
        run(&mut state, &mut tx);
        assert_eq!(reads_at(&mut state, 1_000, &mut tx), 0);
        assert_eq!(state.budget_reads.0, 0);

        // A guest or company seat has no budget card and never asks, even before one is known.
        state.panel_cache.remove(USAGE_BUDGET);
        state.boot["team"] = json!({"user": "guest-1", "guest": true});
        run(&mut state, &mut tx);
        assert_eq!(reads_at(&mut state, 2_000, &mut tx), 0);
        state.boot["team"] = json!({"user": "member-1"});
        run(&mut state, &mut tx);
        assert_eq!(reads_at(&mut state, 3_000, &mut tx), 0);
    }

    #[test]
    #[ignore = "compares notices across process-wide language changes; run with localization_tests -- --ignored --test-threads=1"]
    fn a_budget_alert_becomes_the_notice_only_when_it_rises_that_day() {
        // Every sequence of up to four replies over two days, the days in order.
        const ALERTS: [&str; 3] = ["none", "warning", "exceeded"];
        let words = [
            None,
            Some(crate::theme::tr("已接近设定的花费预算")),
            Some(crate::theme::tr("已超出设定的花费预算")),
        ];
        let day = |n: u32| chrono::NaiveDate::from_ymd_opt(2026, 1, 1 + n).unwrap();
        let mut state = State::default();
        let mut checked = 0;
        for len in 0..=4u32 {
            for code in 0..6u32.pow(len) {
                let replies: Vec<(u32, usize)> = (0..len)
                    .map(|i| code / 6u32.pow(i) % 6)
                    .map(|digit| (digit / 3, (digit % 3) as usize))
                    .collect();
                if replies.windows(2).any(|pair| pair[0].0 > pair[1].0) {
                    continue;
                }
                checked += 1;
                state.budget_alert = None;
                let mut shown: Option<(u32, usize)> = None;
                for &(on, level) in &replies {
                    state.notice = None;
                    remind_budget(&mut state, &json!({"alert": ALERTS[level]}), day(on));
                    let below = shown.filter(|(seen, _)| *seen == on).map_or(0, |(_, l)| l);
                    let rises = level > below;
                    assert_eq!(
                        state.notice,
                        words[level].clone().filter(|_| rises),
                        "{replies:?}"
                    );
                    if rises {
                        shown = Some((on, level));
                    }
                }
            }
        }
        // n replies: n + 1 ways to split them over the two days, three alerts each.
        assert_eq!(checked, (0..=4).map(|n| (n + 1) * 3u32.pow(n)).sum::<u32>());
    }
}

#[test]
fn a_closed_tab_waits_for_main_chat_confirmation_without_mixing_drafts() {
    let (mut state, _, _) = connected();
    state.thread = Some("closed".into());
    state.thread_of.insert("alpha".into(), "closed".into());
    state.chat_view = 2;
    state.composer = TextEdit::new("closed draft");
    state.drafts.insert("alpha".into(), "main draft".into());
    let chat = || Event::ChatPrepared {
        view: 2,
        bot: "alpha".into(),
        thread: Some("closed".into()),
        prepared: prepared_fixture(json!({"bot":{"id":"alpha"},"threads":[]})),
    };
    let main = |view, result| Event::MainAfterClosedTab {
        view,
        bot: "alpha".into(),
        tab: "closed".into(),
        result,
    };
    let mut tx = Tx::default();
    assert!(apply(&mut state, chat(), &mut tx));
    assert!(
        matches!(state.actions.as_slice(), [Action::Scoped {session:0,action}]
        if matches!(action.as_ref(),Action::ReadMainAfterClosedTab {bot,tab,view}
            if bot=="alpha" && tab=="closed" && *view==2))
    );
    assert!(!apply(
        &mut state,
        main(1, Ok(prepared_fixture(Value::Null))),
        &mut tx
    ));
    assert!(apply(&mut state, main(2, Err("offline".into())), &mut tx));
    assert_eq!(state.thread.as_deref(), Some("closed"));
    assert_eq!(state.composer.text, "closed draft");
    assert_eq!(saved(&state)["threadOf"]["alpha"], "closed");
    assert!(apply(&mut state, chat(), &mut tx));
    assert!(apply(
        &mut state,
        main(
            2,
            Ok(prepared_fixture(json!({"bot":{"id":"alpha"},"threads":[]})))
        ),
        &mut tx
    ));
    assert_eq!(state.thread, None);
    assert_eq!(state.composer.text, "main draft");
    assert!(saved(&state)["threadOf"].get("alpha").is_none());
    assert_eq!(state.drafts["alpha#closed"], "closed draft");
    assert!(!state.chat_loading);
}

#[test]
fn an_unsent_tab_is_not_treated_as_closed() {
    let (mut state, _, _) = connected();
    state.thread = Some("new".into());
    state.pending.insert("alpha".into(), vec!["new".into()]);
    let mut tx = Tx::default();
    apply(
        &mut state,
        Event::ChatPrepared {
            view: 0,
            bot: "alpha".into(),
            thread: Some("new".into()),
            prepared: prepared_fixture(json!({"bot":{"id":"alpha"},"threads":[]})),
        },
        &mut tx,
    );
    assert!(!state.recovering_main_chat && state.actions.is_empty());
    assert_eq!(state.thread.as_deref(), Some("new"));
}

#[test]
fn primary_preference_poll_updates_untouched_fields_without_replacing_local_edits_or_drafts() {
    let (mut state, receive, events) = connected();
    state.bridge.as_mut().unwrap().preferences_loaded = true;
    state.composer = TextEdit::new("unsent local draft");
    state.selected = Some("alpha".into());
    state.thread = Some("thread-1".into());
    state.thread_of.insert("alpha".into(), "thread-1".into());
    state.repositories.chosen = vec!["personal/previous".into()];
    // The words are the whole process's, and the tests beside this one measure Chinese ones.
    state.language = "ja".into();
    let expected = saved(&state);
    state.font_size = 18.0; // A change made after the worker captured its UI baseline.
    state.repositories.chosen = vec!["personal/local".into()];
    events
        .send(Event::SharedPreferences {
            session: 0,
            expected,
            value: json!({
                "fontSize":16,"language":"zh","notify":"on","composerHeight":180,
                "projectUpdateRepos":["personal/remote"],"teamProjectUpdateRepos":["team/remote"]
            }),
        })
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.font_size, 18.0);
    assert_eq!(state.composer_height, Some(180.0));
    assert_eq!(state.language, "zh");
    assert!(state.notify);
    assert_eq!(state.composer.text, "unsent local draft");
    assert_eq!(state.thread.as_deref(), Some("thread-1"));
    assert_eq!(state.repositories.chosen, ["personal/local"]);
    let Command::Preferences { session, value } = receive.recv().unwrap() else {
        panic!("missing preference acknowledgement")
    };
    assert_eq!(session, 0);
    assert_eq!(value["fontSize"], 18.0);
    assert_eq!(value["language"], "zh");
    assert_eq!(value["drafts"]["alpha#thread-1"], "unsent local draft");
    assert_eq!(value["projectUpdateRepos"], json!(["personal/local"]));
    assert!(value.get("teamProjectUpdateRepos").is_none());
    events
        .send(Event::SharedPreferences {
            session: 9,
            expected: saved(&state),
            value: json!({"fontSize":12}),
        })
        .unwrap();
    poll(&mut state, 0.1, &mut Tx::default());
    assert_eq!(state.font_size, 18.0);
}

#[test]
fn a_phone_and_a_computer_share_their_panes_but_not_the_phones_page() {
    use genmubot_client_core::{workbench_preference_delta, workbench_preferences};
    use rune::{Env, Runtime};
    const GITHUB: &str = "fixture-github";
    const CALENDAR: &str = "fixture-calendar";
    let device = |size| {
        let mut rt = Runtime::new(
            State::default(),
            crate::view::view,
            size,
            Env::new(false, 1.0),
        );
        rt.update(|s, _| {
            crate::fixtures::shelf(s);
            s.deselect_bot();
            let open = json!({"dockColumns":[["bots"],[GITHUB]],"dockSecondWidth":300.0});
            apply_shared_preferences(s, &open);
        });
        rt.frame(0.0);
        rt
    };
    let tap = |rt: &mut Runtime<State>, key: &str| {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    };
    let open = |rt: &Runtime<State>| {
        ["bots", "fixture-mail", GITHUB, CALENDAR]
            .into_iter()
            .filter(|id| rt.find(&format!("island-pane-{id}")).is_some())
            .collect::<Vec<_>>()
    };
    let mut computer = device((1440.0, 860.0));
    let mut phone = device((390.0, 844.0));
    assert_eq!(open(&computer), ["bots", GITHUB]);
    assert_eq!(open(&phone), ["bots"]);
    // The primary keeps one copy: a device sends what it changed and takes over the rest.
    let mut primary = workbench_preferences(&saved(&computer.state));
    let mut hand_over = |from: &Runtime<State>, to: &mut Runtime<State>| {
        let sent = workbench_preference_delta(Some(&primary), &saved(&from.state));
        let copy = primary.as_object_mut().unwrap();
        copy.extend(sent.as_object().unwrap().clone());
        let current = saved(&to.state);
        let changes = shared_preference_changes(&current, &current, &primary);
        to.update(|s, _| apply_shared_preferences(s, &changes));
        to.frame(0.0);
        let echo = workbench_preference_delta(Some(&primary), &saved(&to.state));
        assert_eq!(echo, json!({}), "taking over is not an edit");
        sent
    };
    for (key, page) in [
        ("tab-widgets", "fixture-mail"),
        ("island-bookmark-fixture-calendar", CALENDAR),
        ("island-minimize-fixture-calendar", "bots"),
        ("tab-widgets", "fixture-mail"),
        ("tab-bots", "bots"),
    ] {
        tap(&mut phone, key);
        assert_eq!(open(&phone), [page], "{key}");
        assert_eq!(hand_over(&phone, &mut computer), json!({}), "{key}");
        assert_eq!(open(&computer), ["bots", GITHUB], "{key}");
    }
    // The phone rests on its Bot list, then on a widget, while the computer opens and closes panes.
    tap(&mut computer, "island-bookmark-fixture-calendar");
    assert_eq!(
        hand_over(&computer, &mut phone),
        json!({"dockColumns":[["bots"],[GITHUB, CALENDAR]]})
    );
    assert_eq!(open(&phone), ["bots"]);
    tap(&mut phone, "tab-widgets");
    tap(&mut computer, "island-minimize-fixture-github");
    hand_over(&computer, &mut phone);
    assert_eq!(open(&computer), ["bots", CALENDAR]);
    assert_eq!(open(&phone), ["fixture-mail"]);
}

#[test]
fn a_team_sign_in_turns_error_reports_off_and_a_refused_one_leaves_them() {
    use crate::onboarding::{Kind, Response};
    let home = tempfile::tempdir().unwrap();
    let dir = crate::crashes::dir(home.path());
    crate::crashes::set_enabled(&dir, true).unwrap();
    let (mut state, _receive, events) = connected();
    state.crash_dir = Some(dir.clone());
    state.crash_reports = true;
    let signed_in = json!({"team":{"company":"gen12345678","user":"tanaka"},"bots":[]});
    // A launch's reconnect answers the same way, but keeps the choice made in settings.
    events
        .send(Event::Onboarding(Response::Call(
            Kind::Team,
            Ok(signed_in.clone()),
        )))
        .unwrap();
    poll_once(&mut state);
    assert!(state.crash_reports && crate::crashes::enabled(&dir));
    state.onboarding = crate::onboarding::Onboarding::fixture("team");
    events
        .send(Event::Onboarding(Response::Call(
            Kind::Team,
            Err("密码不对".into()),
        )))
        .unwrap();
    poll_once(&mut state);
    assert!(state.crash_reports && crate::crashes::enabled(&dir));
    events
        .send(Event::Onboarding(Response::Call(Kind::Team, Ok(signed_in))))
        .unwrap();
    poll_once(&mut state);
    assert!(!state.crash_reports && !crate::crashes::enabled(&dir));
}

#[test]
fn complete_event_sequence_keeps_restored_selection_thread_and_explicit_deselection() {
    for clear in [false, true] {
        let (mut state, _receive, events) = connected();
        state.bots = vec![json!({"id":"main","main":true}), json!({"id":"other"})];
        send_reconnect(
            &events,
            1,
            "account-a",
            "primary-a",
            json!({"selected":if clear {Value::Null}else{json!("other")},"selectionCleared":clear,
                "threadOf":{"other":"thread-1"},"drafts":{"other#thread-1":"unsent"}}),
        );
        events
            .send(Event::Onboarding(crate::onboarding::Response::Finished(
                Ok(()),
            )))
            .unwrap();
        poll_once(&mut state);
        if clear {
            assert!(state.selected.is_none());
            assert!(state.selection_explicitly_cleared)
        } else {
            assert_eq!(state.selected.as_deref(), Some("other"));
            assert_eq!(state.thread.as_deref(), Some("thread-1"));
            assert_eq!(state.composer.text, "unsent");
        }
    }
}

#[test]
fn provider_loading_skips_only_the_visible_catalogue_prefetch() {
    let (mut state, _commands, _events) = connected();
    state.panel = Some("providers".into());
    state.providers_computer = Some("studio".into());
    let visible = state.providers_page();
    state.dispatch(Action::ReadPanel(visible.clone()));
    state.read_chat_models(visible.clone(), false);
    assert!(!state.chat_model_reads.contains_key(&visible));
    for other in ["/providers", "/providers?bot=b&computer=studio"] {
        state.read_chat_models(other.into(), false);
        assert!(state.chat_model_reads.contains_key(other));
    }
    state.panel = None;
    state.read_chat_models(visible.clone(), false);
    assert!(state.chat_model_reads.contains_key(&visible));
}

#[test]
fn provider_preview_never_replaces_the_chat_catalogue_or_survives_a_node_switch() {
    let (mut state, _receive, _events) = connected();
    state.panel = Some("providers".into());
    let path = "/providers?computer=studio";
    state.providers_computer = Some("studio".to_string());
    let preview = json!({"providers":[{"id":"codex","checking":true}],"vendors":[{"id":"api"}]});
    assert!(apply_panel(&mut state, path.into(), Ok(preview.clone())));
    assert_eq!(state.providers_data(), &preview);
    assert!(!state.panel_cache.contains_key(path));
    assert_eq!(state.cli_source(), &preview);
    state.providers_computer = None;
    assert!(!apply_panel(&mut state, path.into(), Ok(preview)));
    assert!(state.providers_data().is_null());
    state.providers_computer = Some("studio".to_string());
    let ready = json!({"providers":[{"id":"codex","signed_in":true}]});
    apply_panel(&mut state, path.into(), Ok(ready.clone()));
    assert_eq!(state.providers_data(), &ready);
    assert_eq!(state.panel_cache[path], ready);
}

#[test]
fn active_provider_panel_refreshes_on_the_existing_snapshot_tick_without_clearing_forms() {
    let (mut state, _receive, _events) = connected();
    state.panel = Some("providers".into());
    set_edit(&mut state, "vendor-name-vendor1", "local unfinished name");
    state.edits.insert(
        "vendor-key-vendor1".into(),
        TextEdit::new("synthetic-unsaved-secret").secure(),
    );
    let snapshot = || snap_ev(json!({"cli_jobs":[]}), vec![json!({"id":"alpha"})], vec![]);
    apply_ev(&mut state, snapshot());
    assert!(has_read(&state, "/providers"));
    apply_ev(
        &mut state,
        panel_ev(
            "/providers",
            Ok(
                json!({"providers":[{"id":"codex","preferred":"new-model","hidden":["old-model"]}],"vendors":[{"id":"vendor1","name":"remote name"}]}),
            ),
        ),
    );
    assert_eq!(
        state.panel_cache["/providers"]["providers"][0]["preferred"],
        "new-model"
    );
    assert_eq!(
        state.edits["vendor-name-vendor1"].text,
        "local unfinished name"
    );
    assert_eq!(
        state.edits["vendor-key-vendor1"].text,
        "synthetic-unsaved-secret"
    );
    state.actions.clear();
    state.panel = None;
    apply_ev(&mut state, snapshot());
    assert!(!state.actions.iter().any(|action| matches!(action, Action::Scoped { action, .. } if matches!(action.as_ref(), Action::ReadPanel(_)))));
}

#[test]
fn only_an_open_providers_panel_refreshes_its_computer_list_periodically() {
    let (mut state, _commands, _events) = connected();
    let tick = |state: &mut State, team: Value| {
        state.actions.clear();
        apply_ev(state, snap_ev(json!({"team":team}), vec![], vec![]));
        has_read(state, "/computers")
    };
    state.panel = Some("providers".into());
    assert!(tick(&mut state, json!(null)));
    assert!(!tick(&mut state, json!(null)));
    state.providers_computers_checked = Some(Instant::now() - Duration::from_secs(16));
    assert!(tick(&mut state, json!({"admin":true})));
    state.providers_computers_checked = None;
    assert!(!tick(&mut state, json!({"admin":false})));
    state.panel = None;
    assert!(!tick(&mut state, json!(null)));
}

#[test]
fn the_bot_lists_approval_cards_follow_the_counts_and_each_decision() {
    let (mut state, _commands, _events) = connected();
    let snapshot = |pending: i64| {
        snap_ev(
            json!({"cli_jobs":[]}),
            vec![json!({"id":"alpha","pending_actions":pending})],
            vec![],
        )
    };
    let card = json!({"actions":[{"id":"a","payload_hash":"h","status":"pending","home":"alpha","request":{"method":"POST","path":"/x"}}]});
    apply_ev(&mut state, snapshot(0));
    assert_eq!(
        count_reads(&state, WAITING),
        0,
        "nothing waits, nothing to read"
    );
    apply_ev(&mut state, snapshot(1));
    apply_ev(&mut state, snapshot(1));
    assert_eq!(count_reads(&state, WAITING), 1);
    assert!(apply_ev(&mut state, panel_ev(WAITING, Ok(card.clone()))));
    assert_eq!(state.waiting[0]["home"], "alpha");
    // A failed read neither drops the card nor interrupts with an error. It is read again once
    // its wait is over, though nothing in the list changed, and each failure doubles the wait.
    state.actions.clear();
    assert!(!apply_ev(&mut state, panel_ev(WAITING, Err("offline"))));
    assert_eq!((state.waiting.len(), &state.error), (1, &None));
    apply_ev(&mut state, snapshot(1));
    assert_eq!(
        count_reads(&state, WAITING),
        0,
        "not before the wait is over"
    );
    state.waiting_retry = Some((Instant::now(), 1));
    apply_ev(&mut state, snapshot(1));
    apply_ev(&mut state, snapshot(1));
    assert_eq!(count_reads(&state, WAITING), 1);
    assert!(!apply_ev(&mut state, panel_ev(WAITING, Err("offline"))));
    assert_eq!(state.waiting_retry.unwrap().1, 2);
    assert_eq!(
        [1, 2, 5, 6, 40].map(|f| waiting_wait(f).as_secs()),
        [2, 4, 32, 60, 60]
    );
    assert!(apply_ev(&mut state, panel_ev(WAITING, Ok(card))));
    assert!(state.waiting_retry.is_none());
    // Deciding re-reads the list at once; the count reaching zero empties it either way.
    state.actions.clear();
    state.waiting_retry = Some((Instant::now() + Duration::from_secs(60), 6));
    apply_ev(
        &mut state,
        Event::Finished {
            operation: 0,
            reply: Ok(()),
        },
    );
    assert_eq!(count_reads(&state, WAITING), 1);
    apply_ev(&mut state, snapshot(0));
    assert!(state.waiting.is_empty() && state.waiting_retry.is_none());
}

#[test]
fn unrelated_snapshots_respect_the_waiting_approval_retry_deadline() {
    let (mut state, _commands, _events) = connected();
    let snapshot = |name: &str, pending: i64| Event::Snapshot {
        boot: json!({"cli_jobs":[],"status":name}),
        bots: vec![
            json!({"id":"alpha","name":name,"last_preview":name,"pending_actions":pending}),
            json!({"id":"beta","pending_actions":0}),
        ],
        groups: vec![json!({"id":"group","name":name})],
        islands: vec![json!({"id":"island","name":name})],
    };
    apply_ev(&mut state, snapshot("before", 1));
    assert_eq!(count_reads(&state, WAITING), 1);
    state.actions.clear();
    let deadline = Instant::now() + Duration::from_secs(60);
    state.waiting_retry = Some((deadline, 6));

    let mut renamed = state.bots.clone();
    renamed[0]["name"] = json!("after");
    let rename = Event::Snapshot {
        boot: state.boot.clone(),
        bots: renamed,
        groups: state.groups.clone(),
        islands: state.islands.clone(),
    };
    apply_ev(&mut state, rename);
    assert_eq!(count_reads(&state, WAITING), 0, "a renamed Bot must wait");
    assert_eq!(state.waiting_retry, Some((deadline, 6)));

    for name in ["renamed", "new preview"] {
        apply_ev(&mut state, snapshot(name, 1));
        assert_eq!(
            count_reads(&state, WAITING),
            0,
            "ordinary changes must wait"
        );
        assert_eq!(state.waiting_retry, Some((deadline, 6)));
    }
    let mut bots = state.bots.clone();
    bots.reverse();
    bots.push(json!({"id":"gamma"}));
    let reordered = Event::Snapshot {
        boot: state.boot.clone(),
        bots,
        groups: state.groups.clone(),
        islands: state.islands.clone(),
    };
    apply_ev(&mut state, reordered);
    assert_eq!(
        count_reads(&state, WAITING),
        0,
        "reordering and idle Bots must wait"
    );

    apply_ev(&mut state, snapshot("new preview", 2));
    assert_eq!(
        count_reads(&state, WAITING),
        1,
        "a changed approval count refreshes at once"
    );
    state.actions.clear();
    state.waiting_retry = Some((Instant::now(), 6));
    apply_ev(&mut state, snapshot("new preview", 2));
    apply_ev(&mut state, snapshot("new preview", 2));
    assert_eq!(
        count_reads(&state, WAITING),
        1,
        "a due retry is queued only once"
    );
    assert!(state.waiting_retry.unwrap().0 > Instant::now());
}

#[test]
fn a_deleted_mailbox_closes_its_own_window_before_the_next_lists() {
    let (state, _commands, events) = connected();
    let size = (1180.0, 800.0);
    let app = rune::AppSpec::new("Main", size, State::default, crate::view::view);
    let mut rt = rune::App::new(app).headless_runtime(size, rune::Env::new(false, 1.0));
    rt.state = state;
    events.send(restored_preferences(0, json!({}))).unwrap();
    let mailbox = json!({"id":"box","kind":"mail","name":"Mail"});
    let bots = vec![json!({"id":"alpha","name":"Main","main":true})];
    events
        .send(snap_ev(json!({}), bots, vec![mailbox]))
        .unwrap();
    rt_poll(&mut rt);
    rt.update(|s, tx| crate::view::island_dock::fixture_detach(s, "box", tx));
    rt.frame(0.0);
    assert_eq!(rt.shared_window_keys().len(), 1);
    let deleted = crate::mail_operations::MailEffect::Islands(vec![]);
    rt.state.mail.effects.push_back(deleted);
    rt_poll(&mut rt);
    rt.frame(0.0);
    assert!(rt.shared_window_keys().is_empty());
}

#[test]
fn a_panel_opened_outside_mail_cancels_queued_and_dispatched_assistant_intent() {
    let mut state = State {
        panel: Some("bot-menu".into()),
        ..State::default()
    };
    state.mail.session = Some(7);
    state.mail.current = Some("mail-1".into());
    state.mail.boxes.insert("mail-1".into(), Default::default());
    let scope = state.mail.scope().unwrap();
    state
        .mail
        .enqueue(crate::mail_operations::MailAction::ReadAssistant(scope));
    state.mail.open_assistant = Some(1);
    poll_mail(&mut state, &mut Tx::default());
    assert!(state.mail.open_assistant.is_none() && state.mail.actions.is_empty());
    assert!(!state.mail.busy);
    assert_eq!(state.panel.as_deref(), Some("bot-menu"));
}

#[test]
fn remote_login_input_survives_primary_updates_but_never_follows_another_job() {
    let mut state = State {
        ready: true,
        providers_computer: Some("studio".into()),
        panel: Some("providers".into()),
        ..State::default()
    };
    let path = state.providers_page();
    let login = |id: &str| {
        json!({
            "cli_jobs":[{"provider":"claude","id":id,"stage":"signing_in","takes_code":true}]
        })
    };
    apply_ev(&mut state, panel_ev(&path, Ok(login("first"))));
    let key = "provider-code-claude";
    state
        .edits
        .insert(key.into(), rune::TextEdit::new("typing"));
    apply_ev(&mut state, snap_ev(json!({"cli_jobs":[]}), vec![], vec![]));
    apply_ev(
        &mut state,
        panel_ev("/providers?computer=elsewhere", Ok(login("other"))),
    );
    apply_ev(&mut state, panel_ev(&path, Ok(login("first"))));
    assert!(state.edits.contains_key(key));
    apply_ev(&mut state, panel_ev(&path, Ok(login("second"))));
    assert!(!state.edits.contains_key(key));
    state
        .edits
        .insert(key.into(), rune::TextEdit::new("typing"));
    let mut confirmed = login("second");
    confirmed["cli_jobs"][0]["confirming"] = true.into();
    apply_ev(&mut state, panel_ev(&path, Ok(confirmed)));
    assert!(!state.edits.contains_key(key));
}

#[test]
fn a_node_move_drops_only_local_cli_picks_and_ignores_late_receipts() {
    for from in [Value::Null, json!("studio"), json!("laptop")] {
        for to in [Value::Null, json!("studio"), json!("laptop")] {
            if from == to {
                continue;
            }
            let mut state = State {
                backend_session: Some(3),
                selected: Some("b".into()),
                bots: vec![json!({"id":"b","computer":to,"provider":"codex"})],
                threads: vec![json!({"id":"tab","title":"Kept","model":{"model":"old"}})],
                ..State::default()
            };
            crate::view::panels::chat_model_node_changed(&mut state, "b");
            assert_eq!(state.threads[0]["title"], "Kept");
            assert_eq!(state.threads[0]["model"], Value::Null);
            for device in [from.clone(), to.clone()] {
                let current = device == to;
                apply_bot_saved(
                    &mut state,
                    3,
                    "b".into(),
                    json!({"id":"b","computer":device,"model":"choice","provider":"codex"}),
                    false,
                );
                assert_eq!(state.bots[0]["model"].is_string(), current);
                assert_eq!(
                    apply_tab_model_saved(
                        &mut state,
                        3,
                        "b".into(),
                        "tab".into(),
                        json!({"computer":device,"model":{"model":"override"}})
                    ),
                    current
                );
                assert_eq!(state.threads[0]["model"].is_object(), current);
            }
            state.bots[0]["vendor"] = json!("vendor");
            crate::view::panels::chat_model_node_changed(&mut state, "b");
            assert_eq!(state.threads[0]["model"]["model"], "override");
        }
    }
}

#[test]
fn refreshing_a_machine_cli_reloads_only_its_bots_model_catalogues() {
    let mut state = State {
        boot: json!({"team":{"admin":true}}),
        bots: vec![
            json!({"id":"studio-bot","computer":"studio","team":{"role":"admin"}}),
            json!({"id":"other-bot","computer":"other","team":{"role":"admin"}}),
        ],
        selected: Some("studio-bot".into()),
        ..State::default()
    };
    let studio = state.providers_path(Some("studio-bot"));
    let other = state.providers_path(Some("other-bot"));
    for path in [&studio, &other] {
        state
            .panel_cache
            .insert(path.clone(), json!({"providers":[]}));
    }
    let settings = "/providers?computer=studio";
    let refreshed = json!({
        "isolated_primary":true,"machine_cli_subscriptions":true,"node_vendors":true,
        "providers":[{"id":"codex","installed":true,"enabled":true,"signed_in":true}]
    });
    assert!(apply_ev(
        &mut state,
        panel_ev(settings, Ok(refreshed.clone()))
    ));
    assert_eq!(state.panel_cache[settings], refreshed);
    assert!(!state.panel_cache.contains_key(&studio));
    assert!(state.panel_cache.contains_key(&other));
    state.panel_cache.insert(studio.clone(), refreshed.clone());
    let mut same_models = refreshed;
    same_models["cli_jobs"] = json!([{"id":"j","stage":"signing_in"}]);
    apply_ev(&mut state, panel_ev(settings, Ok(same_models.clone())));
    assert!(
        state.panel_cache.contains_key(&studio),
        "an unchanged poll must keep the catalogue"
    );
    same_models["providers"][0]["signed_in"] = false.into();
    apply_ev(&mut state, panel_ev(settings, Ok(same_models)));
    assert!(!state.panel_cache.contains_key(&studio));
    assert!(state.panel_cache.contains_key(&other));
}

#[test]
fn a_failed_cli_upgrade_stays_with_its_provider_and_computer() {
    use crate::view::bot_details::{self, Tab};

    const FAILURE: &str = "测试升级失败";
    let mut state = State::default();
    crate::fixtures::chat(&mut state);
    state.boot["cli_jobs"] = json!([{"provider":"claude","id":"u","stage":"upgrading"}]);
    bot_details::open(&mut state, "fixture-main", 700.0);
    state.bot_details.tab = Some(Tab::Access);
    let mut rt = runtime(state, (700.0, 900.0));
    rt.frame(0.0);
    assert!(rt.find("bot-details-body").is_some());

    rt.update(|s, tx| {
        let mut boot = s.boot.clone();
        boot["cli_jobs"][0]["stage"] = "failed".into();
        boot["cli_jobs"][0]["error"] = FAILURE.into();
        let bots = s.bots.clone();
        assert!(apply(s, snap_ev(boot, bots, vec![]), tx));
    });
    rt.frame(0.0);
    assert!(rt.find("bot-details-error").is_none() && rt.state.error.is_none());

    let shows_failure = |rt: &rune::Runtime<State>| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(FAILURE))
    };
    rt.update(|s, _| {
        s.panel = Some("providers".into());
        set_edit(s, "settings-mobile-reading", "on");
        set_edit(s, "providers-open", "claude");
        s.panel_cache
            .insert("/providers".into(), crate::fixtures::providers());
    });
    settle(&mut rt);
    assert!(shows_failure(&rt));

    rt.update(|s, _| {
        s.providers_computer = Some("mac-0123456789ab".into());
        let path = s.providers_page();
        let mut remote = crate::fixtures::providers();
        remote["node_vendors"] = true.into();
        s.panel_cache.insert(path, remote);
    });
    settle(&mut rt);
    assert!(!shows_failure(&rt));
}

#[test]
fn start_screen_waits_for_the_saved_look_and_background_then_never_returns() {
    for cached in [false, true] {
        check_startup_background(cached);
    }
}

fn check_startup_background(cached: bool) {
    let (mut state, receive, events) = connected();
    let k = crate::theme::kit(false);
    let shown = |s: &State| crate::onboarding::view(s, &k, true, (1280.0, 860.0)).is_some();
    assert!(shown(&state), "the saved appearance has not arrived");
    // The worker sends the preferences before the first Bot list.
    events
        .send(restored_preferences(0, json!({"selected":"alpha"})))
        .unwrap();
    poll_once(&mut state);
    poll_once(&mut state);
    assert!(
        shown(&state),
        "the Bot list has not said whether there is a background"
    );
    assert!(!state.settled);
    // The same background read is required when adopting a matching saved session.
    state.snapshot_preview = cached;
    events
        .send(snap_ev(
            json!({}),
            vec![json!({"id":"alpha","name":"A","background":"0123456789abcdef"})],
            vec![],
        ))
        .unwrap();
    poll_once(&mut state);
    assert!(shown(&state), "the open Bot's background is still reading");
    // poll already asked for the background; answer that read.
    let read = receive
        .try_iter()
        .find_map(|command| match command {
            Command::Async(job) => job.background,
            _ => None,
        })
        .expect("the background is read");
    crate::view::bot_details::background::receive(&mut state, read, Err("gone".into()));
    assert!(
        !shown(&state),
        "a failed read does not hold the start screen"
    );
    poll_once(&mut state);
    assert!(state.settled);
    state.bridge.as_mut().unwrap().preferences_loaded = false;
    assert!(
        !shown(&state),
        "after the workbench shows, reloads never bring the dots back"
    );
}

#[test]
fn the_startup_update_gate_draws_the_look_this_device_saved_last() {
    let profile = tempfile::tempdir().unwrap();
    let mut chosen = State {
        glass_mode: "clay".into(),
        colour_theme: "coral".into(),
        theme_mode: "dark".into(),
        dark: true,
        ..State::default()
    };
    chosen.selected = Some("bot".into());
    let scope = genmubot_client_core::PreferenceScope {
        owner: "me".into(),
        primary: "mac".into(),
    };
    genmubot_client_core::Preferences::load(Some(profile.path()))
        .unwrap()
        .save_snapshot(&scope, &saved(&chosen))
        .unwrap();
    // A cold start draws the gate before the primary answers.
    let mut state = State {
        startup_update: true,
        ..State::default()
    };
    let default = crate::theme::with_system(&state, false).c.page;
    restore_look(&mut state, profile.path());
    assert_eq!(
        (state.glass_mode.as_str(), state.colour_theme.as_str()),
        ("clay", "coral")
    );
    assert_eq!(state.theme_mode, "dark");
    assert_eq!(
        crate::theme::with_system(&state, false).c.page,
        crate::theme::with_system(&chosen, false).c.page
    );
    assert_ne!(crate::theme::with_system(&state, false).c.page, default);
    assert!(state.selected.is_none(), "only the look comes back");
}

#[test]
fn restore_look_restores_owner_bar_on_cold_start_without_waiting_for_boot() {
    let profile = tempfile::tempdir().unwrap();
    let chosen = State {
        owner_bar: vec!["usage".into(), "market".into(), "settings".into()],
        ..State::default()
    };
    let scope = genmubot_client_core::PreferenceScope {
        owner: "me".into(),
        primary: "mac".into(),
    };
    genmubot_client_core::Preferences::load(Some(profile.path()))
        .unwrap()
        .save_snapshot(&scope, &saved(&chosen))
        .unwrap();

    let mut cold = State::default();
    assert_eq!(cold.owner_bar, vec!["usage", "market"]);
    restore_look(&mut cold, profile.path());
    assert_eq!(cold.owner_bar, vec!["usage", "market", "settings"]);
}

#[test]
fn the_remote_screen_left_open_reads_again_when_the_backend_comes_back() {
    let mut state = State {
        backend_session: Some(7),
        panel: Some(crate::view::panels::screen::PAGE.into()),
        ..State::default()
    };
    apply_ev(&mut state, Event::SessionReset);
    state.actions.clear();
    apply_ev(&mut state, Event::Connected(8));
    assert!(matches!(
        state.actions.as_slice(),
        [Action::Scoped { session: 8, action }] if matches!(**action, Action::Screen(_))
    ));
}

#[test]
fn a_failed_sign_out_keeps_the_window_on_its_account() {
    let mut state = State {
        leave_after_sign_out: Some(2),
        ..State::default()
    };
    apply_ev(&mut state, Event::SignOutFinished(false));
    apply_ev(
        &mut state,
        Event::Finished {
            operation: 1,
            reply: Err("网络错误".into()),
        },
    );
    assert_eq!(state.leave_after_sign_out, None);
    apply_ev(&mut state, Event::SessionReset);
    assert_eq!(state.account_request, None);
}

#[test]
fn a_regular_completion_preserves_the_pending_sign_out_destination() {
    let mut state = State {
        leave_after_sign_out: Some(2),
        ..State::default()
    };
    apply_ev(
        &mut state,
        Event::Finished {
            operation: 1,
            reply: Ok(()),
        },
    );
    assert_eq!(state.leave_after_sign_out, Some(2));
    assert_eq!(state.account_request, None);
}

#[test]
fn only_a_confirmed_sign_out_switches_to_the_next_account() {
    let mut state = State {
        leave_after_sign_out: Some(2),
        ..State::default()
    };
    // A request can be rejected before reaching the worker; reconnect is not success.
    apply_ev(&mut state, Event::SessionReset);
    assert_eq!(state.leave_after_sign_out, None);
    assert_eq!(state.account_request, None);

    state.leave_after_sign_out = Some(2);
    apply_ev(&mut state, Event::SignOutFinished(true));
    apply_ev(&mut state, Event::SessionReset);
    assert_eq!(
        state.account_request,
        Some(crate::model::AccountRequest::Switch(2))
    );
    assert!(state.recovering_account);
}

/// One page is open, and its session ended.
fn a_page_of_an_ended_session() -> State {
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    use genmubot_client_core::collab::{self, Kind, live::Replica};
    use genmubot_client_core::{Api, Server};
    let doc = collab::load(Kind::Page, "一\n").unwrap();
    let reply = json!({"generation": "g", "kind": "page", "writable": true, "peers": [],
        "state": B64.encode(collab::state(&doc)), "seq": 0});
    let ended = Api::new(1, Arc::new(Server::failed("gone".into())), Some(1));
    let link =
        crate::view::space::Link::open_with_wake(ended, "mine/计划.md", "A", Arc::new(|| ()), None);
    link.shared.lock().unwrap().replica = Some(Replica::join(&reply).unwrap());
    let mut state = State::default();
    state.documents.insert("mine/计划.md".into(), link.into());
    state
}

#[test]
fn a_page_closed_while_the_server_is_away_is_opened_once_more_to_send_its_words() {
    use crate::view::space::{Link, close, poll};
    let path = "mine/计划.md";
    let mut state = a_page_of_an_ended_session();
    let asked = |state: &State| {
        let open = |action: &Action| matches!(action, Action::OpenDocument(at) if at == path);
        let scoped = |a: &&Action| matches!(a, Action::Scoped { action, .. } if open(action));
        state.actions.iter().filter(scoped).count()
    };
    close(&mut state, path);
    // Nobody takes its words yet.
    poll(&mut state, &mut Tx::default());
    assert_eq!(asked(&state), 0);
    (state.ready, state.backend_session) = (true, Some(2));
    for _ in 0..2 {
        poll(&mut state, &mut Tx::default());
        assert_eq!(asked(&state), 1);
    }
    // The link of the next session takes them over from the one still there, then closes.
    let words = state.documents[path].shared.lock().unwrap().replica.take();
    let event = Event::DocumentOpened {
        session: 2,
        path: path.into(),
        link: Arc::new(Link::detached(path, words.unwrap())),
    };
    apply_ev(&mut state, event);
    poll(&mut state, &mut Tx::default());
    assert!(state.documents.is_empty() && state.opening.is_empty());
}

#[test]
fn a_session_reset_keeps_an_open_document_and_opens_it_again() {
    let mut state = a_page_of_an_ended_session();
    state.opening.insert("mine/计划.md".into());
    apply_ev(&mut state, Event::SessionReset);
    // What was typed in it and not sent is still there, to go on in the next session.
    assert!(state.documents.contains_key("mine/计划.md"));
    crate::view::space::open(&mut state, "mine/计划.md");
    assert!(matches!(&state.actions[..], [Action::OpenDocument(path)] if path == "mine/计划.md"));
    // Another account's document of the same name is not this one.
    reset_business_state(&mut state);
    assert!(state.documents.is_empty() && state.opening.is_empty());
}

#[test]
fn a_narrowed_usage_sheet_opens_narrowed_again() {
    let mut state = State::default();
    state.usage.wide = false;
    // What this device keeps between launches.
    let kept = genmubot_client_core::navigation_preferences(&saved(&state));
    let mut again = State::default();
    apply_ev(&mut again, prefs_ev(1, "owner", "mac", kept));
    assert!(!again.usage.wide);
}

#[test]
fn the_open_providers_page_reads_its_list_again_every_few_seconds() {
    let (mut state, _commands, _events) = connected();
    let mut tx = Tx::default();
    let now = Instant::now();
    poll_providers(&mut state, now, &mut tx);
    assert_eq!(state.providers_due, None);

    state.panel = Some("providers".into());
    poll_providers(&mut state, now, &mut tx);
    assert_eq!(
        count_reads(&state, "/providers"),
        0,
        "opening the page has just read it"
    );
    poll_providers(&mut state, now + Duration::from_secs(1), &mut tx);
    assert_eq!(count_reads(&state, "/providers"), 0);
    poll_providers(&mut state, now + Duration::from_secs(3), &mut tx);
    assert_eq!(count_reads(&state, "/providers"), 1);

    state.panel = None;
    poll_providers(&mut state, now + Duration::from_secs(9), &mut tx);
    assert_eq!(state.providers_due, None);
    assert_eq!(count_reads(&state, "/providers"), 1);
}

#[test]
fn chat_keystrokes_and_idle_polls_do_not_reexport_mail_cache() {
    use crate::mail_operations::{Folder, MailStatus, Page, Summary};

    let (mut state, receive, _events) = connected();
    state.bridge.as_mut().unwrap().preferences_loaded = true;
    state.mail.open("mail-1".into());
    {
        let b = state.mail.mailbox_mut().unwrap();
        b.status = Some(MailStatus {
            address: Some("me@example.test".into()),
            protocol: "imap".into(),
            attachments: true,
            rich_text: true,
            ..Default::default()
        });
        b.folders = vec![Folder {
            name: "INBOX".into(),
            role: Some("inbox".into()),
            label: "Inbox".into(),
        }];
        let list = (0..50)
            .map(|i| Summary {
                id: format!("msg-{i}"),
                from: Some("sender@example.test".into()),
                to: Some("me@example.test".into()),
                subject: Some(format!("Subject {i}")),
                date: Some("2026-12-07T00:00:00Z".into()),
                seen: Some(false),
                flagged: Some(false),
            })
            .collect();
        let key = b.key();
        b.pages.insert(key, Page { list, more: false });
        b.list_revision = b.list_revision.wrapping_add(1);
    }

    // Initial poll exports mailCache once.
    poll_once(&mut state);
    assert_eq!(state.mail.export_cache_calls.get(), 1);
    let _ = receive.try_iter().count();

    // Idle polls hit the zero-allocation fingerprint fast path: no prefs sent, no cache re-export.
    for _ in 0..10 {
        poll_once(&mut state);
    }
    assert_eq!(state.mail.export_cache_calls.get(), 1);
    assert!(receive.try_recv().is_err());

    // Typing in the chat composer debounces draft-only saves and reuses cached mailCache!
    for ch in "hello world typing".chars() {
        state.composer.text.push(ch);
        poll(&mut state, 0.1, &mut Tx::default());
        assert!(
            receive.try_recv().is_err(),
            "rapid composer keystrokes within debounce window must not spam Command::Preferences"
        );
    }
    assert_eq!(
        state.mail.export_cache_calls.get(),
        1,
        "chat keystrokes must never re-run 512 KB export_cache()"
    );
    // Once the debounce window elapses, one coalesced Command::Preferences flushes the draft.
    poll(&mut state, 0.6, &mut Tx::default());
    let cmd = receive
        .try_recv()
        .expect("debounced composer edit flushes preferences after window");
    match cmd {
        Command::Preferences { value, .. } => {
            assert_eq!(value["drafts"]["alpha"], state.composer.text);
            assert!(value["mailCache"]["mail-1"].is_object());
        }
        _ => panic!("expected Command::Preferences"),
    }
    assert_eq!(
        state.mail.export_cache_calls.get(),
        1,
        "flushed draft save must reuse cached mailCache without re-exporting"
    );

    // Changing mailbox state invalidates cache_revision and re-exports once.
    {
        let b = state.mail.mailbox_mut().unwrap();
        b.list_revision = b.list_revision.wrapping_add(1);
    }
    poll_once(&mut state);
    assert_eq!(state.mail.export_cache_calls.get(), 2);
}

#[test]
fn open_providers_page_does_not_double_poll_on_snapshots() {
    let (mut state, _commands, _events) = connected();
    let mut tx = Tx::default();
    let now = Instant::now();
    // Initial snapshot lands before the user opens the providers panel.
    let snap = || snap_ev(json!({"cli_jobs":[]}), vec![json!({"id":"alpha"})], vec![]);
    apply_ev(&mut state, snap());
    state.actions.clear();

    state.panel = Some("providers".into());
    // Opening the page arms poll_providers' 3s timer.
    poll_providers(&mut state, now, &mut tx);
    assert!(state.providers_due.is_some());

    // Snapshots with unchanged cli_jobs must NOT fire duplicate /providers reads.
    for _ in 0..3 {
        apply_ev(&mut state, snap());
    }
    assert_eq!(
        count_reads(&state, "/providers"),
        0,
        "snapshots must not double-poll /providers while poll_providers timer is armed"
    );

    // The worker handles a stage change before emitting the snapshot. Do not read it twice.
    apply_ev(
        &mut state,
        snap_ev(
            json!({"cli_jobs":[{"id":"j1","provider":"codex","stage":"signing_in"}]}),
            vec![json!({"id":"alpha"})],
            vec![],
        ),
    );
    assert_eq!(count_reads(&state, "/providers"), 0);
}

#[test]
fn handoff_and_rollback_preview_clear_on_all_dispatch_failures() {
    use crate::composition::{RevertTurn, Scope};
    use crate::view::changes::{RollbackPreview, scope_key};

    // 1. Busy rejection clears handoff_in_flight and fails loading rollback preview.
    let (mut state, _commands, _events) = connected();
    state.developer = true;
    state.bots = vec![json!({"id": "alpha", "name": "Alpha"})];
    assert!(state.queue_handoff_thread());
    assert!(state.handoff_in_flight.is_some());
    assert!(state.queue_revert_turn_with("t1", Vec::new(), true, true));
    state.changes.preview = Some(RollbackPreview {
        key: scope_key("alpha", "t1"),
        loading: true,
        result: None,
    });
    state
        .bridge
        .as_mut()
        .unwrap()
        .pending_operations
        .insert(1, PendingOperation::Blocking);
    poll_once(&mut state);
    assert!(state.handoff_in_flight.is_none());
    let preview = state
        .changes
        .preview
        .as_ref()
        .expect("preview kept with error");
    assert!(!preview.loading);
    assert!(matches!(preview.result, Some(Err(_))));

    // 2. bridge.session.is_none() clears handoff_in_flight and fails loading rollback preview.
    let (mut state, _commands, _events) = connected();
    state.bridge.as_mut().unwrap().session = None;
    let scope = Scope::new(0, "alpha", None);
    state.handoff_in_flight = Some(scope.clone());
    state.actions.push(Action::HandoffThread {
        scope: scope.clone(),
        bot: "alpha".into(),
        source_thread: None,
    });
    state.changes.preview = Some(RollbackPreview {
        key: scope_key("alpha", "t2"),
        loading: true,
        result: None,
    });
    state.actions.push(Action::RevertTurn(
        RevertTurn::new(scope, "t2")
            .unwrap()
            .with_cumulative(true)
            .with_dry_run(true),
    ));
    poll_once(&mut state);
    assert!(state.handoff_in_flight.is_none());
    let preview = state
        .changes
        .preview
        .as_ref()
        .expect("preview kept with error");
    assert!(!preview.loading);
    assert!(matches!(preview.result, Some(Err(_))));

    // 3. Dropped command channel clears handoff_in_flight and fails loading rollback preview.
    let (mut state, commands, _events) = connected();
    drop(commands);
    state.developer = true;
    state.bots = vec![json!({"id": "alpha", "name": "Alpha"})];
    assert!(state.queue_handoff_thread());
    state.changes.preview = Some(RollbackPreview {
        key: scope_key("alpha", "t3"),
        loading: true,
        result: None,
    });
    poll_once(&mut state);
    assert!(state.handoff_in_flight.is_none());
    let preview = state
        .changes
        .preview
        .as_ref()
        .expect("preview kept with error");
    assert!(!preview.loading);
    assert!(matches!(preview.result, Some(Err(_))));
}

#[test]
fn late_thread_handoff_only_switches_when_user_stayed_on_source_conversation() {
    use crate::composition::Scope;

    let (mut state, _commands, _events) = connected();
    state.bots = vec![
        json!({"id": "alpha", "name": "Alpha"}),
        json!({"id": "beta", "name": "Beta"}),
    ];
    state.selected = Some("alpha".into());
    state.thread = Some("t-old".into());
    let scope = Scope::new(0, "alpha", Some("t-old"));

    // User switched to another bot before handoff finished -> must not yank selection back.
    state.handoff_in_flight = Some(scope.clone());
    state.selected = Some("beta".into());
    state.thread = None;
    let s1 = scope.clone();
    apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_thread_compact(s, s1, Ok(json!({"thread_id": "t-new", "title": "Summary"})))
        })),
    );
    assert!(state.handoff_in_flight.is_none());
    assert_eq!(state.selected.as_deref(), Some("beta"));
    assert_eq!(state.thread.as_deref(), None);

    // User stayed on same bot but switched to another thread -> must not yank thread.
    state.selected = Some("alpha".into());
    state.thread = Some("t-other".into());
    state.handoff_in_flight = Some(scope.clone());
    let s2 = scope.clone();
    apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_thread_compact(
                s,
                s2,
                Ok(json!({"thread_id": "t-new-2", "title": "Summary 2"})),
            )
        })),
    );
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert_eq!(state.thread.as_deref(), Some("t-other"));

    // User stayed on exact source bot + thread -> switches to the new thread.
    state.selected = Some("alpha".into());
    state.thread = Some("t-old".into());
    state.handoff_in_flight = Some(scope.clone());
    apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_thread_compact(
                s,
                scope,
                Ok(json!({"thread_id": "t-new-3", "title": "Summary 3"})),
            )
        })),
    );
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert_eq!(state.thread.as_deref(), Some("t-new-3"));
}

#[test]
fn thread_fork_switches_to_new_thread_and_posts_to_fork_endpoint() {
    use crate::composition::Scope;

    let scope = Scope::new(0, "alpha", Some("t-origin"));
    let expected_reply = json!({
        "ok": true,
        "thread": "t-forked-1",
        "source_thread": "t-origin",
        "title": "Forked branch",
        "threads": [
            {"id": "t-origin", "title": "Origin"},
            {"id": "t-forked-1", "title": "Forked branch"}
        ],
        "forked_from_task": "task-99",
        "included_turns": 3
    });

    #[cfg(unix)]
    let reply = {
        use genmubot_client_core::Api;
        use std::io::{Read, Write};
        use std::net::TcpListener;

        // 1. Worker posts to POST /api/bots/{id}/threads/fork with exact payload.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body_text = expected_reply.to_string();
        let server_thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body_text.len(),
                body_text
            );
            stream.write_all(response.as_bytes()).unwrap();
            raw
        });

        let home = tempfile::tempdir().unwrap();
        let (owned, session) = ready_backend(port, home.path());
        let mut api = Api::new(port, owned.clone(), Some(session));
        api.csrf = "fixture-csrf-token".into();
        let result = worker::mutate_for_test(
            &api,
            Action::ForkThread {
                scope: scope.clone(),
                bot: "alpha".into(),
                source_thread: Some("t-origin".into()),
                up_to_task_id: "task-99".into(),
            },
            Some("alpha"),
        );
        owned.quit();
        let reply = result.expect("fork POST succeeds");

        let raw_req = server_thread.join().unwrap();
        assert!(
            raw_req.starts_with("POST /api/bots/alpha/threads/fork "),
            "unexpected request line: {raw_req}"
        );
        let body_json: Value =
            serde_json::from_str(raw_req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body_json["source_thread"], json!("t-origin"));
        assert_eq!(body_json["up_to_task_id"], json!("task-99"));
        reply
    };
    #[cfg(not(unix))]
    let reply = expected_reply;

    // 2. apply_thread_fork refreshes state.threads and switches to the new forked thread.
    let (mut state, _commands, _events) = connected();
    state.bots = vec![json!({"id": "alpha", "name": "Alpha"})];
    state.selected = Some("alpha".into());
    state.thread = Some("t-origin".into());
    state.handoff_in_flight = Some(scope.clone());
    apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_thread_fork(s, scope, Ok(reply))
        })),
    );
    assert!(state.handoff_in_flight.is_none());
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert_eq!(state.thread.as_deref(), Some("t-forked-1"));
    assert!(state.threads.iter().any(|t| t["id"] == "t-forked-1"));
    assert_eq!(
        state.notice.as_deref(),
        Some(crate::theme::tr("已从这里新开对话").as_str())
    );
}

#[test]
fn compact_notice_belongs_to_the_chat_that_requested_it() {
    let (mut state, _commands, _events) = connected();
    state.selected = Some("alpha".into());
    state.thread = Some("original".into());
    let scope =
        crate::composition::Scope::new(state.backend_session.unwrap(), "alpha", Some("original"));
    let reply = json!({"in_place":true,"task_id":"compact-1"});
    apply_thread_compact(&mut state, scope.clone(), Ok(reply.clone()));
    assert_eq!(state.notice.as_deref(), Some("正在压缩上下文…"));
    state.select_thread(Some("other".into()));
    assert!(state.notice.is_none() && state.pending_compact_task.is_none());
    state.notice = Some("other update".into());
    apply_thread_compact(&mut state, scope, Ok(reply));
    assert!(state.pending_compact_task.is_none());
    assert_eq!(state.notice.as_deref(), Some("other update"));
    state.clear_compact_notice();
    assert_eq!(state.notice.as_deref(), Some("other update"));
}

#[test]
fn in_place_thread_compact_stays_on_same_thread_rereads_dev_context_and_posts_compact_endpoint() {
    use crate::composition::Scope;

    let scope = Scope::new(0, "alpha", Some("t-origin"));
    let expected_reply = json!({
        "ok": true,
        "thread_id": "t-origin",
        "task_id": "compact-task-1",
        "in_place": true
    });

    #[cfg(unix)]
    let reply = {
        use genmubot_client_core::Api;
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body_text = expected_reply.to_string();
        let server_thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body_text.len(),
                body_text
            );
            stream.write_all(response.as_bytes()).unwrap();
            raw
        });

        let home = tempfile::tempdir().unwrap();
        let (owned, session) = ready_backend(port, home.path());
        let mut api = Api::new(port, owned.clone(), Some(session));
        api.csrf = "fixture-csrf-token".into();
        let result = worker::mutate_for_test(
            &api,
            Action::HandoffThread {
                scope: scope.clone(),
                bot: "alpha".into(),
                source_thread: Some("t-origin".into()),
            },
            Some("alpha"),
        );
        owned.quit();
        let reply = result.expect("compact POST succeeds");

        let raw_req = server_thread.join().unwrap();
        assert!(
            raw_req.starts_with("POST /api/bots/alpha/threads/compact "),
            "unexpected request line: {raw_req}"
        );
        let body_json: Value =
            serde_json::from_str(raw_req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body_json["source_thread"], json!("t-origin"));
        reply
    };
    #[cfg(not(unix))]
    let reply = expected_reply;

    let (mut state, _commands, _events) = connected();
    state.bots = vec![json!({"id": "alpha", "name": "Alpha"})];
    state.selected = Some("alpha".into());
    state.thread = Some("t-origin".into());
    let ctx_path = crate::view::dev_context_path("alpha", Some("t-origin"));
    state.panel_cache.insert(
        ctx_path.clone(),
        json!({"context": {"used_tokens": 160000}}),
    );
    state.handoff_in_flight = Some(scope.clone());
    apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_thread_compact(s, scope, Ok(reply))
        })),
    );
    assert!(state.handoff_in_flight.is_none());
    assert_eq!(state.selected.as_deref(), Some("alpha"));
    assert_eq!(
        state.thread.as_deref(),
        Some("t-origin"),
        "in-place compaction must keep the user on the same thread"
    );
    assert!(
        state.panel_cache.contains_key(&ctx_path),
        "dev-context cache must not be prematurely evicted before compaction finishes"
    );
    assert_eq!(state.notice.as_deref(), Some(State::COMPACT_NOTICE));

    // Background / fast-fallback completion (without polling running=true first) reads ctx_path
    // again once the completed compact message arrives in apply_prepared_chat.
    let asked = |state: &State| {
        let asked = asked_beside_the_chat(state);
        asked.iter().filter(|p| p.contains("/dev-context?")).count()
    };
    assert_eq!(asked(&state), 0);
    let mut tx = Tx::default();
    let view = state.chat_view;
    let applied = apply_fixture_chat(
        &mut state,
        view,
        "alpha".into(),
        Some("t-origin".into()),
        json!({
            "bot": {"id": "alpha"},
            "entries": [
                {
                    "id": 100,
                    "task_id": "compact-task-1",
                    "kind": "user_message",
                    "origin": "compact",
                    "content": "压缩上下文",
                    "task": {"id": "compact-task-1", "status": "completed"}
                },
                {
                    "id": 101,
                    "task_id": "compact-task-1",
                    "kind": "event",
                    "origin": "compact",
                    "event": {
                        "kind": "output",
                        "data": {"type": "result", "subtype": "success", "result": "摘要完成"}
                    }
                }
            ],
            "running": false,
            "threads": [{"id": "t-origin", "title": "Origin"}]
        }),
        &mut tx,
    );
    assert!(applied);
    assert_eq!(
        asked(&state),
        1,
        "completed compact message must read a stale dev-context meter again even when was_running was false"
    );
    assert_eq!(
        state.panel_cache[&ctx_path]["context"]["used_tokens"], 160000,
        "the old meter stays until the answer"
    );
    assert_eq!(
        state.last_seen_compact.get(&ctx_path).map(String::as_str),
        Some("100")
    );
    assert_eq!(
        state.notice, None,
        "compaction notice banner must clear once in-place compaction finishes"
    );

    // Subsequent poll with the same completed compact ID does NOT thrash the fresh meter cache.
    state.panel_cache.insert(
        ctx_path.clone(),
        json!({"context": {"used_tokens": 1200, "turns": 0}}),
    );
    let view2 = state.chat_view;
    apply_fixture_chat(
        &mut state,
        view2,
        "alpha".into(),
        Some("t-origin".into()),
        json!({
            "bot": {"id": "alpha"},
            "entries": [
                {
                    "id": 100,
                    "task_id": "compact-task-1",
                    "kind": "user_message",
                    "origin": "compact",
                    "content": "压缩上下文",
                    "task": {"id": "compact-task-1", "status": "completed"}
                },
                {
                    "id": 101,
                    "task_id": "compact-task-1",
                    "kind": "event",
                    "origin": "compact",
                    "event": {
                        "kind": "output",
                        "data": {"type": "result", "subtype": "success", "result": "摘要完成"}
                    }
                }
            ],
            "running": false,
            "threads": [{"id": "t-origin", "title": "Origin"}]
        }),
        &mut tx,
    );
    assert_eq!(state.panel_cache[&ctx_path]["context"]["used_tokens"], 1200);
    assert_eq!(asked(&state), 1);

    // Fast-failed in-place compaction must clear the compaction notice banner
    // (while a stale pre-compact poll that has not seen the task yet keeps the notice).
    let fail_scope = Scope::new(state.backend_session.unwrap(), "alpha", Some("t-origin"));
    state.handoff_in_flight = Some(fail_scope.clone());
    apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_thread_compact(
                s,
                fail_scope,
                Ok(json!({
                    "ok": true,
                    "thread_id": "t-origin",
                    "task_id": "compact-task-fail",
                    "in_place": true
                })),
            )
        })),
    );
    assert_eq!(state.notice.as_deref(), Some(State::COMPACT_NOTICE));
    let stale_view = state.chat_view;
    apply_fixture_chat(
        &mut state,
        stale_view,
        "alpha".into(),
        Some("t-origin".into()),
        json!({
            "bot": {"id": "alpha"},
            "entries": [],
            "running": false,
            "threads": [{"id": "t-origin", "title": "Origin"}]
        }),
        &mut tx,
    );
    assert_eq!(
        state.notice.as_deref(),
        Some(State::COMPACT_NOTICE),
        "stale poll before the compact task appears must not clear the notice prematurely"
    );
    let fail_view = state.chat_view;
    apply_fixture_chat(
        &mut state,
        fail_view,
        "alpha".into(),
        Some("t-origin".into()),
        json!({
            "bot": {"id": "alpha"},
            "entries": [
                {
                    "id": 102,
                    "task_id": "compact-task-fail",
                    "kind": "user_message",
                    "origin": "compact",
                    "content": "压缩上下文",
                    "task": {"id": "compact-task-fail", "status": "failed"}
                },
                {
                    "id": 103,
                    "task_id": "compact-task-fail",
                    "kind": "event",
                    "origin": "compact",
                    "event": {
                        "kind": "failed",
                        "data": {"message": "执行失败"}
                    }
                }
            ],
            "running": false,
            "threads": [{"id": "t-origin", "title": "Origin"}]
        }),
        &mut tx,
    );
    assert_eq!(
        state.notice, None,
        "failed in-place compaction must clear the stuck compaction notice banner"
    );

    // Error recovery: rejected /threads/compact clears handoff_in_flight and surfaces state.error.
    let err_scope = Scope::new(state.backend_session.unwrap(), "alpha", Some("t-origin"));
    state.handoff_in_flight = Some(err_scope.clone());
    apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_thread_compact(s, err_scope, Err("当前对话暂无可压缩的上下文".into()))
        })),
    );
    assert!(state.handoff_in_flight.is_none());
    assert!(state.error.is_some());

    // Guards: queue_handoff_thread blocks when running, archived, or non-admin on :shared.
    state.running = true;
    assert!(!state.queue_handoff_thread());
    state.running = false;
    state.messages = vec![json!({"id": 200, "origin": "compact", "running": true})];
    assert!(state.compact_running());
    assert!(!state.queue_handoff_thread());
    state.messages.clear();
    state.threads = vec![json!({"id": "t-origin", "archived": true})];
    assert!(!state.queue_handoff_thread());
}

/// What the open chat asked for since `actions` was last cleared, without the leading `/bots/`.
fn asked_beside_the_chat(s: &State) -> Vec<&str> {
    let mut paths: Vec<_> = s
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::ReadPanel(path) => path.strip_prefix("/bots/"),
                _ => None,
            },
            _ => None,
        })
        .collect();
    paths.sort_unstable();
    paths
}

/// A reply, a compaction, another model or a deleted turn makes the context figures old, not
/// unknown: the ring and its open tab stay until the answer to the one read each asks for.
#[test]
fn the_context_figures_stay_in_sight_until_the_next_read_answers() {
    let path = crate::view::dev_context_path("alpha", None);
    let mut rt = rune::Runtime::new(
        State {
            ready: true,
            backend_session: Some(7),
            bots: vec![json!({"id": "alpha", "name": "Alpha", "model": "small"})],
            selected: Some("alpha".into()),
            chat_side: true,
            ..State::default()
        },
        crate::view::view,
        (1280., 860.),
        rune::Env::new(false, 1.),
    );
    let page = |s: &mut State, tx: &mut Tx, status: &str, compacted: bool| {
        let mut entries = vec![
            json!({"id": 10, "kind": "user_message", "task_id": "t1", "payload": {"content": "Q"}}),
        ];
        let mut tasks = vec![json!({"id": "t1", "status": status})];
        if compacted {
            entries.push(json!({
                "id": 20, "kind": "user_message", "task_id": "t2", "origin": "compact", "content": "压缩上下文"
            }));
            tasks.push(json!({"id": "t2", "status": "completed"}));
        }
        let body = json!({"bot": {"id": "alpha"}, "entries": entries, "tasks": tasks});
        apply_fixture_chat(s, s.chat_view, "alpha".into(), None, body, tx);
    };
    let mut step = |what: &str, reads: usize, shown: bool, change: &dyn Fn(&mut State, &mut Tx)| {
        rt.state.actions.clear();
        rt.update(change);
        for _ in 0..3 {
            rt.settle_all();
            rt.frame(0.0);
        }
        let asked = asked_beside_the_chat(&rt.state);
        let asked = asked.iter().filter(|p| p.ends_with("/dev-context")).count();
        assert_eq!(asked, reads, "{what}");
        for key in [crate::view::conversation::CONTEXT_MENU, "chat-side-context"] {
            assert_eq!(rt.find(key).is_some(), shown, "{key} after {what}");
        }
    };
    let answer = |s: &mut State, reply: Result<Value, String>| {
        apply_panel(s, path.clone(), reply);
    };
    step("opening", 1, false, &|s, tx| page(s, tx, "running", false));
    step("the figures", 0, true, &|s, _| {
        s.chat_side_tab = crate::model::ChatSideTab::Context;
        answer(
            s,
            Ok(json!({"context": {"used_tokens": 60_000, "max_tokens": 200_000}})),
        )
    });
    step("a reply", 1, true, &|s, tx| page(s, tx, "completed", false));
    step("no news", 0, true, &|s, tx| page(s, tx, "completed", false));
    step("a compaction", 1, true, &|s, tx| {
        page(s, tx, "completed", true)
    });
    step("another model", 1, true, &|s, _| {
        let saved = json!({"id": "alpha", "model": "large"});
        assert!(apply_bot_saved(s, 7, "alpha".into(), saved, false));
    });
    step("a deleted turn", 1, true, &|s, _| {
        let scope = crate::composition::Scope::new(7, "alpha", None);
        assert!(apply_turn_forgot(s, scope, "t1".into()));
    });
    step("a failed read", 0, false, &|s, _| {
        answer(s, Err("offline".into()))
    });
    step("the next page", 0, false, &|s, tx| {
        page(s, tx, "completed", true)
    });
}

/// The header is drawn once and does not notice that another conversation is open, so the page of
/// that one asks for what stands beside it: figures, saved messages and recent cards.
#[test]
fn an_opened_conversation_asks_once_for_what_stands_beside_it() {
    let mut rt = rune::Runtime::new(
        State {
            bots: ["alpha", "beta"]
                .map(|id| json!({"id": id, "name": id}))
                .into(),
            selected: Some("alpha".into()),
            chat_side: true,
            settled: true,
            ..State::default()
        },
        crate::view::view,
        (1280., 860.),
        rune::Env::new(false, 1.),
    );
    // A restored conversation is drawn before the app is ready.
    for _ in 0..3 {
        rt.settle_all();
        rt.frame(0.0);
    }
    assert!(rt.presented("chat-header").is_some());
    let mut step = |bot: &str, status: &str, asked: &[&str]| {
        rt.update(|s, tx| {
            s.ready = true;
            s.backend_session = Some(7);
            s.select_bot(bot.into());
            s.actions.clear();
            let body = json!({
                "bot": {"id": bot},
                "entries": [
                    {"id": 10, "kind": "user_message", "task_id": "t1", "payload": {"content": "Q"}}
                ],
                "tasks": [{"id": "t1", "status": status}],
            });
            apply_fixture_chat(s, s.chat_view, bot.into(), None, body, tx);
        });
        for _ in 0..3 {
            rt.settle_all();
            rt.frame(0.0);
        }
        assert_eq!(asked_beside_the_chat(&rt.state), asked, "{bot} {status}");
    };
    let alpha = ["alpha/bookmarks", "alpha/dev-context", "alpha/recent-cards"];
    step("alpha", "completed", &alpha);
    step(
        "beta",
        "running",
        &["beta/bookmarks", "beta/dev-context", "beta/recent-cards"],
    );
    step(
        "beta",
        "completed",
        &["beta/dev-context", "beta/recent-cards"],
    );
    step("beta", "completed", &[]);
    step("alpha", "completed", &alpha[1..]);

    // A window closed to the Dock or tray keeps none of it.
    crate::view::connector_widget::trim_for_background(&mut rt.state);
    rt.state.actions.clear();
    let mut rt = rune::Runtime::new(
        rt.state,
        crate::view::view,
        (1280., 860.),
        rune::Env::new(false, 1.),
    );
    for _ in 0..3 {
        rt.settle_all();
        rt.frame(0.0);
    }
    assert_eq!(asked_beside_the_chat(&rt.state), alpha, "reopened");
}

/// A connection answers with the chat's page and the Bot list in either order. Only both say what
/// may be asked for, and it is asked for once.
#[test]
fn a_connection_asks_once_for_what_stands_beside_the_chat() {
    use genmubot_client_core::Preferences;

    let home = tempfile::tempdir().unwrap();
    let scope = pref_scope("account-a", "primary-a");
    let mut value = Preferences::load(Some(home.path()))
        .unwrap()
        .navigation(&scope);
    value["selected"] = json!("alpha");
    value["chatSide"] = json!({"open": true, "tab": "Overview", "size": [0.0, 0.0, 0.0]});
    let bots = || vec![json!({"id": "alpha", "name": "Alpha"})];
    for (restored, page_first) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut state, receive, events) = connected();
        if restored {
            state.bots = bots();
            state.replace_messages(vec![json!({"id": "10", "role": "user", "text": "Q"})]);
            state.snapshot_preview = true;
            state.snapshot_scope = Some(scope.clone());
        }
        let mut rt = runtime(state, (1280.0, 860.0));
        for session in [1, 2] {
            send_reconnect(&events, session, "account-a", "primary-a", value.clone());
            rt_poll(&mut rt);
            let view = rt.state.chat_view;
            let steps: [&dyn Fn(); 2] = [
                &|| {
                    send_ready(&events, "connected");
                    events.send(snap_ev(json!({}), bots(), vec![])).unwrap();
                },
                &|| {
                    let page = json!({
                        "bot": {"id": "alpha"},
                        "entries": [
                            {"id": 10, "kind": "user_message", "task_id": "t1", "payload": {"content": "Q"}}
                        ],
                        "tasks": [{"id": "t1", "status": "completed"}],
                    });
                    events
                        .send(Event::ChatPrepared {
                            view,
                            bot: "alpha".into(),
                            thread: None,
                            prepared: prepared_fixture(page),
                        })
                        .unwrap();
                },
            ];
            let mut asked = Vec::new();
            for answer in if page_first { [1, 0] } else { [0, 1] } {
                steps[answer]();
                // The last one is for a sidebar that comes back once the widgets are known.
                for _ in 0..4 {
                    rt_poll(&mut rt);
                    settle(&mut rt);
                }
                asked.extend(receive.try_iter().filter_map(|command| match command {
                    Command::Action(Action::Scoped { action, .. }) => match *action {
                        Action::ReadPanel(path) => path.strip_prefix("/bots/").map(str::to_owned),
                        _ => None,
                    },
                    _ => None,
                }));
            }
            asked.sort_unstable();
            let once = ["alpha/bookmarks", "alpha/dev-context", "alpha/recent-cards"];
            assert_eq!(asked, once, "{restored} {page_first} {session}");
        }
    }
}

#[test]
fn chat_virtual_browser_populates_state_and_clears_on_bot_switch() {
    let (mut state, _commands, _events) = connected();
    state.selected = Some("b1".into());
    state.bots = vec![json!({"id": "b1"}), json!({"id": "b2"})];
    let mut tx = Tx::default();
    let view = state.chat_view;

    let applied = apply_fixture_chat(
        &mut state,
        view,
        "b1".into(),
        None,
        json!({
            "bot": {"id": "b1"},
            "entries": [],
            "actions": [],
            "virtual_browser": {
                "active": true,
                "surface_id": "virtual:b1",
                "url": "https://example.com",
                "title": "Example",
                "held": false,
                "can_go_back": false,
                "can_go_forward": false,
            }
        }),
        &mut tx,
    );
    assert!(applied);
    assert!(state.virtual_browser_active());
    assert_eq!(
        state.virtual_browser.as_ref().unwrap()["surface_id"],
        "virtual:b1"
    );

    // Switching bots clears virtual_browser via reset_active_chat().
    state.select_bot("b2".into());
    assert!(!state.virtual_browser_active());
    assert!(state.virtual_browser.is_none());
}

#[test]
fn reset_business_state_and_sign_out_wipe_virtual_browser_state() {
    let mut state = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("b1".into()),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:b1",
            "url": "https://secret.account-a.example",
            "title": "Secret",
            "held": true,
        })),
        ..State::default()
    };
    crate::view::panels::screen::open_virtual_browser_page(&mut state, "b1");
    assert!(crate::view::panels::screen::browser_active(&state));
    assert!(crate::view::panels::screen::for_virtual(&state));

    reset_business_state(&mut state);
    assert!(state.virtual_browser.is_none());
    assert_eq!(state.chat_side_tab, crate::model::ChatSideTab::Overview);
    assert!(state.panel.is_none());
    assert!(!crate::view::panels::screen::browser_active(&state));
    assert!(!crate::view::panels::screen::for_virtual(&state));
    assert!(state.artwork.borrow().is_empty());

    // Sign-out also wipes virtual browser state immediately.
    state.ready = true;
    state.backend_session = Some(2);
    state.chat_side = true;
    state.chat_side_tab = crate::model::ChatSideTab::Browser;
    state.virtual_browser = Some(json!({
        "active": true,
        "surface_id": "virtual:b1",
        "url": "https://secret.account-a.example",
        "held": true,
    }));
    crate::view::panels::screen::open_virtual_browser_page(&mut state, "b1");
    apply_ev(&mut state, Event::SignOutFinished(true));
    assert!(state.virtual_browser.is_none());
    assert_eq!(state.chat_side_tab, crate::model::ChatSideTab::Overview);
    assert!(state.panel.is_none());
    assert!(!crate::view::panels::screen::browser_active(&state));
    assert!(!crate::view::panels::screen::for_virtual(&state));
}

#[test]
fn transient_session_reset_preserves_browser_tab_and_reconnects_docked_virtual_browser() {
    let mut state = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("b1".into()),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:b1",
            "url": "https://example.com",
            "title": "Example",
            "held": true,
        })),
        ..State::default()
    };
    crate::view::panels::screen::show_virtual_browser_docked(&mut state, "b1");
    state.actions.clear();

    apply_ev(&mut state, Event::SessionReset);
    assert!(!state.ready);
    assert_eq!(state.chat_side_tab, crate::model::ChatSideTab::Browser);
    assert_eq!(
        state.virtual_browser.as_ref().unwrap()["held"],
        json!(false)
    );
    assert!(crate::view::panels::screen::browser_active(&state));

    // Polling while disconnected must not kick the user back to Overview.
    crate::view::panels::screen::sync_virtual_browser_docked(&mut state);
    assert_eq!(state.chat_side_tab, crate::model::ChatSideTab::Browser);
    assert!(crate::view::panels::screen::browser_active(&state));

    // Reconnecting re-attaches the docked virtual browser on the new session without revoking takeover.
    state.actions.clear();
    apply_ev(&mut state, Event::Connected(8));
    assert!(matches!(
        state.actions.as_slice(),
        [Action::Scoped { session: 8, action }] if matches!(**action, Action::Screen(_))
    ));
}

#[test]
fn reset_business_state_clears_artwork_and_bot_intro_caches() {
    let mut state = State::default();
    let images = rune::ImageCache::new(Arc::new(|| {}));
    let pixel = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==",
    )
    .unwrap();
    state
        .artwork
        .borrow_mut()
        .insert("avatar-key".into(), images.load(pixel));
    crate::view::bot_intro::preload(&mut state, "b1", "Checks releases.");
    assert!(!state.artwork.borrow().is_empty());
    assert_eq!(crate::view::bot_intro::cached_count(&state), 1);

    reset_business_state(&mut state);
    assert!(state.artwork.borrow().is_empty());
    assert_eq!(crate::view::bot_intro::cached_count(&state), 0);
}

use genmubot_client_core::transport::{Failure, Raw, RawStream};

/// A backend that is ready and answers nothing.
pub(crate) struct StubTransport;
impl genmubot_client_core::transport::TransportBackend for StubTransport {
    fn exchange(
        &self,
        _: &str,
        _: &str,
        _: &[(&str, &str)],
        _: Option<(&str, Vec<u8>)>,
        _: Duration,
        _: Option<usize>,
        _: bool,
    ) -> Result<Raw, Failure> {
        Err(Failure::Connect)
    }
    fn stream_exchange(
        &self,
        _: &str,
        _: &[(&str, &str)],
        _: (&str, Vec<u8>),
        _: Duration,
    ) -> Result<RawStream, Failure> {
        Err(Failure::Connect)
    }
}

#[test]
fn preferences_business_reset_preserves_downloads_api_from_content_session() {
    let (mut state, _commands, events) = connected();
    let api = test_support::api_saying(404, Value::Null);
    let session = api.session().unwrap();

    // Seed a stale cached thumbnail from an earlier workbench to confirm caches are still cleared.
    crate::desktop::downloads::seed_picture("old-bot/att-1");
    assert!(crate::desktop::downloads::picture("old-bot/att-1").is_some());

    // Mirror the exact worker event order on fresh launch / workbench open.
    events.send(Event::SessionReset).unwrap();
    events
        .send(Event::ContentSession(CapturedApi(api.clone())))
        .unwrap();
    events.send(Event::Connected(session)).unwrap();
    events
        .send(prefs_ev(session, "owner-a", "primary-a", json!({})))
        .unwrap();

    poll_once(&mut state);

    assert!(
        crate::desktop::downloads::current_api().is_some(),
        "downloads Api handle must survive Event::Preferences -> reset_business_state"
    );
    assert!(
        crate::desktop::downloads::picture("old-bot/att-1").is_none(),
        "stale thumbnails from previous workbench must still be cleared"
    );

    // Workbench switch must still invalidate the old downloads Api handle before the next session opens.
    events.send(Event::WorkbenchLeft).unwrap();
    poll_once(&mut state);
    assert!(
        crate::desktop::downloads::current_api().is_none(),
        "workbench switch must still invalidate the previous workbench's downloads Api handle"
    );
}

#[test]
fn document_opened_ignores_stale_session() {
    use base64::Engine;
    use genmubot_client_core::collab::{self, Kind, live::Replica};

    let doc = collab::load(Kind::Page, "hi\n").unwrap();
    let reply = json!({
        "generation": "g",
        "kind": "page",
        "writable": true,
        "peers": [],
        "state": base64::engine::general_purpose::STANDARD.encode(collab::state(&doc)),
        "seq": 0,
    });
    let link = Arc::new(crate::view::space::Link::detached(
        "mine/plan.md",
        Replica::join(&reply).unwrap(),
    ));
    let mut state = State {
        backend_session: Some(2),
        ..State::default()
    };
    state.opening.insert("mine/plan.md".into());

    assert!(!apply_ev(
        &mut state,
        Event::DocumentOpened {
            session: 1,
            path: "mine/plan.md".into(),
            link: Arc::clone(&link),
        },
    ));
    assert!(state.opening.contains("mine/plan.md"));
    assert!(!state.documents.contains_key("mine/plan.md"));

    assert!(apply_ev(
        &mut state,
        Event::DocumentOpened {
            session: 2,
            path: "mine/plan.md".into(),
            link,
        },
    ));
    assert!(!state.opening.contains("mine/plan.md"));
    assert!(state.documents.contains_key("mine/plan.md"));
}

#[test]
fn room_mode_saved_and_partial_room_saved_preserve_existing_fields() {
    let (mut state, _commands, _events) = connected();
    let session = state.backend_session.unwrap();
    state.bots = vec![json!({
        "id": "room-1",
        "name": "设计讨论",
        "members": ["alpha", "beta"],
        "room_mode": "auto"
    })];
    state.panel = Some("room".into());

    // Stale-session RoomSaved is ignored and does not touch bots or panel.
    assert!(!apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_room_saved(
                s,
                session + 1,
                json!({"id": "room-1", "room_mode": "commander"}),
            )
        }))
    ));
    assert_eq!(state.panel.as_deref(), Some("room"));
    assert_eq!(state.bots[0]["room_mode"], "auto");

    // Partial RoomSaved for an absent room must not insert a ghost bot or select it.
    assert!(apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_room_saved(
                s,
                session,
                json!({"id": "ghost-room", "room_mode": "commander"}),
            )
        }))
    ));
    assert_eq!(state.panel, None);
    assert!(state.bots.iter().all(|b| b["id"] != "ghost-room"));
    assert_ne!(state.selected.as_deref(), Some("ghost-room"));

    // Mode-only SaveRoom reply merges room_mode without erasing name or members.
    state.panel = Some("room".into());
    assert!(apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_room_saved(
                s,
                session,
                json!({"id": "room-1", "room_mode": "commander"}),
            )
        }))
    ));
    assert_eq!(state.panel, None);
    assert_eq!(state.bots[0]["name"], "设计讨论");
    assert_eq!(state.bots[0]["members"], json!(["alpha", "beta"]));
    assert_eq!(state.bots[0]["room_mode"], "commander");
    assert_eq!(state.selected.as_deref(), Some("room-1"));

    // Newly created rooms must also be visible on return to the list.
    state.collaboration_filter = Some(rune::TextEdit::new("unrelated"));
    state.folded_groups.insert("room-recent".into());
    state.panel = Some("room".into());
    assert!(apply_ev(
        &mut state,
        Event::Ui(UiApply::state(move |s| {
            apply_room_saved(
                s,
                session,
                json!({
                    "id": "room-2",
                    "name": "新群",
                    "members": ["alpha", "beta"],
                    "room_mode": "auto"
                }),
            )
        }))
    ));
    assert_eq!(state.panel, None);
    assert!(state.bots.iter().any(|b| b["id"] == "room-2"));
    assert_eq!(state.selected.as_deref(), Some("room-2"));
    assert!(state.collaboration_filter.is_none());
    assert!(!state.folded_groups.contains("room-recent"));
}

#[test]
fn switching_workbenches_clears_the_commander_room_filter() {
    let mut state = State {
        collaboration_filter: Some(rune::TextEdit::new("private project")),
        ..Default::default()
    };
    reset_business_state(&mut state);
    assert!(!state.collaborating());
    assert!(state.collaboration_filter.is_none());
}

#[test]
fn session_reset_clears_room_editor_and_busy_rejects_room_actions_with_error() {
    let (mut state, _commands, _events) = connected();
    state.panel = Some("room".into());
    assert!(apply_ev(&mut state, Event::SessionReset));
    assert_eq!(state.panel, None);
    // Verify busy rejection on a connected session surfaces state.error instead of dropping silently.
    let (mut state, commands, _events) = connected();
    state.ready = true;
    state
        .bridge
        .as_mut()
        .unwrap()
        .pending_operations
        .insert(99, PendingOperation::Blocking);
    state.error = None;
    state.dispatch(Action::SaveRoom {
        id: Some("room-1".into()),
        name: "Project".into(),
        members: vec!["a".into(), "b".into()],
        rename: false,
        reseat: true,
        upgrade: true,
    });
    poll_once(&mut state);
    assert_eq!(
        state.error.as_deref(),
        Some("有其他操作正在进行，请稍后重试。")
    );
    assert!(commands.try_recv().is_err());

    state.error = None;
    state.dispatch(Action::Coordinate {
        room: "room-1".into(),
        plan_id: "p1".into(),
        action: "start".into(),
        index: None,
    });
    poll_once(&mut state);
    assert_eq!(
        state.error.as_deref(),
        Some("有其他操作正在进行，请稍后重试。")
    );
    assert!(commands.try_recv().is_err());

    state.ready = false;
    state.bridge.as_mut().unwrap().pending_operations.clear();
    state.error = None;
    state.dispatch(Action::Coordinate {
        room: "room-1".into(),
        plan_id: "p1".into(),
        action: "start".into(),
        index: None,
    });
    poll_once(&mut state);
    assert_eq!(
        state.error.as_deref(),
        Some("后台尚未连接，请检查当前状态后再操作。")
    );
    assert!(commands.try_recv().is_err());
}

#[test]
fn a_team_change_refused_for_another_says_so() {
    use crate::model::{TeamChange, TeamReply};
    let (mut state, commands, _events) = connected();
    state
        .bridge
        .as_mut()
        .unwrap()
        .pending_operations
        .insert(99, PendingOperation::Blocking);
    for reply in [
        TeamReply::Page("/team/saved"),
        TeamReply::WithTeamStatus("/team/saved"),
        TeamReply::ReloadOnError("/team/list".into()),
        TeamReply::Inline("shared-saved".into()),
    ] {
        state.error = None;
        state.dispatch(Action::Team {
            path: "/team/list/1".into(),
            change: TeamChange::Delete,
            reply,
        });
        poll_once(&mut state);
        assert_eq!(
            state.error.as_deref(),
            Some("有其他操作正在进行，请稍后重试。")
        );
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn the_first_run_s_language_pick_switches_the_page_before_signing_in() {
    let (mut state, _, _) = connected();
    state.onboarding = crate::onboarding::Onboarding::fixture("team");
    assert!(state.onboarding.active());
    // Picked as zh, which tests read anyway, so the shared dictionary stays as it was.
    state.language = "en".into();
    state.actions.push(Action::SetLanguage("zh".into()));
    poll_once(&mut state);
    assert_eq!(state.language, "zh");
}

#[test]
fn waiting_batch_confirm_clears_on_waiting_change_and_session_reset() {
    let (mut state, _commands, _events) = connected();
    let card_a = json!({"actions":[{"id":"a1","payload_hash":"h1","status":"pending","home":"alpha","request":{"method":"POST","path":"/x"}}]});
    let card_ab = json!({"actions":[
        {"id":"a1","payload_hash":"h1","status":"pending","home":"alpha","request":{"method":"POST","path":"/x"}},
        {"id":"a2","payload_hash":"h2","status":"pending","home":"alpha","request":{"method":"POST","path":"/y"}}
    ]});
    assert!(apply_ev(&mut state, panel_ev(WAITING, Ok(card_a.clone()))));
    let armed = Some((
        "approve".to_owned(),
        vec![crate::model::BatchActionItem {
            id: "a1".into(),
            payload_hash: "h1".into(),
            bot: None,
        }],
    ));
    state.waiting_batch_confirm = armed.clone();

    // Unchanged waiting payload keeps confirmation armed.
    assert!(apply_ev(&mut state, panel_ev(WAITING, Ok(card_a))));
    assert_eq!(state.waiting_batch_confirm, armed);

    // Newly arrived card invalidates confirmation immediately.
    assert!(apply_ev(&mut state, panel_ev(WAITING, Ok(card_ab))));
    assert!(state.waiting_batch_confirm.is_none());

    // Session reset also clears armed confirmation.
    state.waiting_batch_confirm = armed;
    assert!(apply_ev(&mut state, Event::SessionReset));
    assert!(state.waiting_batch_confirm.is_none());
}

#[test]
fn bookmarks_cache_recovers_from_error_invalidates_on_delete_and_unpin_resorts_by_created_at() {
    let mut state = State {
        ready: true,
        backend_session: Some(7),
        bots: vec![json!({
            "id": "b1",
            "name": "助手",
            "threads": [
                {"id": "t2", "title": "中", "pinned": true, "created_at": "2026-01-02T00:00:00Z"},
                {"id": "t1", "title": "早", "pinned": false, "created_at": "2026-01-01T00:00:00Z"},
                {"id": "t3", "title": "晚", "pinned": false, "created_at": "2026-01-03T00:00:00Z"},
            ]
        })],
        selected: Some("b1".into()),
        threads: vec![
            json!({"id": "t2", "title": "中", "pinned": true, "created_at": "2026-01-02T00:00:00Z"}),
            json!({"id": "t1", "title": "早", "pinned": false, "created_at": "2026-01-01T00:00:00Z"}),
            json!({"id": "t3", "title": "晚", "pinned": false, "created_at": "2026-01-03T00:00:00Z"}),
        ],
        ..State::default()
    };

    // Transient bookmarks error removes Value::Null sentinel without wedging or surfacing global error.
    let path = crate::model::bookmarks_path("b1");
    state.panel_cache.insert(path.clone(), Value::Null);
    assert!(!apply_ev(
        &mut state,
        panel_for(7, &path, Err("network timeout"))
    ));
    assert!(!state.panel_cache.contains_key(&path));
    assert_eq!(state.error, None);

    // Forgetting a turn invalidates cached bookmarks for that bot.
    state
        .panel_cache
        .insert(path.clone(), json!({"bookmarks": [{"entry_id": 10}]}));
    let scope = crate::composition::Scope::new(7, "b1", None);
    assert!(apply_ev(
        &mut state,
        Event::TurnForgot {
            scope,
            task: "task-1".into(),
        },
    ));
    assert!(!state.panel_cache.contains_key(&path));

    // Unpinning t2 re-sorts unpinned threads by created_at (t1, t2, t3) instead of leaving t2 first.
    assert!(apply_ev(
        &mut state,
        Event::Ui(UiApply::state(|s| {
            apply_thread_meta_saved(
                s,
                7,
                "b1".into(),
                "t2".into(),
                json!({"id": "t2", "title": "中", "custom_title": false, "pinned": false}),
            )
        })),
    ));
    let ids: Vec<&str> = state
        .threads
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["t1", "t2", "t3"]);
    let bot_ids: Vec<&str> = state.bots[0]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert_eq!(bot_ids, vec!["t1", "t2", "t3"]);

    // Closing a background thread invalidates cached bookmarks and prunes it immediately.
    state
        .panel_cache
        .insert(path.clone(), json!({"bookmarks": [{"entry_id": 11}]}));
    state.thread = Some("t2".into());
    state.composer = TextEdit::new("保留草稿");
    state.thread_tools = Some(crate::model::ThreadTools {
        id: "t1".into(),
        rename: Some(TextEdit::new("重命名")),
    });
    assert!(apply_ev(
        &mut state,
        Event::Ui(UiApply::state(|s| {
            apply_thread_closed(
                s,
                7,
                crate::composition::Conversation::new("b1", Some("t1")),
            )
        })),
    ));
    assert!(!state.panel_cache.contains_key(&path));
    assert_eq!(state.thread.as_deref(), Some("t2"));
    assert_eq!(state.composer.text, "保留草稿");
    assert!(state.thread_tools.is_none());
    let remaining_ids: Vec<&str> = state
        .threads
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert_eq!(remaining_ids, vec!["t2", "t3"]);
    let remaining_bot_ids: Vec<&str> = state.bots[0]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert_eq!(remaining_bot_ids, vec!["t2", "t3"]);
}

#[test]
fn usage_budget_export_and_backup_flags_unwedge_on_drop_and_reset() {
    // 1. Session reset clears budget_editing alongside busy flags.
    let (mut state, _commands, _events) = connected();
    state.usage.budget_editing = true;
    state.usage.budget_busy = true;
    state.usage.export_busy = true;
    state.backup_busy = true;
    assert!(apply_ev(&mut state, Event::SessionReset));
    assert!(!state.usage.budget_editing);
    assert!(!state.usage.budget_busy);
    assert!(!state.usage.export_busy);
    assert!(!state.backup_busy);

    // 2. bridge.session == None unwedges mutations and ExportUsageCsv.
    let (mut state, _commands, _events) = connected();
    state.backend_session = None;
    state.bridge.as_mut().unwrap().session = None;
    state.usage.budget_busy = true;
    state.usage.export_busy = true;
    state.backup_busy = true;
    state.actions.push(Action::SaveUsageBudget {
        daily_usd: Some(10.0),
        monthly_usd: None,
        warn_percent: 80,
    });
    state.actions.push(Action::ExportUsageCsv { days: 30 });
    state.actions.push(Action::CreateBackup {
        include_space: false,
    });
    poll_once(&mut state);
    assert!(!state.usage.budget_busy);
    assert!(state.usage.budget_error.is_some());
    assert!(!state.usage.export_busy);
    assert!(!state.backup_busy);
    assert!(state.backup_error.is_some());

    // 3. SendError (dropped worker channel) unwedges direct Action::Scoped and in-flight flags.
    let (mut state, commands, _events) = connected();
    drop(commands);
    state.usage.export_busy = true;
    state.dispatch(Action::ExportUsageCsv { days: 7 });
    poll_once(&mut state);
    assert!(!state.usage.export_busy);

    let (mut state, commands, _events) = connected();
    drop(commands);
    state.usage.budget_busy = true;
    state.usage.export_busy = true;
    state.backup_busy = true;
    state.dispatch(Action::Refresh);
    poll_once(&mut state);
    assert!(!state.usage.budget_busy);
    assert!(state.usage.budget_error.is_some());
    assert!(!state.usage.export_busy);
    assert!(!state.backup_busy);
    assert!(state.backup_error.is_some());

    // 4. Fixture mode drains actions without leaving busy flags wedged.
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.usage.budget_busy = true;
    state.usage.export_busy = true;
    state.backup_busy = true;
    state.dispatch(Action::SaveUsageBudget {
        daily_usd: Some(5.0),
        monthly_usd: None,
        warn_percent: 80,
    });
    state.dispatch(Action::ExportUsageCsv { days: 30 });
    state.dispatch(Action::DeleteBackup { id: "b-1".into() });
    poll_once(&mut state);
    assert!(!state.usage.budget_busy);
    assert!(!state.usage.export_busy);
    assert!(!state.backup_busy);

    // 5. Onboarding active drains actions without leaving busy flags wedged.
    let (mut state, _commands, _events) = connected();
    state.onboarding = crate::onboarding::Onboarding::fixture("team");
    state.usage.budget_busy = true;
    state.usage.export_busy = true;
    state.backup_busy = true;
    state.dispatch(Action::SaveUsageBudget {
        daily_usd: Some(5.0),
        monthly_usd: None,
        warn_percent: 80,
    });
    state.dispatch(Action::ExportUsageCsv { days: 30 });
    state.dispatch(Action::CreateBackup {
        include_space: true,
    });
    poll_once(&mut state);
    assert!(!state.usage.budget_busy);
    assert!(!state.usage.export_busy);
    assert!(!state.backup_busy);
}

#[test]
fn prepared_chat_preserves_retry_sources_and_entry_id_pruning_without_raw_entries() {
    let (mut state, _commands, _events) = connected();
    state.backend_session = Some(7);
    state.selected = Some("b1".into());
    state.chat_view = 1;
    state.bots = vec![json!({"id": "b1", "name": "Alpha"})];

    // Seed an existing stale retry_source whose entry_id will be absent in the prepared chat.
    let scope = crate::composition::Scope::new(7, "b1", None);
    let stale_entry = json!({
        "id": 999,
        "kind": "user_message",
        "content": "old message",
        "task_id": "task-stale"
    });
    let stale_snapshot =
        crate::composition::SendSnapshot::retry(scope.clone(), &stale_entry).unwrap();
    state
        .retry_sources
        .insert("999".into(), stale_snapshot.clone());
    state
        .retry_sources
        .insert("task-stale".into(), stale_snapshot);

    // Prepare a chat with two user entries (one normal, one sensitive/excluded) and clear raw entries
    // to verify apply_prepared_chat relies solely on compact entry_ids / entry_tasks / user_retries.
    let body = json!({
        "bot": {"id": "b1"},
        "entries": [
            {
                "id": 10,
                "task_id": "task-10",
                "kind": "user_message",
                "origin": "user",
                "content": "hello retryable"
            },
            {
                "id": 11,
                "task_id": "task-11",
                "kind": "user_message",
                "origin": "user",
                "sensitive": true,
                "content": "secret text"
            },
            {
                "id": 12,
                "task_id": "task-10",
                "kind": "assistant_message",
                "content": "answer"
            }
        ],
        "actions": [],
        "threads": [],
        "reactions": [],
        "next_cursor": 12
    });
    let mut prepared = super::prepared_fixture(body);
    assert!(prepared.entry_ids.contains(&10));
    assert!(prepared.entry_ids.contains(&11));
    assert!(prepared.entry_ids.contains(&12));
    assert!(!prepared.entry_ids.contains(&999));
    assert_eq!(
        prepared.entry_tasks.get(&10).map(String::as_str),
        Some("task-10")
    );
    assert_eq!(prepared.user_retries.len(), 1);
    assert_eq!(prepared.user_retries[0].id, 10);
    // Clear test-only raw entries to prove apply_prepared_chat does not depend on them.
    prepared.entries.clear();

    assert!(apply_ev(
        &mut state,
        Event::ChatPrepared {
            view: 1,
            bot: "b1".into(),
            thread: None,
            prepared,
        },
    ));

    // Stale entry 999 was pruned, while entry 10 / task-10 were populated with the live scope.
    assert!(!state.retry_sources.contains_key("999"));
    assert!(!state.retry_sources.contains_key("task-stale"));
    assert!(!state.retry_sources.contains_key("11"));
    let by_id = state.retry_sources.get("10").expect("retry source by id");
    let by_task = state
        .retry_sources
        .get("task-10")
        .expect("retry source by task");
    assert_eq!(by_id.original_text, "hello retryable");
    assert_eq!(by_id.scope, scope);
    assert_eq!(by_task.scope, scope);
    assert_eq!(by_task.source_entry, Some(10));

    // A follow-up prepared chat with widgets_removed=true refreshes the existing retry snapshot.
    let updated_body = json!({
        "bot": {"id": "b1"},
        "entries": [
            {
                "id": 10,
                "task_id": "task-10",
                "kind": "user_message",
                "origin": "user",
                "widgets_removed": true,
                "content": "hello updated"
            }
        ],
        "actions": [],
        "threads": [],
        "reactions": [],
        "next_cursor": 10
    });
    let mut updated_prepared = super::prepared_fixture(updated_body);
    updated_prepared.entries.clear();
    apply_ev(
        &mut state,
        Event::ChatPrepared {
            view: 1,
            bot: "b1".into(),
            thread: None,
            prepared: updated_prepared,
        },
    );
    assert_eq!(
        state.retry_sources.get("10").unwrap().original_text,
        "hello updated"
    );
}

#[test]
fn apply_turn_forgot_keeps_message_keys_in_sync() {
    let (mut state, _commands, _events) = connected();
    state.backend_session = Some(7);
    state.selected = Some("b1".into());
    state.chat_view = 1;
    state.bots = vec![json!({"id": "b1", "name": "Alpha"})];

    state.replace_messages(vec![
        json!({"id": 1, "role": "user", "task_id": "t1", "content": "first"}),
        json!({"id": 2, "role": "assistant", "task_id": "t1", "content": "reply 1"}),
        json!({"id": 3, "role": "user", "task_id": "t2", "content": "second"}),
        json!({"id": 4, "role": "assistant", "task_id": "t2", "content": "reply 2"}),
    ]);
    assert_eq!(state.message_keys.len(), 4);
    let rev_before = state.message_keys_revision;

    let scope = crate::composition::Scope::new(7, "b1", None);
    assert!(apply_ev(
        &mut state,
        Event::TurnForgot {
            scope,
            task: "t1".into(),
        },
    ));

    assert_eq!(state.messages.len(), 2);
    assert_eq!(state.message_keys.len(), state.messages.len());
    assert_ne!(state.message_keys_revision, rev_before);
    for i in 0..state.messages.len() {
        let key = state.message_key_at(i);
        assert!(
            matches!(key, std::borrow::Cow::Borrowed(_)),
            "expected borrowed cached key at index {i}, got owned {key:?}"
        );
        assert_eq!(
            key.as_ref(),
            crate::presentation::message_key(&state.messages[i], i)
        );
    }
}

/// Other tests switch the process-wide language while these run, and a snapshot saved in one
/// language is refused in another. These tests are not about language, so the saved one goes.
fn forget_snapshot_language(dir: &std::path::Path) {
    let path = dir.join(".genmubot/app/snapshot.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["language"] = json!("");
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
}

fn prepare_snapshot_profile(dir: &std::path::Path, scope: &PreferenceScope) {
    let mut prefs = genmubot_client_core::Preferences::load(Some(dir)).unwrap();
    prefs
        .save_snapshot(scope, &json!({"theme": "dark", "themeMode": "dark"}))
        .unwrap();
    let app_dir = dir.join(".genmubot/app");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(app_dir.join("account-name"), "alice@example.test").unwrap();
}

#[test]
fn cold_start_snapshot_hands_over_seamlessly_without_blank_flash() {
    let dir = tempfile::tempdir().unwrap();
    let scope = pref_scope("owner-a", "primary-a");
    prepare_snapshot_profile(dir.path(), &scope);

    // Seed a saved snapshot on disk from a previously ready session.
    let mut prev = State {
        language: genmubot_client_core::i18n::current().to_owned(),
        boot: json!({"owner": "owner-a", "primary": "primary-a", "csrf_token": "secret"}),
        bots: vec![json!({"id": "alpha", "name": "Alpha", "working": true})],
        groups: vec![json!({"id": "g1", "name": "General"})],
        islands: vec![json!({"id": "i1", "name": "Mail", "kind": "mail", "secrets": {"k": "v"}})],
        selected: Some("alpha".into()),
        thread: None,
        threads: vec![json!({"id": "t1", "title": "Thread 1"})],
        ..State::default()
    };
    prev.replace_messages(vec![
        json!({"id": 1, "role": "user", "text": "Hello"}),
        json!({"id": 2, "role": "assistant", "text": "Preview reply"}),
    ]);
    assert!(crate::snapshot::save(dir.path(), &prev, &scope));
    forget_snapshot_language(dir.path());

    // Simulate cold start: Onboarding::desktop() + restore_snapshot.
    let (mut state, _commands, events) = connected();
    state.onboarding = crate::onboarding::Onboarding::desktop();
    state.bridge.as_mut().unwrap().profile = Some(dir.path().to_path_buf());
    state.bridge.as_mut().unwrap().session = None;
    state.bridge.as_mut().unwrap().workbench = None;
    state.bridge.as_mut().unwrap().preferences_loaded = false;
    state.ready = false;
    state.bots_loaded = false;
    state.settled = false;
    state.selected = None;

    restore_snapshot(&mut state, dir.path());
    assert!(state.snapshot_preview);
    assert_eq!(state.snapshot_scope.as_ref(), Some(&scope));
    assert!(!state.ready);
    assert!(!state.bots_loaded);
    assert!(!state.settled);
    assert_eq!(state.bots.len(), 1);
    assert_eq!(state.bots[0]["working"], false);
    assert_eq!(state.messages.len(), 2);

    // Cached content is ready in memory, but not yet confirmed by the live session.
    let kit = crate::theme::kit(false);
    let starting = |s: &State| crate::onboarding::view(s, &kit, true, (1280.0, 860.0)).is_some();
    assert!(
        starting(&state),
        "the first frame must keep the startup Bots"
    );

    // SessionReset during startup must preserve preview data.
    events.send(Event::SessionReset).unwrap();
    poll_once(&mut state);
    assert!(state.snapshot_preview);
    assert_eq!(state.bots.len(), 1);
    assert_eq!(state.messages.len(), 2);
    assert_eq!(state.threads.len(), 1);
    assert!(starting(&state));

    // Connected + matching-scope Preferences adopt workbench without wiping preview.
    events.send(Event::Connected(5)).unwrap();
    send_ready(&events, "ready");
    events
        .send(prefs_ev(
            5,
            "owner-a",
            "primary-a",
            json!({"selected": "alpha"}),
        ))
        .unwrap();
    events
        .send(Event::Onboarding(crate::onboarding::Response::Finished(
            Ok(()),
        )))
        .unwrap();
    poll_once(&mut state);
    assert!(state.snapshot_preview);
    assert!(!state.onboarding.active());
    assert_eq!(state.bots.len(), 1);
    assert_eq!(state.messages.len(), 2);
    assert!(
        starting(&state),
        "preferences alone cannot open the workspace"
    );

    // Live Snapshot arrives: preview ends seamlessly, live bots take over, preview messages
    // remain until ChatPrepared arrives to prevent a single-frame empty chat flash.
    events
        .send(snap_ev(
            json!({"owner": "owner-a", "primary": "primary-a"}),
            vec![json!({"id": "alpha", "name": "Alpha Live"})],
            vec![],
        ))
        .unwrap();
    poll_once(&mut state);
    assert!(!state.snapshot_preview);
    assert!(state.snapshot_scope.is_none());
    assert!(state.bots_loaded);
    assert!(state.settled);
    assert_eq!(state.bots[0]["name"], "Alpha Live");
    assert_eq!(state.messages.len(), 2);
    assert!(!starting(&state));
}

#[test]
fn connecting_keeps_the_layout_loaded_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let scope = pref_scope("owner-a", "primary-a");
    prepare_snapshot_profile(dir.path(), &scope);
    let mut prev = State {
        language: genmubot_client_core::i18n::current().to_owned(),
        boot: json!({"owner": "owner-a", "primary": "primary-a"}),
        bots: vec![json!({"id": "alpha", "name": "Alpha"})],
        islands: vec![json!({"id": "i1", "name": "Mail", "kind": "mail"})],
        selected: Some("alpha".into()),
        font_size: 17.0,
        composer_height: Some(120.0),
        avatars_bot: false,
        folded_groups: ["g1".to_owned()].into_iter().collect(),
        ..State::default()
    };
    prev.ui_size += crate::model::UI_SIZE_STEP;
    prev.usage.wide = !prev.usage.wide;
    prev.chat_side_saved.open = true;
    prev.chat_side_saved.size[0] = 444.0;
    prev.composer = TextEdit::new("Unsent");
    let settings = saved(&prev);
    genmubot_client_core::Preferences::load(Some(dir.path()))
        .unwrap()
        .save_snapshot(&scope, &settings)
        .unwrap();
    assert!(crate::snapshot::save(dir.path(), &prev, &scope));
    forget_snapshot_language(dir.path());

    let (mut state, _commands, events) = connected();
    state.onboarding = crate::onboarding::Onboarding::desktop();
    let bridge = state.bridge.as_mut().unwrap();
    bridge.profile = Some(dir.path().to_path_buf());
    bridge.session = None;
    bridge.workbench = None;
    bridge.preferences_loaded = false;
    state.language = prev.language.clone();
    restore_snapshot(&mut state, dir.path());
    assert!(state.drafts.is_empty());
    let mut layout = settings.clone();
    layout["drafts"] = json!({});
    assert_eq!(saved(&state), layout);
    // Prepare the sidebar while the startup Bots still cover the window.
    state.popouts.width.set(Some(1600.0));
    crate::view::remember_chat_side(&mut state);
    assert!(state.chat_side);
    assert_eq!(state.chat_side_width, 444.0);

    events.send(Event::Connected(5)).unwrap();
    events
        .send(prefs_ev(5, "owner-a", "primary-a", settings.clone()))
        .unwrap();
    poll_once(&mut state);
    assert!(state.snapshot_preview && state.chat_side);
    assert_eq!(saved(&state)["drafts"]["alpha"], "Unsent");
    let mut after = saved(&state);
    after["drafts"] = json!({});
    layout["chatSide"] = after["chatSide"].clone();
    assert_eq!(after, layout);
}

#[test]
fn cold_start_snapshot_wipes_on_scope_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let scope = pref_scope("owner-a", "primary-a");
    prepare_snapshot_profile(dir.path(), &scope);

    let mut prev = State {
        language: genmubot_client_core::i18n::current().to_owned(),
        boot: json!({"owner": "owner-a", "primary": "primary-a"}),
        bots: vec![json!({"id": "alpha", "name": "Alpha"})],
        selected: Some("alpha".into()),
        threads: vec![json!({"id": "t1", "title": "Thread 1"})],
        ..State::default()
    };
    prev.replace_messages(vec![
        json!({"id": 1, "role": "assistant", "text": "Old scope"}),
    ]);
    assert!(crate::snapshot::save(dir.path(), &prev, &scope));
    forget_snapshot_language(dir.path());

    let (mut state, _commands, events) = connected();
    state.onboarding = crate::onboarding::Onboarding::desktop();
    state.bridge.as_mut().unwrap().profile = Some(dir.path().to_path_buf());
    state.bridge.as_mut().unwrap().session = None;
    state.bridge.as_mut().unwrap().workbench = None;
    state.bridge.as_mut().unwrap().preferences_loaded = false;
    restore_snapshot(&mut state, dir.path());
    assert!(state.snapshot_preview);

    // Different scope arrives: preview must be completely wiped.
    assert!(!workbench_visible(&state));
    events.send(Event::Connected(9)).unwrap();
    events
        .send(prefs_ev(9, "owner-b", "primary-b", json!({})))
        .unwrap();
    poll_once(&mut state);
    assert!(!state.snapshot_preview);
    assert!(state.snapshot_scope.is_none());
    assert!(!workbench_visible(&state));
    assert!(state.bots.is_empty());
    assert!(state.messages.is_empty());
    assert!(state.threads.is_empty());
    assert!(state.boot.is_null());
}

#[test]
fn cold_start_snapshot_dismisses_and_clears_disk_on_interactive_login_or_sign_out() {
    let dir = tempfile::tempdir().unwrap();
    let scope = pref_scope("owner-a", "primary-a");
    prepare_snapshot_profile(dir.path(), &scope);

    let mut prev = State {
        language: genmubot_client_core::i18n::current().to_owned(),
        boot: json!({"owner": "owner-a", "primary": "primary-a"}),
        bots: vec![json!({"id": "alpha", "name": "Alpha"})],
        selected: Some("alpha".into()),
        ..State::default()
    };
    prev.replace_messages(vec![
        json!({"id": 1, "role": "assistant", "text": "Cached"}),
    ]);
    assert!(crate::snapshot::save(dir.path(), &prev, &scope));
    forget_snapshot_language(dir.path());
    assert!(crate::snapshot::snapshot_path(dir.path()).exists());

    let (mut state, _commands, events) = connected();
    state.onboarding = crate::onboarding::Onboarding::desktop();
    state.bridge.as_mut().unwrap().profile = Some(dir.path().to_path_buf());
    restore_snapshot(&mut state, dir.path());
    assert!(state.snapshot_preview);

    // Backend reports signed-out session -> transitions onboarding to interactive Login.
    events
        .send(Event::Onboarding(crate::onboarding::Response::Session(
            Some(3),
            Ok(json!({"configured": true, "account": null})),
            true,
        )))
        .unwrap();
    poll_once(&mut state);

    assert!(!state.snapshot_preview);
    assert!(state.bots.is_empty());
    assert!(state.messages.is_empty());
    assert!(state.boot.is_null());
    assert!(
        !crate::snapshot::snapshot_path(dir.path()).exists(),
        "signed-out onboarding session must delete snapshot.json from disk"
    );
    let kit = crate::theme::kit(false);
    assert!(
        crate::onboarding::view(&state, &kit, true, (1280.0, 860.0)).is_some(),
        "interactive login card must be shown once preview is dismissed"
    );

    // Also verify SetLanguage and SignOutFinished(true) clear snapshot.json.
    assert!(crate::snapshot::save(dir.path(), &prev, &scope));
    forget_snapshot_language(dir.path());
    assert!(crate::snapshot::snapshot_path(dir.path()).exists());
    state.onboarding = crate::onboarding::Onboarding::default();
    state.dispatch(Action::SetLanguage("en".into()));
    poll_once(&mut state);
    assert!(!crate::snapshot::snapshot_path(dir.path()).exists());

    assert!(crate::snapshot::save(dir.path(), &prev, &scope));
    forget_snapshot_language(dir.path());
    assert!(crate::snapshot::snapshot_path(dir.path()).exists());
    events.send(Event::SignOutFinished(true)).unwrap();
    poll_once(&mut state);
    assert!(!crate::snapshot::snapshot_path(dir.path()).exists());
}

#[test]
fn setup_only_replaces_the_theme_explicitly_picked_on_this_device() {
    for setup in [true, false] {
        for picked in [false, true] {
            let (mut state, _, events) = connected();
            state.bridge.as_mut().unwrap().carry_setup_preferences = setup;
            state.colour_theme = "ocean".into();
            if picked {
                state.onboarding.look_edits.insert("colourTheme");
            }
            events
                .send(restored_preferences(0, json!({"colourTheme":"olive"})))
                .unwrap();
            poll_once(&mut state);
            assert_eq!(state.colour_theme, if picked { "ocean" } else { "olive" });
            assert!(state.onboarding.look_edits.is_empty());
        }
    }
}

#[test]
fn untouched_setup_rows_keep_the_workbench_appearance() {
    let (mut state, _, events) = connected();
    state.bridge.as_mut().unwrap().carry_setup_preferences = true;
    events
        .send(restored_preferences(
            0,
            json!({
                "glassMode":"clay", "themeMode":"dark", "colourTheme":"pine", "glassTint":85
            }),
        ))
        .unwrap();
    poll_once(&mut state);
    assert_eq!(state.glass_mode, "clay");
    assert_eq!(state.theme_mode, "dark");
    assert_eq!(state.colour_theme, "pine");
    assert_eq!(state.glass_tint, 85.0);
}

#[test]
fn opening_a_workbench_reads_the_selected_chat_even_when_setup_finishes_a_frame_later() {
    for split in [false, true] {
        let (mut state, commands, events) = connected();
        state.onboarding = crate::onboarding::Onboarding::desktop();
        state.selected = None;
        send_reconnect(&events, 0, "owner", "home", json!({"selected":"alpha"}));
        if split {
            poll_once(&mut state);
            assert!(state.onboarding.active());
            assert!(state.chat_loading);
            poll_once(&mut state);
        }
        events
            .send(Event::Onboarding(crate::onboarding::Response::Finished(
                Ok(()),
            )))
            .unwrap();
        poll_once(&mut state);
        assert!(!state.onboarding.active());
        let views: Vec<_> = commands
            .try_iter()
            .filter_map(|cmd| {
                if let Command::Action(Action::Scoped { session: 0, action }) = cmd
                    && let Action::SelectBot(bot, None, view) = *action
                    && bot == "alpha"
                {
                    return Some(view);
                }
                None
            })
            .collect();
        assert_eq!(views, [state.chat_view], "split={split}");
        events
            .send(Event::ChatPrepared {
                view: views[0],
                bot: "alpha".into(),
                thread: None,
                prepared: prepared_fixture(json!({"entries":[]})),
            })
            .unwrap();
        poll_once(&mut state);
        assert!(!state.chat_loading);
    }
}

#[test]
fn switching_sessions_during_setup_never_replays_the_previous_chat() {
    let (mut state, commands, events) = connected();
    state.onboarding = crate::onboarding::Onboarding::desktop();
    send_reconnect(&events, 0, "owner", "home", json!({"selected":"alpha"}));
    poll_once(&mut state);
    send_reconnect(
        &events,
        1,
        "owner",
        "home",
        json!({"selectionCleared": true}),
    );
    events
        .send(Event::Onboarding(crate::onboarding::Response::Finished(
            Ok(()),
        )))
        .unwrap();
    poll_once(&mut state);
    assert!(state.selected.is_none());
    assert!(!commands.try_iter().any(|cmd| matches!(cmd,
        Command::Action(Action::Scoped { action, .. }) if matches!(*action, Action::SelectBot(..))
    )));
}

#[test]
fn onboarding_setup_preferences_survive_initial_empty_preferences_load() {
    let (mut state, commands, events) = connected();
    state.glass_mode = "flow".into();
    state.colour_theme = "mulberry".into();
    state
        .onboarding
        .look_edits
        .extend(["colourTheme", "themeMode", "theme", "glassTint"]);
    state.theme_mode = "dark".into();
    state.dark = true;
    state.glass_tint = 65.0;
    state.developer = true;
    state.bridge.as_mut().unwrap().carry_setup_preferences = true;

    events
        .send(restored_preferences(0, json!({})))
        .expect("queue empty initial preferences");
    poll_once(&mut state);

    assert_eq!(state.glass_mode, "flow");
    assert_eq!(state.colour_theme, "mulberry");
    assert_eq!(state.theme_mode, "dark");
    assert!(state.dark);
    assert_eq!(state.glass_tint, 65.0);
    assert!(state.developer);
    assert!(
        commands.try_iter().any(|cmd| matches!(
            cmd,
            Command::Preferences { value, .. }
                if value["themeMode"] == "dark"
                    && value["colourTheme"] == "mulberry"
                    && value["glassTint"] == 65.0
        )),
        "carried onboarding appearance must be flushed back to backend preferences"
    );
}

#[test]
fn model_history_restores_only_bounded_keys_and_clears_on_session_change() {
    let mut source = State::default();
    crate::fixtures::model_picker(&mut source);
    let snapshot = saved(&source);
    let first = &snapshot["modelHistory"][0];
    assert_eq!(first["model"], "opus");
    assert_eq!(first["effort"], "xhigh");
    assert!(first.get("name").is_none());
    let mut restored = State::default();
    apply_preferences(&mut restored, 0, snapshot.clone());
    assert_eq!(saved(&restored)["modelHistory"], snapshot["modelHistory"]);
    let limit = crate::composition::models::HISTORY_LIMIT;
    apply_preferences(
        &mut restored,
        0,
        json!({"modelHistory":vec![first;limit+100]}),
    );
    assert_eq!(restored.model_history.len(), limit);
    reset_business_state(&mut restored);
    assert!(restored.model_history.is_empty());
}

#[test]
fn import_backup_rolls_back_when_unconnected_and_waits_for_computer_moves() {
    let (mut state, _commands, _events) = connected();
    state.ready = false;
    state.backup_busy = true;
    state.dispatch(Action::ImportBackup {
        path: "/tmp/archive.tar.gz".into(),
        passphrase: None,
    });
    poll_once(&mut state);
    assert!(!state.backup_busy);
    assert!(state.backup_error.is_some());

    // While a Bot computer move is in flight, ImportBackup is rejected cleanly without wedging.
    state.ready = true;
    state.backup_error = None;
    state.pending_computer_moves.insert("b1".into(), 99);
    state.dispatch(Action::ImportBackup {
        path: "/tmp/archive.tar.gz".into(),
        passphrase: None,
    });
    poll_once(&mut state);
    assert!(state.error.is_some());
}

#[test]
fn optimistic_send_clears_composer_immediately_and_restores_all_draft_state_on_failure() {
    use crate::composition::{Mentions, MessageReply, ModelMention, ReplyFrom};

    let (mut state, receive, events) = connected();
    let conversation = state.composition_scope().unwrap().conversation;
    let key = state.draft_key();
    state.draft_attachments.insert(
        key.clone(),
        vec![json!({"id": "att-1", "filename": "spec.pdf"})],
    );
    state
        .draft_repositories
        .insert(key.clone(), vec!["org/demo".into()]);
    let mentions = Mentions {
        model: Some(ModelMention {
            provider: "claude".into(),
            vendor: None,
            model: "claude-sonnet-4-6".into(),
        }),
        plugins: Some(vec!["github".into()]),
        widgets: None,
    };
    let reply_quote = MessageReply::quote(
        42,
        ReplyFrom::Bot,
        "Earlier reply to quote",
        Some("Alpha".into()),
    )
    .unwrap();
    state
        .composition
        .set_mentions(conversation.clone(), Some(mentions.clone()))
        .unwrap();
    state
        .composition
        .set_reply(conversation.clone(), Some(reply_quote.clone()))
        .unwrap();
    state.composer = TextEdit::new("Ship optimistic send");

    // Frame 0: queue_send clears composer, attachments, repos, and references immediately.
    state.queue_send();
    assert_eq!(state.composer.text, "");
    assert!(state.selected_attachments().is_empty());
    assert!(state.selected_repositories().is_empty());
    assert!(
        state
            .composition
            .references(&conversation)
            .mentions
            .is_none()
    );
    assert!(state.composition.references(&conversation).reply.is_none());
    let optimistic = state.optimistic_send_message().expect("optimistic bubble");
    assert_eq!(optimistic["optimistic_sending"], true);
    assert!(
        optimistic["text"]
            .as_str()
            .unwrap_or("")
            .contains("Ship optimistic send")
    );
    assert_eq!(optimistic["attachments"][0]["filename"], "spec.pdf");

    // Dispatch Command::Send, then simulate a failed HTTP response and verify full rollback.
    poll_once(&mut state);
    let sent_op = receive
        .try_iter()
        .find_map(|cmd| match cmd {
            Command::Send { operation, .. } => Some(operation),
            _ => None,
        })
        .expect("dispatched Command::Send");
    assert_eq!(
        state.pending_send.as_ref().and_then(|p| p.operation),
        Some(sent_op)
    );

    events
        .send(Event::Finished {
            operation: sent_op,
            reply: Err("HTTP 502 Bad Gateway".into()),
        })
        .unwrap();
    poll_once(&mut state);

    assert!(state.pending_send.is_none());
    assert_eq!(state.composer.text, "Ship optimistic send");
    assert_eq!(state.selected_attachments().len(), 1);
    assert_eq!(state.selected_attachments()[0]["id"], "att-1");
    assert_eq!(state.selected_repositories(), ["org/demo"]);
    assert_eq!(
        state
            .composition
            .references(&conversation)
            .mentions
            .as_ref(),
        Some(&mentions)
    );
    assert_eq!(
        state.composition.references(&conversation).reply.as_ref(),
        Some(&reply_quote)
    );
    assert_eq!(state.error.as_deref(), Some("HTTP 502 Bad Gateway"));
}

#[test]
fn follow_entry_uses_select_bot_in_and_normalizes_chat_only_private_thread_on_prepare() {
    let (mut state, receive, events) = connected();
    state.ready = true;
    state.bots = vec![
        json!({"id": "alpha", "name": "Alpha"}),
        json!({"id": "team-bot", "name": "TeamBot", "team": {"role": "member"}}),
    ];
    state.selected = Some("alpha".into());
    state
        .drafts
        .insert("team-bot".into(), "saved private draft".into());
    state
        .thread_of
        .insert("team-bot".into(), "u-alice-old-tab".into());
    while receive.try_recv().is_ok() {}

    state.follow_entry(
        &crate::model::SearchHit {
            entry_id: 88,
            bot_id: "team-bot".into(),
            text: "Found answer".into(),
            from: "bot".into(),
            thread: Some("u-alice".into()),
        },
        None,
    );
    let select_actions: Vec<_> = state
        .actions
        .iter()
        .map(|a| match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        })
        .filter(|a| matches!(a, Action::SelectBot(..) | Action::SelectThread(..)))
        .collect();
    assert_eq!(
        select_actions.len(),
        1,
        "switching bots in follow_entry must dispatch only SelectBot, not SelectBot + SelectThread"
    );
    assert!(matches!(
        select_actions[0],
        Action::SelectBot(id, thread, _)
            if id == "team-bot" && thread.as_deref() == Some("u-alice")
    ));
    poll_once(&mut state);

    let view = state.chat_view;
    events
        .send(Event::ChatPrepared {
            view,
            bot: "team-bot".into(),
            thread: Some("u-alice".into()),
            prepared: prepared_fixture(json!({
                "bot_id": "team-bot",
                "private_thread": "u-alice",
                "threads": [],
                "entries": [
                    {"id": 87, "task_id": "t88", "kind": "user_message", "content": "Question"},
                    {"id": 88, "task_id": "t88", "kind": "task_event", "event": {"kind": "output", "data": {
                        "type": "item.completed",
                        "item": {"type": "agent_message", "id": "a88", "text": "Found answer"}
                    }}}
                ]
            })),
        })
        .unwrap();
    poll_once(&mut state);

    assert_eq!(state.selected.as_deref(), Some("team-bot"));
    assert_eq!(state.thread, None);
    assert!(!state.recovering_main_chat);
    assert_eq!(state.draft_key(), "team-bot");
    assert_eq!(state.composer.text, "saved private draft");
    // Send waits for the draft's files, which were asked for by the conversation's old name.
    assert_eq!(state.attachment_reads.get("team-bot"), Some(&1));
    assert!(state.search.location.is_none());
    assert_eq!(state.search.highlight.map(|(id, _)| id), Some(88));
}

#[test]
fn turn_edit_stashes_and_restores_draft_attachments_and_repos_and_preserves_focus() {
    let (mut state, receive, events) = connected();
    state.ready = true;
    state.bots = vec![json!({"id": "alpha", "name": "Alpha"})];
    state.selected = Some("alpha".into());
    state.attachment_ready.insert("alpha".into());

    let scope = state.composition_scope().unwrap();
    let orig_snap = crate::composition::DraftBook::default()
        .capture(scope, "Original prompt", &[])
        .unwrap();
    state.retry_sources.insert("turn-1".into(), orig_snap);

    state.draft_attachments.insert(
        "alpha".into(),
        vec![json!({"id": "att-next", "filename": "next-report.pdf"})],
    );
    state
        .draft_repositories
        .insert("alpha".into(), vec!["org/next-repo".into()]);
    state.composer = TextEdit::new("Next unsent draft");
    state.composer.focused = true;

    // 1. Entering turn edit stashes attachments & repos and preserves focus.
    state.begin_edit_turn("turn-1");
    assert!(state.editing_current_turn());
    assert_eq!(state.composer.text, "Original prompt");
    assert!(state.composer.focused);
    assert!(state.selected_attachments().is_empty());
    assert!(state.selected_repositories().is_empty());

    // 2. Cancelling turn edit restores draft text, attachments, repos, and focus.
    state.cancel_edit_turn();
    assert!(!state.editing_current_turn());
    assert_eq!(state.composer.text, "Next unsent draft");
    assert!(state.composer.focused);
    assert_eq!(state.selected_attachments().len(), 1);
    assert_eq!(state.selected_attachments()[0]["id"], "att-next");
    assert_eq!(state.selected_repositories(), ["org/next-repo"]);

    // 3. Re-enter turn edit and submit: edited turn sends without staged attachments/repos,
    //    and next-message draft attachments/repos are immediately restored.
    while receive.try_recv().is_ok() {}
    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Revised prompt");
    state.composer.focused = true;
    state.queue_send();
    poll_once(&mut state);

    let sent_op = receive
        .try_iter()
        .find_map(|cmd| match cmd {
            Command::Send {
                operation,
                attachment_ids,
                snapshot,
                ..
            } => {
                assert!(
                    attachment_ids.is_empty(),
                    "staged next-message attachments must not leak into edited turn"
                );
                assert_eq!(snapshot.replaces.as_deref(), Some("turn-1"));
                assert!(
                    !snapshot.original_text.contains("org/next-repo"),
                    "staged next-message repositories must not leak into edited turn"
                );
                Some(operation)
            }
            _ => None,
        })
        .expect("dispatched edited turn Command::Send");

    assert!(!state.editing_current_turn());
    assert_eq!(state.composer.text, "Next unsent draft");
    assert_eq!(state.selected_attachments().len(), 1);
    assert_eq!(state.selected_attachments()[0]["id"], "att-next");
    assert_eq!(state.selected_repositories(), ["org/next-repo"]);

    // 4. Even if the send fails and rolls back into turn-edit mode, stashed media stays isolated.
    events
        .send(Event::Finished {
            operation: sent_op,
            reply: Err("HTTP 503".into()),
        })
        .unwrap();
    poll_once(&mut state);
    assert!(state.editing_current_turn());
    assert_eq!(state.composer.text, "Revised prompt");
    assert!(state.selected_attachments().is_empty());
    assert!(state.selected_repositories().is_empty());
    state.cancel_edit_turn();
    assert_eq!(state.selected_attachments()[0]["id"], "att-next");
    assert_eq!(state.selected_repositories(), ["org/next-repo"]);
}

#[test]
fn deleting_the_message_being_edited_leaves_its_words_in_the_draft() {
    let (mut state, _receive, events) = connected();
    let scope = state.composition_scope().unwrap();
    let sent = crate::composition::DraftBook::default()
        .capture(scope.clone(), "Original prompt", &[])
        .unwrap();
    state.retry_sources.insert("turn-1".into(), sent);
    state.composer = TextEdit::new("Saved draft");
    state.begin_edit_turn("turn-1");
    state.composer = TextEdit::new("Edited prompt");
    state.composer.set_selection(6, 6);
    poll_once(&mut state);
    assert!(state.editing_current_turn());

    // A message sent in its place deletes it as well, and until that send is done the words
    // are not the draft's.
    let bridge = state.bridge.as_mut().unwrap();
    bridge
        .pending_operations
        .insert(1, PendingOperation::Blocking);
    events
        .send(Event::TurnForgot {
            scope,
            task: "turn-1".into(),
        })
        .unwrap();
    poll_once(&mut state);
    assert!(state.editing_current_turn());

    events
        .send(Event::Finished {
            operation: 1,
            reply: Ok(()),
        })
        .unwrap();
    poll_once(&mut state);
    assert!(!state.editing_current_turn());
    assert_eq!(state.composer.text, "Edited prompt\n\nSaved draft");
    assert_eq!(state.composer.focus, 6);
}

#[test]
fn a_failed_sign_out_leaves_backups_usable_after_it_cancelled_an_export() {
    let (mut state, _commands, _events) = connected();
    state.backup_busy = true;
    state.dispatch(Action::AccountSignOut);
    poll_once(&mut state);
    apply(
        &mut state,
        Event::SignOutFinished(false),
        &mut Tx::default(),
    );
    assert!(!state.backup_busy);
}
