use super::*;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    thread,
};

#[derive(Debug, Clone)]
struct Request {
    method: String,
    path: String,
    body: Value,
    csrf: Option<String>,
}

struct Owner {
    api: Api,
    server: Arc<Server>,
    listener: TcpListener,
    _home: tempfile::TempDir,
}

impl Owner {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let home = tempfile::tempdir().unwrap();
        let (server, session) = crate::controller::tests::ready_backend(port, home.path());
        let mut api = Api::new(port, server.clone(), Some(session));
        api.csrf = "fixture-csrf-token".into();
        Self {
            api,
            server,
            listener,
            _home: home,
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.server.quit();
    }
}

fn accept(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                return stream;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "expected fixture request was not sent"
                );
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("fixture accept failed: {error}"),
        }
    }
}

fn request(stream: &mut TcpStream) -> Request {
    let mut bytes = Vec::new();
    let end = loop {
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break at + 4;
        }
        let mut chunk = [0; 1024];
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0 && bytes.len() < 64 * 1024);
        bytes.extend_from_slice(&chunk[..read]);
    };
    let headers = String::from_utf8(bytes[..end].to_vec()).unwrap();
    let length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    assert!(length < 64 * 1024);
    while bytes.len() < end + length {
        let mut chunk = [0; 1024];
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0);
        bytes.extend_from_slice(&chunk[..read]);
    }
    let mut line = headers.lines().next().unwrap().split_whitespace();
    Request {
        method: line.next().unwrap().into(),
        path: line.next().unwrap().into(),
        body: if length == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&bytes[end..end + length]).unwrap()
        },
        csrf: headers.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("x-csrf-token")
                .then(|| value.trim().to_owned())
        }),
    }
}

fn respond(stream: &mut TcpStream, status: u16, value: &Value) {
    let body = value.to_string();
    write!(stream, "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    stream.flush().unwrap();
}

fn scripted(owner: &Owner, replies: Vec<(u16, Value)>) -> thread::JoinHandle<Vec<Request>> {
    let listener = owner.listener.try_clone().unwrap();
    thread::spawn(move || {
        replies
            .into_iter()
            .map(|(status, reply)| {
                let mut stream = accept(&listener);
                let found = request(&mut stream);
                respond(&mut stream, status, &reply);
                found
            })
            .collect()
    })
}

fn accept_until(listener: &TcpListener, stopped: &mpsc::Receiver<()>) -> Option<TcpStream> {
    while let Err(mpsc::TryRecvError::Empty) = stopped.try_recv() {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                return Some(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("fixture accept failed: {e}"),
        }
    }
    None
}

fn pref_scope(owner: &str, primary: &str) -> genmubot_client_core::PreferenceScope {
    genmubot_client_core::PreferenceScope {
        owner: owner.into(),
        primary: primary.into(),
    }
}

fn poll_state(state: &mut crate::model::State) {
    super::super::poll(state, 0.0, &mut rune::Tx::default());
}

fn wait_until(secs: u64, msg: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < deadline, "{msg}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn assert_no_request(owner: &Owner) {
    assert!(
        matches!(owner.listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    );
}

fn next_saved_prefs(commands: &mpsc::Receiver<Command>, only: Option<u32>) -> Value {
    commands
        .try_iter()
        .find_map(|c| match c {
            Command::Preferences { session, value } if only.is_none_or(|s| s == session) => {
                Some(value)
            }
            _ => None,
        })
        .expect("expected persisted preferences")
}

fn mail_refresh_replies(status: &Value, folders: &Value, fresh: &str) -> Vec<(u16, Value)> {
    vec![
        (200, status.clone()),
        (200, folders.clone()),
        (200, status.clone()),
        (200, json!({"messages":[{"id":fresh}], "more":false})),
        (200, status.clone()),
    ]
}

struct PrefsCtx {
    dir: tempfile::TempDir,
    prefs: Preferences,
    api: Option<Api>,
    baseline: Option<Value>,
    shared: Value,
}

impl PrefsCtx {
    fn new(api: Api, shared: Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let prefs = Preferences::load(Some(dir.path())).unwrap();
        Self {
            dir,
            prefs,
            api: Some(api),
            baseline: None,
            shared,
        }
    }

    fn save(&mut self, session: u32, scope: &PreferenceScope, value: Value) -> Result<(), String> {
        save_preferences(
            &mut self.prefs,
            &self.api,
            session,
            Some(scope),
            &mut self.baseline,
            &mut self.shared,
            value,
        )
    }

    fn quit(&mut self, session: u32, scope: &PreferenceScope, value: Value) -> Result<(), String> {
        save_on_quit(
            &mut self.prefs,
            &self.api,
            session,
            Some(scope),
            &mut self.baseline,
            &mut self.shared,
            value,
        )
    }

    fn file(&self) -> std::path::PathBuf {
        self.dir.path().join(".genmubot/app/desktop.json")
    }

    fn reload(&self) -> Preferences {
        Preferences::load(Some(self.dir.path())).unwrap()
    }
}

fn close_tab(
    owner: &Owner,
    saved: bool,
    current: Option<&str>,
    chat: &Chat,
    on_rm: impl FnMut(String, Result<Value, String>),
) -> Result<(), String> {
    let target = crate::composition::Conversation::new("alpha", Some("tab"));
    close_thread(
        &owner.api,
        &target,
        saved,
        current,
        Some("tab"),
        chat,
        on_rm,
    )
}

#[allow(clippy::too_many_arguments)]
fn send_session_events(
    events: &mpsc::Sender<Event>,
    api: Option<Api>,
    session: u32,
    scope: PreferenceScope,
    connection: &str,
    value: Value,
    reset: bool,
    islands: Option<Vec<Value>>,
) {
    if reset {
        events.send(Event::SessionReset).unwrap();
    }
    if let Some(api) = api {
        events
            .send(Event::ContentSession(super::super::CapturedApi(api)))
            .unwrap();
    }
    events.send(Event::Connected(session)).unwrap();
    events
        .send(Event::Preferences {
            session,
            scope,
            connection: connection.into(),
            value,
        })
        .unwrap();
    if let Some(islands) = islands {
        events
            .send(Event::Status {
                ready: true,
                message: "Ready".into(),
            })
            .unwrap();
        events
            .send(Event::Snapshot {
                boot: json!({}),
                bots: vec![],
                groups: vec![],
                islands,
            })
            .unwrap();
    }
}

fn setup_reply(path: &str, primary: &str, team: Option<(&str, bool)>) -> Option<Value> {
    Some(match path {
        "/api/desktop-setup/session" => json!({"csrf_token":"local-token"}),
        "/api/desktop-setup/bootstrap" => match team {
            Some((user, admin)) => json!({
                "csrf_token":"primary-token","owner":"account","primary":primary,
                "team":{"company":"company","user":user,"admin":admin},
                "node_capabilities":{"time_zones":true}
            }),
            None => json!({"csrf_token":"primary-token","owner":"account","primary":primary}),
        },
        "/api/desktop/preferences" => json!({"preferences":{}}),
        _ => return None,
    })
}

fn mutate_bot(api: &Api, action: Action, bot: Option<&str>) -> Result<Value, String> {
    mutate(api, action, bot, &Chat::default(), &mut None)
}

struct TestWorker {
    owner: Owner,
    control: super::super::lifecycle::Control,
    commands: Arc<mpsc::Sender<Command>>,
    events: mpsc::Receiver<Event>,
    worker: thread::JoinHandle<()>,
}

impl TestWorker {
    fn start(owner: Owner, prefs: Preferences) -> Self {
        Self::start_hook(owner, prefs, |_, _, _| {})
    }

    fn launch() -> (Self, TcpListener) {
        let owner = Owner::new();
        let prefs = Preferences::load(Some(owner._home.path())).unwrap();
        let listener = owner.listener.try_clone().unwrap();
        (Self::start(owner, prefs), listener)
    }

    fn in_dir(dir: &std::path::Path) -> (Self, TcpListener) {
        let owner = Owner::new();
        let prefs = Preferences::load(Some(dir)).unwrap();
        let listener = owner.listener.try_clone().unwrap();
        (Self::start(owner, prefs), listener)
    }

    fn start_hook(
        owner: Owner,
        prefs: Preferences,
        on_event: impl Fn(&Event, &super::super::lifecycle::Control, &Arc<Server>) + Send + 'static,
    ) -> Self {
        let control = super::super::lifecycle::Control::default();
        let (commands, receive) = mpsc::channel();
        let commands = Arc::new(commands);
        let wake = Arc::downgrade(&commands);
        let (emit, events) = mpsc::channel();
        let (backend, hook_backend) = (owner.server.clone(), owner.server.clone());
        let port = owner.listener.local_addr().unwrap().port();
        let (wc, hc) = (control.clone(), control.clone());
        let worker = thread::spawn(move || {
            let hook = Mutex::new((on_event, emit));
            let emit: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(move |event| {
                let guard = hook.lock().unwrap();
                (guard.0)(&event, &hc, &hook_backend);
                let _ = guard.1.send(event);
            });
            run_with_backend(prefs, port, backend, receive, wake, wc, emit);
        });
        Self {
            owner,
            control,
            commands,
            events,
            worker,
        }
    }

    fn wait_for(&self, desc: &str, check: impl Fn(&Event) -> bool) -> Event {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let event = self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| panic!("waiting for {desc}: {e}"));
            if check(&event) {
                return event;
            }
        }
    }

    fn connect(&self, bot: &str) -> u32 {
        let initial = self.owner.api.session().unwrap();
        self.wait_for("onboarding", |e| {
            matches!(e, Event::Onboarding(SetupResponse::Session(Some(s), Ok(_), _)) if *s == initial)
        });
        self.commands
            .send(Command::Onboarding(SetupRequest::Complete {
                session: initial,
                bot: bot.into(),
                preserve_navigation: false,
            }))
            .unwrap();
        let Event::Connected(session) =
            self.wait_for("connected", |e| matches!(e, Event::Connected(_)))
        else {
            unreachable!()
        };
        session
    }

    fn action(&self, session: u32, action: Action) {
        self.commands
            .send(Command::Action(Action::Scoped {
                session,
                action: Box::new(action),
            }))
            .unwrap();
    }

    fn mutate(&self, operation: u64, session: u32, action: Action) {
        self.commands
            .send(Command::mutation(None, operation, session, action))
            .unwrap();
    }

    fn send_prefs(&self, session: u32, value: Value) {
        self.commands
            .send(Command::Preferences { session, value })
            .unwrap();
    }

    fn quit(self, release: bool, drop_owner: bool) {
        let _ = self.commands.send(Command::Quit);
        if release {
            self.control.release();
        }
        if drop_owner {
            drop(self.owner);
        }
        self.worker.join().unwrap();
    }
}

#[test]
fn shared_widget_settings_patch_only_the_changed_field_on_the_team_route() {
    let owner = Owner::new();
    let saved = json!({"repos":["co/shared"],"count":7});
    let fixture = scripted(&owner, vec![(200, saved.clone()), (200, saved.clone())]);
    let path = crate::view::connector_widget::TEAM_SETTINGS;
    for body in [json!({"repos":["co/shared"]}), json!({"count":7})] {
        let action = Action::Team {
            path: path.into(),
            change: TeamChange::Patch(body),
            reply: TeamReply::Page(path),
        };
        assert_eq!(mutate_bot(&owner.api, action, None).unwrap(), saved);
    }
    let requests = fixture.join().unwrap();
    assert!(
        requests
            .iter()
            .all(|r| r.path == "/api/team/project-updates/settings" && r.method == "PATCH")
    );
    assert_eq!(requests[0].body, json!({"repos":["co/shared"]}));
    assert_eq!(requests[1].body, json!({"count":7}));
}

#[test]
fn team_connector_widget_creation_does_not_retry_on_the_personal_route() {
    let owner = Owner::new();
    let fixture = scripted(
        &owner,
        vec![
            (404, json!({"error":"team widget route unavailable"})),
            (200, json!({"id":"personal-widget"})),
        ],
    );
    let create =
        |kind: &str| mutate_bot(&owner.api, Action::CreateConnectorIsland(kind.into()), None);
    assert!(create("team-notion").is_err());
    assert_eq!(create("notion").unwrap()["id"], "personal-widget");
    let requests = fixture.join().unwrap();
    assert_eq!(requests[0].path, "/api/team/islands/connector");
    assert_eq!(requests[1].path, "/api/islands/connector");
    for request in requests {
        assert_eq!(request.method, "POST");
        assert_eq!(request.body, json!({"connector":"notion"}));
    }
}

#[test]
fn resending_a_code_starts_a_new_attempt_for_the_same_email_only_after_expiry() {
    let owner = Owner::new();
    let mut api = owner.api.clone();
    let resend = || onboarding::Call::Resend {
        email: "owner@example.test".into(),
        locale: "ja".into(),
    };
    let fixture = scripted(
        &owner,
        vec![
            (
                410,
                json!({"error":"attempt expired","code":"auth_attempt_expired"}),
            ),
            (200, json!({"attempt_id":"new-attempt"})),
        ],
    );
    let (kind, result) = resend().run(&mut api);
    assert!(matches!(kind, onboarding::Kind::Start { email } if email == "owner@example.test"));
    assert_eq!(result.unwrap()["attempt_id"], "new-attempt");
    let requests = fixture.join().unwrap();
    assert_eq!(requests[0].path, "/api/genmu/resend");
    assert_eq!(requests[1].path, "/api/genmu/start");
    assert_eq!(
        requests[1].body,
        json!({"email":"owner@example.test","locale":"ja"})
    );

    let fixture = scripted(
        &owner,
        vec![(429, json!({"error":"wait before resending"}))],
    );
    let (kind, result) = resend().run(&mut api);
    assert!(matches!(kind, onboarding::Kind::Resend));
    assert_eq!(result.unwrap_err(), "wait before resending");
    assert_eq!(fixture.join().unwrap()[0].path, "/api/genmu/resend");
}

#[test]
fn consecutive_chat_snapshots_preserve_mail_approval_transitions() {
    use crate::mail_operations::{MailStatus, Mailbox, Page, Summary};

    let owner = Owner::new();
    let (mut state, _, events) = super::super::tests::connected();
    crate::mail_operations::connected(owner.api.clone());
    state.mail.session = owner.api.session();
    let mut mailbox = Mailbox {
        status: Some(MailStatus {
            address: Some("owner@example.invalid".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let page = mailbox.key();
    mailbox.pages.insert(
        page.clone(),
        Page {
            list: vec![Summary {
                id: "1".into(),
                ..Default::default()
            }],
            more: false,
        },
    );
    state.mail.boxes.insert("box".into(), mailbox);
    for status in ["pending", "executed"] {
        events
            .send(Event::ChatPrepared {
                view: state.chat_view,
                bot: "alpha".into(),
                thread: None,
                prepared: super::super::prepared_fixture(json!({"entries":[],"actions":[{
                    "id":"action","connector":"mail","status":status,
                    "request":{"method":"DELETE","path":"/box/messages/1","query":{"folder":"INBOX"}}
                }]})),
            })
            .unwrap();
    }
    super::super::poll(&mut state, 0.0, &mut rune::Tx::default());
    crate::mail_operations::invalidate();
    assert!(state.mail.boxes["box"].pages[&page].list.is_empty());
}

#[test]
fn a_lost_upload_keeps_its_request_id_until_what_it_stored_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("note.txt");
    fs::write(&file, b"1").unwrap();
    for pasted in [true, false] {
        let owner = Owner::new();
        let lost = || (504, json!({}));
        let server = scripted(
            &owner,
            vec![
                lost(),
                lost(),
                // The first one was stored, and removed since.
                (409, json!({"error":"上传已取消，请换一个新的请求 ID"})),
                (
                    200,
                    json!({"id":"note","bot_id":"main","status":"draft","filename":"note.txt","size_bytes":1}),
                ),
            ],
        );
        let mut uploads = super::super::uploads::Uploads::new(Weak::new());
        let scope = crate::model::AttachmentScope {
            session: owner.api.session().unwrap(),
            bot: "main".into(),
            thread: None,
            key: "main".into(),
        };
        let attached: Vec<bool> = (0..3)
            .map(|_| {
                let scope = scope.clone();
                let action = if pasted {
                    Action::UploadBytes {
                        scope,
                        key: "row".into(),
                        name: "note.txt".into(),
                        bytes: b"1".to_vec(),
                    }
                } else {
                    Action::UploadFiles {
                        scope,
                        files: vec![("row".into(), file.clone())],
                    }
                };
                uploads.submit(action, Ok(owner.api.clone()));
                let mut attached = None;
                wait_until(5, "the upload ends", || {
                    uploads.drain(|event| {
                        if let Event::Uploaded { reply, .. } = event {
                            attached = Some(reply.is_ok());
                        }
                    });
                    attached.is_some()
                });
                attached.unwrap()
            })
            .collect();
        assert_eq!(attached, [false, false, true], "pasted: {pasted}");
        let ids: Vec<String> = server
            .join()
            .unwrap()
            .iter()
            .map(|request| request.path.split("request_id=").nth(1).unwrap().to_owned())
            .collect();
        assert!(
            ids[0] == ids[1] && ids[1] == ids[2] && ids[2] != ids[3],
            "{ids:?}"
        );
    }
}

#[test]
fn a_lost_or_malformed_send_receipt_gets_one_read_instead_of_another_write() {
    let owner = Owner::new();
    let send = || {
        send_message(
            &owner.api,
            HttpAction {
                method: Method::Post,
                path: "/bots/alpha/messages".to_owned(),
                scope: Scope::new(owner.api.session().unwrap(), "alpha", Some("notes")),
                body: Some(
                    json!({"request_id":"abc","content":"keep this draft","thread":"notes"}),
                ),
            },
        )
    };
    let listener = owner.listener.try_clone().unwrap();
    let lost = thread::spawn(move || {
        let mut stream = accept(&listener);
        let post = request(&mut stream);
        assert_eq!(post.method, "POST");
        assert_eq!(post.body["request_id"], "abc");
        drop(stream);
        let mut stream = accept(&listener);
        let read = request(&mut stream);
        assert_eq!(read.method, "GET");
        assert_eq!(
            read.path,
            "/api/bots/alpha/messages?request_id=abc&status=true&thread=notes"
        );
        respond(
            &mut stream,
            200,
            &json!({"request_id":"abc","task_id":"original"}),
        );
    });
    assert_eq!(send().unwrap(), "original");
    lost.join().unwrap();
    let replies = scripted(
        &owner,
        vec![
            (200, json!({})),
            (
                200,
                json!({"request_id":"abc","task_id":"received","status":"queued","message":{"queue":true,"receiving":true}}),
            ),
        ],
    );
    let recovered = send().unwrap();
    assert_eq!(recovered.task.unwrap()["status"], "queued");
    assert_eq!(recovered.message.unwrap()["receiving"], true);
    let requests = replies.join().unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|r| r.method.as_str())
            .collect::<Vec<_>>(),
        ["POST", "GET"]
    );
    for body in [
        Value::Null,
        json!({}),
        json!({"task_id":"  "}),
        json!({"message":{"request_id":"wrong","task_id":"new"}}),
        json!({"task":{"id":"a"},"message":{"task_id":"b"}}),
        json!({"task":{"id":"t","bot_id":"other"}}),
    ] {
        let replies = scripted(
            &owner,
            vec![
                (200, body),
                (200, json!({"request_id":"other","task_id":"t"})),
            ],
        );
        assert!(send().is_err());
        let requests = replies.join().unwrap();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[1].method, "GET");
    }
    let replies = scripted(
        &owner,
        vec![
            (409, json!({"error":"stale"})),
            (
                200,
                json!({"message":{"request_id":"abc","task_id":"real"},"task":{"id":"real"}}),
            ),
        ],
    );
    assert_eq!(send().unwrap_err(), "stale");
    assert_eq!(send().unwrap(), "real");
    assert!(
        replies
            .join()
            .unwrap()
            .iter()
            .all(|req| req.method == "POST")
    );
    assert_no_request(&owner);
}

#[test]
fn chat_reads_and_message_sends_do_not_wait_for_each_other() {
    let (tw, listener) = TestWorker::launch();
    let (hold_groups, held_groups) = mpsc::channel();
    let (hold_chat, held_chat) = mpsc::channel();
    let (hold_move, held_move) = mpsc::channel();
    let (hold_send, held_send) = mpsc::channel();
    let (model_saved, model_received) = mpsc::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let groups = json!({"groups":[{"id":"dev"}]});
    let other_groups = groups.clone();
    let forgot_first = std::sync::atomic::AtomicBool::new(false);
    let fixture = thread::spawn(move || {
        let (mut hold_groups, mut hold_chat, mut hold_move) =
            (Some(hold_groups), Some(hold_chat), Some(hold_move));
        let page = |id| json!({"entries":[{"id":id}],"next_cursor":id});
        while let Some(mut stream) = accept_until(&listener, &stopped) {
            let found = request(&mut stream);
            let reply =
                if let Some(v) = setup_reply(&found.path, "workbench", Some(("member", false))) {
                    v
                } else {
                    match found.path.as_str() {
                        "/api/bots" => json!({"bots":[
                            {"id":"alpha","team":{"private":false,"role":"member"}},
                            {"id":"beta","team":{"private":false,"role":"member"}}
                        ]}),
                        "/api/bot-groups" => {
                            if let Some(hold) = hold_groups.take() {
                                hold.send(stream).unwrap();
                                continue;
                            }
                            other_groups.clone()
                        }
                        "/api/bots/alpha/chat?latest=true" => page(11),
                        "/api/bots/alpha" => json!({"bot":{"id":"alpha","provider":"codex"}}),
                        "/api/bots/alpha/computer" => {
                            assert_eq!(
                                (&found.body["computer"], &found.body["copy"]),
                                (&json!("studio"), &json!(true))
                            );
                            hold_move.take().unwrap().send(stream).unwrap();
                            continue;
                        }
                        "/api/bots/alpha/chat?after=11" => {
                            if let Some(hold) = hold_chat.take() {
                                hold.send(stream).unwrap();
                                continue;
                            }
                            json!({"entries":[],"next_cursor":11})
                        }
                        "/api/bots/beta/chat?latest=true" => page(21),
                        "/api/bots/beta/chat?latest=true&thread=review" => page(22),
                        // A retry deletes the turn it replaces before it sends again.
                        "/api/bots/beta/turns/old?all=true" => {
                            assert_eq!(found.method, "DELETE");
                            forgot_first.store(true, Ordering::SeqCst);
                            json!({"task_id":"old"})
                        }
                        "/api/bots/beta/messages" => {
                            if found.body["content"] == "History request" {
                                assert!(forgot_first.load(Ordering::SeqCst));
                                assert!(
                                    found.body["request_id"]
                                        .as_str()
                                        .is_some_and(|id| !id.is_empty())
                                );
                                assert_eq!(
                                    found.body["time_zone"],
                                    json!(crate::capabilities::device_zone())
                                );
                            } else {
                                assert_eq!(found.body["content"], "Ready");
                            }
                            assert_eq!(found.method, "POST");
                            hold_send.send(stream).unwrap();
                            continue;
                        }
                        "/api/bots/beta/model-choice" => {
                            assert_eq!(found.method, "PATCH");
                            model_saved.send(found.body).unwrap();
                            json!({"id":"beta","model":"new-model"})
                        }
                        _ => json!({}),
                    }
                };
            respond(&mut stream, 200, &reply);
        }
    });
    let timeout = Duration::from_secs(5);
    let session = tw.connect("alpha");
    let chat = |view, expected_bot: &str, expected_thread, id: i64| {
        tw.wait_for(&format!("{expected_bot} chat view {view}"), |event| {
            matches!(event, Event::ChatPrepared { view: current, bot, thread, prepared }
                if *current == view && bot == expected_bot && thread.as_deref() == expected_thread
                    && prepared.entries.first().is_some_and(|e| e["id"] == id))
        });
    };
    let mut pending = held_groups.recv_timeout(timeout).unwrap();
    chat(0, "alpha", None, 11);
    let mut old_chat = held_chat.recv_timeout(timeout).unwrap();
    tw.mutate(
        2,
        session,
        Action::BotOperation(crate::bot_operations::BotAction::SetComputer {
            bot: "alpha".into(),
            computer: Some("studio".into()),
            copy: true,
        }),
    );
    let mut pending_move = held_move.recv_timeout(timeout).unwrap();
    tw.action(session, Action::SelectBot("beta".into(), None, 1));
    chat(1, "beta", None, 21);
    let snapshot = crate::composition::SendSnapshot::capture(
        crate::composition::Scope::new(session, "beta", None),
        "Ready",
        &[],
        Default::default(),
        Default::default(),
    )
    .unwrap();
    tw.commands
        .send(Command::Send {
            origin: SendOrigin::Composer,
            operation: 1,
            session,
            bot: "beta".into(),
            thread: None,
            key: "beta".into(),
            sent: "Ready".into(),
            attachment_ids: Vec::new(),
            body: snapshot
                .request("fixture-send", &snapshot.scope)
                .unwrap()
                .body
                .unwrap(),
            snapshot,
        })
        .unwrap();
    let mut pending_send = held_send.recv_timeout(timeout).unwrap();
    respond(
        &mut pending_move,
        200,
        &json!({"id":"alpha","computer":"studio"}),
    );
    tw.wait_for("the completed Alpha move", |event| {
        matches!(event, Event::BotOperation { action, result: Ok(result), .. }
            if action.0.target_bot() == Some("alpha") && result.value["computer"] == "studio")
    });
    tw.mutate(
        3,
        session,
        Action::ChooseCompanyModel {
            id: "beta".into(),
            body: json!({"model":"new-model"}),
        },
    );
    tw.action(session, Action::SelectThread(Some("review".into()), 2));
    chat(2, "beta", Some("review"), 22);
    tw.action(session, Action::SelectBot("alpha".into(), None, 3));
    chat(3, "alpha", None, 11);
    tw.action(session, Action::SelectBot("beta".into(), None, 4));
    chat(4, "beta", None, 21);
    respond(
        &mut old_chat,
        200,
        &json!({"entries":[{"id":12}],"next_cursor":12}),
    );
    respond(&mut pending, 200, &groups);
    tw.wait_for("the list refresh while the message send is pending", |event| {
        matches!(event, Event::Snapshot { groups, .. } if groups.iter().any(|g| g["id"] == "dev"))
    });
    assert!(matches!(
        model_received.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    respond(&mut pending_send, 200, &json!({"task_id":"task"}));
    tw.wait_for(
        "the delayed Beta send acknowledgement",
        |event| matches!(event, Event::Sent { key, .. } if key == "beta"),
    );
    assert_eq!(
        model_received.recv_timeout(timeout).unwrap()["model"],
        "new-model"
    );
    let mut retry = crate::composition::SendSnapshot::retry(
        Scope::new(session, "beta", None),
        &json!({"id":21,"kind":"user_message","content":"History request"}),
    )
    .unwrap();
    retry.replaces = Some("old".into());
    tw.mutate(4, session, Action::RetrySnapshot(retry));
    let mut pending_retry = held_send.recv_timeout(timeout).unwrap();
    tw.action(session, Action::SelectThread(Some("review".into()), 5));
    chat(5, "beta", Some("review"), 22);
    respond(&mut pending_retry, 409, &json!({"error":"retry refused"}));
    // Its turn is gone, so the words come back for the composer.
    tw.wait_for(
        "the unsent retry's words",
        |event| matches!(event, Event::Unsent { text, .. } if text == "History request"),
    );
    let receipt = tw.wait_for("the history retry error", |event| {
        matches!(
            event,
            Event::Finished { operation: 4, .. } | Event::Sent { .. }
        )
    });
    assert!(
        matches!(receipt, Event::Finished { reply: Err(error), .. } if error == "retry refused")
    );
    tw.quit(false, false);
    drop(stop);
    fixture.join().unwrap();
}

#[test]
fn reopening_a_team_bot_after_a_privacy_change_reads_latest_without_old_history() {
    use std::sync::atomic::AtomicBool;

    let (tw, listener) = TestWorker::launch();
    let private = Arc::new(AtomicBool::new(false));
    let server_private = private.clone();
    let fixture = thread::spawn(move || {
        loop {
            let mut stream = accept(&listener);
            let req = request(&mut stream);
            let private = server_private.load(Ordering::SeqCst);
            let alpha_chat = req.path.starts_with("/api/bots/alpha/chat?");
            let response =
                if let Some(v) = setup_reply(&req.path, "workbench", Some(("member", false))) {
                    v
                } else {
                    match req.path.as_str() {
                        "/api/bots" => json!({"bots":[
                            {"id":"alpha","team":{"private":private,"role":"member"}},
                            {"id":"beta"}
                        ]}),
                        _ if alpha_chat => {
                            let cursor = if private { 5 } else { 80 };
                            json!({"entries":[{"id":cursor}],"next_cursor":cursor})
                        }
                        path if path.starts_with("/api/bots/beta/chat?") => {
                            json!({"entries":[],"next_cursor":0})
                        }
                        _ => json!({}),
                    }
                };
            respond(&mut stream, 200, &response);
            if private && alpha_chat {
                return req.path;
            }
        }
    });
    let session = tw.connect("alpha");
    tw.wait_for("alpha initial", |e| {
        matches!(e, Event::ChatPrepared { bot, prepared, .. }
            if bot == "alpha" && prepared.entries.first().is_some_and(|entry| entry["id"] == 80))
    });
    tw.action(session, Action::SelectBot("beta".into(), None, 1));
    tw.wait_for(
        "beta",
        |e| matches!(e, Event::ChatPrepared { bot, view: 1, .. } if bot == "beta"),
    );
    private.store(true, Ordering::SeqCst);
    tw.action(session, Action::Refresh);
    tw.wait_for("private snapshot", |e| {
        matches!(e, Event::Snapshot { bots, .. }
        if bots.iter().any(|bot| bot["id"] == "alpha" && bot["team"]["private"] == true))
    });
    tw.action(session, Action::SelectBot("alpha".into(), None, 2));
    let Event::ChatPrepared { prepared, .. } = tw.wait_for(
        "alpha latest",
        |e| matches!(e, Event::ChatPrepared { bot, view: 2, .. } if bot == "alpha"),
    ) else {
        unreachable!();
    };
    assert_eq!(prepared.entries, vec![json!({"id":5})]);
    assert_eq!(prepared.next_cursor, 5);
    assert_eq!(fixture.join().unwrap(), "/api/bots/alpha/chat?latest=true");
    tw.quit(true, false);
}

#[test]
fn memory_compaction_sends_only_the_scope_and_a_digest_of_the_visible_version() {
    use crate::view::space::{Op, Reply, run};

    let owner = Owner::new();
    let ok = json!({"ok":true,"changed":true});
    let requests = scripted(&owner, vec![(200, ok.clone()), (200, ok.clone())]);
    let text = "synthetic memory";
    for path in ["shared", "bots/b/memory"] {
        let op = Op::CompactMemory {
            path: path.into(),
            bot: "b".into(),
            base: text.into(),
        };
        assert!(matches!(run(&owner.api, &op), Ok(Reply::Json(value)) if value == ok));
    }
    let hash = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    for (index, req) in requests.join().unwrap().iter().enumerate() {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/bots/b/memory/compact");
        assert_eq!(
            req.body,
            json!({"shared":index==0,"base_sha256":hash.as_ref()})
        );
    }
}

#[test]
fn a_sheet_save_says_what_it_was_made_on_beside_a_body_any_server_takes() {
    use crate::view::space::{Op, Reply, run};
    use genmubot_client_core::collab::sheet::{Change, Edit};

    let owner = Owner::new();
    let ok = json!({"path": "a.csv", "version": "v2"});
    let requests = scripted(
        &owner,
        vec![
            (200, ok),
            (409, json!({"error": "moved"})),
            (400, json!({"error": "no"})),
        ],
    );
    let save = |path: &str, undo: Option<&str>| Op::SheetSave {
        path: path.into(),
        edits: vec![Change::Cell(Edit {
            sheet: String::new(),
            row: 1,
            col: 2,
            value: "x".into(),
        })],
        base: Some("v1".into()),
        undo: undo.map(str::to_owned),
    };
    let reply = run(&owner.api, &save("company/a.csv", None));
    assert!(matches!(reply, Ok(Reply::Json(item)) if item["path"] == "company/a.csv"));
    let reply = run(&owner.api, &save("company/a.csv", Some("v0")));
    assert!(matches!(reply, Ok(Reply::Changed(said)) if said == "moved"));
    assert!(matches!(run(&owner.api, &save("mine/a.csv", None)), Err(said) if said == "no"));
    let sent = requests.join().unwrap();
    let cell = json!({"sheet": "", "row": 1, "col": 2, "value": "x"});
    let paths: Vec<&str> = sent.iter().map(|req| req.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/api/team/space/sheet?base=v1",
            "/api/team/space/sheet?base=v1&undo=v0",
            "/api/space/sheet?base=v1"
        ]
    );
    // The fields released servers know, and no more: they refuse others.
    assert_eq!(sent[0].body, json!({"path": "a.csv", "edits": [cell]}));
    let fields = sent[2].body.as_object().unwrap().keys();
    assert!(fields.eq(["edits", "name", "path"]));
}

#[test]
fn a_space_rewrite_requires_its_own_request_id_on_the_wire() {
    use crate::view::space::{Op, Reply, run};

    let owner = Owner::new();
    let current = json!({"request_id": "current", "text": "短句"});
    let requests = scripted(
        &owner,
        vec![
            (200, json!({"text": "无编号"})),
            (200, json!({"request_id": "old", "text": "旧答复"})),
            (200, current.clone()),
        ],
    );
    let op = Op::Rewrite {
        request_id: "current".into(),
        path: "mine/test.md".into(),
        bot: "test-bot".into(),
        text: "合成文字".into(),
        ask: "写短一点".into(),
    };
    assert!(run(&owner.api, &op).is_err());
    assert!(run(&owner.api, &op).is_err());
    assert!(matches!(run(&owner.api, &op), Ok(Reply::Json(reply)) if reply == current));
    for found in requests.join().unwrap() {
        assert_eq!(found.method, "POST");
        assert_eq!(found.path, "/api/space/rewrite");
        assert_eq!(
            found.body,
            json!({
                "request_id": "current", "bot": "test-bot", "text": "合成文字", "ask": "写短一点"
            })
        );
    }
}

#[test]
fn mail_takeover_requires_the_rejection_receipt_for_that_approval() {
    let owner = Owner::new();
    let requests = scripted(
        &owner,
        vec![
            (200, json!({"id":"mail-action","status":"rejected"})),
            (200, json!({"id":"mail-action","status":"executed"})),
            (200, json!({"id":"other-action","status":"rejected"})),
            (409, json!({"error":"这个操作已过期，请让 Bot 重新提交"})),
        ],
    );
    let reject = || reject_mail_for_edit(&owner.api, "mail-action", "shown-hash");
    assert!(reject().is_ok());
    assert_eq!(reject().unwrap_err(), "这条邮件请求已经处理，无法接手。");
    assert_eq!(
        reject().unwrap_err(),
        "无法确认邮件请求已拒绝，请刷新后再试。"
    );
    assert!(reject().is_err());
    for found in requests.join().unwrap() {
        assert_eq!(found.method, "POST");
        assert_eq!(found.path, "/api/actions/mail-action/reject");
        assert_eq!(
            found.body,
            json!({"payload_hash":"shown-hash","always":false})
        );
    }
    let listener = owner.listener.try_clone().unwrap();
    let disconnect = thread::spawn(move || {
        let mut stream = accept(&listener);
        request(&mut stream)
    });
    assert!(reject().is_err());
    assert_eq!(
        disconnect.join().unwrap().path,
        "/api/actions/mail-action/reject"
    );
}

#[test]
fn signing_out_saves_the_latest_pending_draft_before_revoking_the_session() {
    let owner = Owner::new();
    let profile = tempfile::tempdir().unwrap();
    let scope = pref_scope("account", "mac");
    let prefs = Preferences::load(Some(profile.path())).unwrap();
    let listener = owner.listener.try_clone().unwrap();
    let tw = TestWorker::start_hook(owner, prefs, |event, control, _| {
        if matches!(event, Event::SignOutFinished(_)) {
            control.release();
        }
    });
    let profile_path = profile.path().to_owned();
    let checked_scope = scope.clone();
    let fixture = thread::spawn(move || {
        let mut saved = false;
        loop {
            let mut stream = accept(&listener);
            let req = request(&mut stream);
            let response = if req.method == "GET"
                && let Some(v) = setup_reply(&req.path, "mac", None)
            {
                v
            } else {
                match (req.method.as_str(), req.path.as_str()) {
                    ("PATCH", "/api/desktop/preferences") => {
                        assert_eq!(req.body, json!({"fontSize":17}));
                        saved = true;
                        json!({"preferences":{"fontSize":17}})
                    }
                    ("POST", "/api/genmu/signout") => {
                        assert!(saved, "sign-out reached the server before saving settings");
                        let prefs = Preferences::load(Some(&profile_path)).unwrap();
                        assert_eq!(
                            prefs.navigation(&checked_scope)["drafts"]["main"],
                            "latest unsent draft"
                        );
                        respond(&mut stream, 200, &json!({}));
                        return;
                    }
                    _ => json!({}),
                }
            };
            respond(&mut stream, 200, &response);
        }
    });
    let session = tw.connect("main");
    for (size, draft) in [(16, "older draft"), (17, "latest unsent draft")] {
        tw.send_prefs(session, json!({"fontSize":size,"drafts":{"main":draft}}));
    }
    tw.mutate(1, session, Action::AccountSignOut);
    tw.wait_for("signout finished", |e| {
        matches!(e, Event::SignOutFinished(true))
    });
    fixture.join().unwrap();
    tw.worker.join().unwrap();
    assert_eq!(
        Preferences::load(Some(profile.path()))
            .unwrap()
            .navigation(&scope)["drafts"]["main"],
        "latest unsent draft"
    );
}

#[test]
fn retirement_waits_for_preferences_and_attachments_and_recovers_after_withdrawal() {
    retirement_fixture(true, false);
}

#[test]
fn retirement_probe_leaves_a_live_backend_available_for_queued_preferences() {
    retirement_fixture(false, false);
}

#[test]
fn a_lost_install_reply_reopens_the_retired_backend_after_withdrawal() {
    retirement_fixture(true, true);
}

#[test]
fn a_lost_install_reply_leaves_the_live_backend_available_after_cancellation() {
    retirement_fixture(false, true);
}

fn retirement_fixture(retired: bool, full_install: bool) {
    let profile = tempfile::tempdir().unwrap();
    let candidate = profile.path().join("genmubot");
    fs::write(&candidate, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(candidate.with_file_name("hot.json"), "{}").unwrap();
    let (tw, listener) = TestWorker::in_dir(profile.path());

    let (attached, attaching) = mpsc::channel();
    let (saved, saving) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (connected, connected_session) = mpsc::channel();
    let fixture_control = tw.control.clone();
    let fixture_commands = tw.commands.clone();
    let fixture = thread::spawn(move || {
        let (attachment_finished, mut released) =
            (Arc::new(AtomicBool::new(false)), Some(released));
        let (mut preferences_saved, mut attempted) = (false, false);
        loop {
            let mut stream = accept(&listener);
            let request = request(&mut stream);
            let response = match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/api/desktop-setup/session") => json!({"csrf_token":"local-token"}),
                ("GET", "/api/desktop-setup/bootstrap") => {
                    json!({"csrf_token":"primary-token","owner":"account","primary":"mac"})
                }
                ("GET", "/api/desktop/preferences") => json!({"preferences":{}}),
                ("PATCH", "/api/desktop/preferences") => {
                    if attempted {
                        assert!(!retired);
                        assert_eq!(request.body, json!({"fontSize":20}));
                        respond(&mut stream, 200, &json!({"preferences":{"fontSize":20}}));
                        return;
                    }
                    assert_eq!(request.body, json!({"fontSize":18}));
                    preferences_saved = true;
                    saved.send(()).unwrap();
                    json!({"preferences":{"fontSize":18}})
                }
                ("POST", path) if path.starts_with("/api/bots/main/files/attach?") => {
                    attached.send(()).unwrap();
                    let released = released.take().unwrap();
                    let finished = attachment_finished.clone();
                    thread::spawn(move || {
                        released.recv_timeout(Duration::from_secs(5)).unwrap();
                        finished.store(true, Ordering::Release);
                        respond(
                            &mut stream,
                            200,
                            &json!({"id":"attached","bot_id":"main","status":"draft",
                                "filename":"note.txt","size_bytes":1}),
                        );
                    });
                    continue;
                }
                ("POST", "/api/desktop-setup/retire") => {
                    assert_eq!(request.csrf.as_deref(), Some("local-token"));
                    assert!(preferences_saved, "retired before saving preferences");
                    assert!(
                        attachment_finished.load(Ordering::Acquire),
                        "retired before the attachment finished"
                    );
                    assert!(!attempted);
                    attempted = true;
                    // The release is withdrawn while the retirement result is unknown.
                    if full_install {
                        fixture_control.want_install(false);
                        fixture_commands.send(Command::Wake).unwrap();
                    } else {
                        fixture_control.withdraw_backend();
                    }
                    drop(stream);
                    continue;
                }
                ("POST", "/api/desktop-setup/retire?status_only=true") => {
                    assert!(attempted);
                    assert_eq!(request.csrf.as_deref(), Some("local-token"));
                    if retired {
                        respond(&mut stream, 200, &json!({"retired":true}));
                        return;
                    }
                    // The first request did not take effect. A new preference queued
                    // before the status reply still has a live backend to write to.
                    fixture_commands
                        .send(Command::Preferences {
                            session: connected_session
                                .recv_timeout(Duration::from_secs(5))
                                .unwrap(),
                            value: json!({"fontSize":20,"drafts":{"main":"later"}}),
                        })
                        .unwrap();
                    json!({"retired":false})
                }
                _ => json!({}),
            };
            respond(&mut stream, 200, &response);
        }
    });

    let session = tw.connect("main");
    connected.send(session).unwrap();

    for size in [16, 18] {
        tw.send_prefs(session, json!({"fontSize":size,"drafts":{"main":"unsent"}}));
    }
    tw.commands
        .send(Command::Attachment(Action::AttachWorkspaceFile {
            scope: crate::model::AttachmentScope {
                session,
                bot: "main".into(),
                thread: None,
                key: "main".into(),
            },
            key: "note".into(),
            path: "note.txt".into(),
            size: 1,
        }))
        .unwrap();
    if full_install {
        tw.control.want_install(true);
    } else {
        tw.control.offer_backend(candidate);
    }
    attaching.recv_timeout(Duration::from_secs(5)).unwrap();
    saving.recv_timeout(Duration::from_secs(5)).unwrap();
    release.send(()).unwrap();
    tw.wait_for("uploaded", |e| {
        matches!(e, Event::Uploaded { reply: Ok(_), .. })
    });
    fixture.join().unwrap();
    if retired && full_install {
        wait_until(5, "no recovery for the retired session", || {
            tw.control.take_install_retired().is_some_and(|c| {
                assert_eq!(c, (session, false));
                true
            })
        });
        tw.send_prefs(
            session,
            json!({"fontSize":18,"drafts":{"main":"before recovery"}}),
        );
        tw.commands
            .send(Command::RestartAfterInstall(session))
            .unwrap();
    } else {
        assert_eq!(tw.control.take_install_retired(), None);
    }

    if retired {
        wait_until(
            5,
            "the retired child did not restart",
            || matches!(tw.owner.server.state(), BackendState::Ready(new) if new != session),
        );
    } else {
        assert_eq!(tw.owner.server.state(), BackendState::Ready(session));
    }
    assert!(
        tw.owner.server.take_refused().is_none(),
        "withdrawn candidate was started"
    );
    let prefs = Preferences::load(Some(profile.path())).unwrap();
    assert_eq!(
        prefs.navigation(&pref_scope("account", "mac"))["drafts"]["main"],
        match (retired, full_install) {
            (true, true) => "before recovery",
            (true, false) => "unsent",
            (false, _) => "later",
        },
    );
    // Close the fixture listener so any startup session read returns promptly.
    tw.quit(false, true);
}

#[test]
fn a_ready_update_closes_the_backend_for_the_install_without_restarting_it() {
    ready_install(false, false);
}

#[test]
fn a_lost_install_reply_can_still_confirm_a_wanted_install() {
    ready_install(true, false);
}

#[test]
fn a_backend_closed_for_an_install_reopens_when_the_window_leaves_its_account() {
    ready_install(false, true);
}

fn ready_install(lose_reply: bool, leave: bool) {
    let (tw, listener) = TestWorker::launch();
    tw.control.want_install(true);
    let fixture = thread::spawn(move || {
        let mut attempted = false;
        loop {
            let mut stream = accept(&listener);
            let request = request(&mut stream);
            let response = match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/api/desktop-setup/session") => json!({"csrf_token":"local-token"}),
                ("POST", "/api/desktop-setup/retire") => {
                    assert_eq!(request.csrf.as_deref(), Some("local-token"));
                    assert!(!attempted, "a status probe must not retire again");
                    if lose_reply {
                        attempted = true;
                        drop(stream);
                        continue;
                    }
                    respond(&mut stream, 200, &json!({"retired":true}));
                    return;
                }
                ("POST", "/api/desktop-setup/retire?status_only=true") => {
                    assert!(attempted);
                    assert_eq!(request.csrf.as_deref(), Some("local-token"));
                    respond(&mut stream, 200, &json!({"retired":true}));
                    return;
                }
                _ => json!({}),
            };
            respond(&mut stream, 200, &response);
        }
    });
    fixture.join().unwrap();
    let session = tw.owner.api.session().unwrap();
    wait_until(5, "the install was not signalled", || {
        tw.control.take_install_retired() == Some((session, true))
    });
    // The new app replaces it: no restart into a backend that takes no work.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(tw.owner.server.state(), BackendState::Ready(session));
    if leave {
        // No install comes from the account's next worker: the backend takes work again.
        let server = tw.owner.server.clone();
        tw.quit(true, false);
        assert_ne!(server.state(), BackendState::Ready(session));
        return;
    }
    tw.quit(false, true);
}

/// A read that times out on return from the background must not leave the next reads
/// without a token: the phone gateway refuses those as a changed session.
#[test]
fn a_switched_conversations_receipts_precede_the_list_and_retry_on_reconnection() {
    let mut owner = Owner::new();
    let listener = owner.listener.try_clone().unwrap();
    let fixture = thread::spawn(move || {
        let mut main_attempt = 0;
        let mut read_draft = false;
        for _ in 0..19 {
            let mut stream = accept(&listener);
            let req = request(&mut stream);
            let (status, value) = match req.path.as_str() {
                "/api/bots/b/read" => {
                    assert_eq!(req.method, "POST");
                    if req.body == json!({"tab":"draft","cursor":15}) {
                        read_draft = true;
                        (200, json!({"ok":true}))
                    } else {
                        assert_eq!(req.body, json!({"tab":"","cursor":8}));
                        main_attempt += 1;
                        match main_attempt {
                            1 => (503, json!({"error":"busy"})),
                            2 => (403, json!({"error":"token changed"})),
                            _ => {
                                assert_eq!(req.csrf.as_deref(), Some("new-test-token"));
                                (200, json!({"ok":true}))
                            }
                        }
                    }
                }
                "/api/bootstrap" => (
                    200,
                    json!({
                        "csrf_token": if main_attempt < 2 { "test-token" } else { "new-test-token" }
                    }),
                ),
                "/api/bots" => {
                    assert!(read_draft);
                    (200, json!({"bots":[{"id":"b","unread":main_attempt < 3}]}))
                }
                "/api/bot-groups" | "/api/islands" | "/api/desktop/preferences" => (200, json!({})),
                other => panic!("unexpected request {other}"),
            };
            respond(&mut stream, status, &value);
        }
    });
    let main = ("b".to_string(), String::new());
    let draft = ("b".to_string(), "draft".to_string());
    let mut pending = HashMap::from([(main.clone(), 8), (draft.clone(), 15)]);
    let pool = WorkerPool::with_limit("rune-test-poll-", 2);
    let fanout = Arc::new(WorkerPool::with_limit("rune-test-fanout-", 4));
    for expected in [Some(&draft), None, Some(&main)] {
        let poll = ListPoll::start_selective(
            &pool,
            &fanout,
            &owner.api,
            Instant::now(),
            None,
            false,
            pending.clone(),
            ListDomains::all(),
            ListEtags::default(),
            None,
            0,
            Weak::new(),
        );
        let reply = poll.reply.recv_timeout(Duration::from_secs(5)).unwrap();
        let ListField::Updated(bots, _) = reply.lists.ok().unwrap().bots else {
            panic!("the Bot list was read");
        };
        owner.api.csrf = reply.csrf;
        assert_eq!(bots[0]["unread"], expected != Some(&main));
        if let Some(key) = expected {
            assert_eq!(reply.finished_reads.get(key), pending.get(key));
        }
        assert_eq!(reply.finished_reads.len(), usize::from(expected.is_some()));
        pending.retain(|key, cursor| reply.finished_reads.get(key) != Some(cursor));
    }
    assert!(pending.is_empty());
    fixture.join().unwrap();
}

#[test]
fn a_failed_bootstrap_keeps_the_session_token_for_the_next_reads() {
    let mut owner = Owner::new();
    let fixture = scripted(
        &owner,
        vec![
            (500, json!({"error": "asleep"})),
            (200, json!({"bots": []})),
        ],
    );
    assert!(owner.api.connect().is_err());
    owner.api.get("/bots").unwrap();
    let requests = fixture.join().unwrap();
    assert_eq!(requests[1].csrf.as_deref(), Some("fixture-csrf-token"));
}

#[test]
fn only_a_settings_read_that_keeps_failing_is_shown_and_only_once() {
    let mut failures = 0;
    let shown: Vec<bool> = (0..6)
        .map(|_| preference_failure_shown(&mut failures))
        .collect();
    assert_eq!(shown, [false, false, true, false, false, false]);
}

/// Only this computer saying it holds no GenmuID session sends the owner back to sign-in;
/// an account still there, or a backend that errs, is a connection problem.
#[test]
fn only_a_backend_without_a_genmu_session_counts_as_signed_out() {
    let owner = Owner::new();
    let replies = scripted(
        &owner,
        vec![
            (200, json!({"configured":true,"account":null})),
            (200, json!({"configured":true,"account":{"genmu_id":"me"}})),
            (502, json!({"error":"远程连接暂时不可用"})),
            (200, json!({"configured":false})),
            // A team sign-in has no Genmu account and is still signed in.
            (
                200,
                json!({"configured":true,"account":null,"team":{"company":"gen12345678","user":"tanaka","name":"田中","admin":false}}),
            ),
        ],
    );
    assert!(signed_out(&owner.api));
    assert!(!signed_out(&owner.api));
    assert!(!signed_out(&owner.api));
    assert!(!signed_out(&owner.api));
    assert!(!signed_out(&owner.api));
    let seen = replies.join().unwrap();
    assert!(
        seen.iter()
            .all(|r| r.method == "GET" && r.path == "/api/genmu")
    );
}

#[test]
fn a_microsoft_sign_in_is_asked_about_without_its_mailbox_looking_busy() {
    use crate::mail_operations::{MailState, MailStatus, Mailbox, MicrosoftWait};
    const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";
    let owner = Owner::new();
    crate::mail_operations::connected(owner.api.clone());
    let mut mail = MailState {
        session: owner.api.session(),
        current: Some("mail-1".into()),
        ..Default::default()
    };
    mail.boxes.insert(
        "mail-1".into(),
        Mailbox {
            status: Some(MailStatus::default()),
            ..Default::default()
        },
    );
    mail.microsoft = Some(MicrosoftWait {
        scope: mail.scope().unwrap(),
        url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
            .parse()
            .unwrap(),
        state: ATTEMPT.into(),
        address: "owner@outlook.example".into(),
        next: Instant::now(),
    });
    let asked = scripted(
        &owner,
        vec![
            (200, json!({"pending":true})),
            (200, json!({"islands":[{"id":"mail-1","kind":"mail"}]})),
            // Signed in: the mailbox reads itself again.
            (200, json!({"address":null})),
        ],
    );
    let mut tx = rune::Tx::default();
    let mut settle = |mail: &mut MailState| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while mail.in_flight.is_some() || mail.busy {
            assert!(Instant::now() < deadline, "the mail request did not finish");
            crate::mail_operations::poll(mail, &mut tx);
            thread::sleep(Duration::from_millis(5));
        }
    };
    crate::mail_operations::poll(&mut mail, &mut rune::Tx::default());
    assert!(mail.in_flight.is_some(), "a due sign-in is asked about");
    assert!(!mail.busy && !mail.busy_for("mail-1"));
    settle(&mut mail);
    assert!(mail.microsoft.is_some(), "still out in the browser");
    crate::mail_operations::poll(&mut mail, &mut rune::Tx::default());
    assert!(
        mail.in_flight.is_none(),
        "and not asked again before its turn"
    );

    mail.microsoft.as_mut().unwrap().next = Instant::now();
    crate::mail_operations::poll(&mut mail, &mut rune::Tx::default());
    assert!(mail.in_flight.is_some() && !mail.busy);
    settle(&mut mail);
    assert!(mail.microsoft.is_none(), "back signed in");
    let requests = asked.join().unwrap();
    let paths: Vec<_> = requests
        .iter()
        .map(|request| (request.method.as_str(), request.path.as_str()))
        .collect();
    let wait = format!("/api/mail/mail-1/microsoft/wait/{ATTEMPT}");
    assert_eq!(
        paths,
        [
            ("POST", wait.as_str()),
            ("POST", wait.as_str()),
            ("GET", "/api/mail/mail-1/status")
        ]
    );
}

#[test]
fn startup_mail_cache_survives_first_poll_and_stays_scoped_to_owner_and_primary() {
    let owner = Owner::new();
    let session = owner.api.session().unwrap();
    let cache = json!({"mail-1": {
        "status": {"address":"owner@example.invalid", "bot":null, "folders":null},
        "folders": [{"name":"INBOX", "label":"Inbox", "role":"inbox"}],
        "pages": {"INBOX\0All\0": {"messages":[{"id":"cached", "subject":"Cached mail"}], "more":false}}
    }});
    for (next_owner, next_primary) in [("account-b", "primary-a"), ("account-a", "primary-b")] {
        let (mut state, commands, events) = super::super::tests::connected();
        let refresh = scripted(
            &owner,
            mail_refresh_replies(
                &cache["mail-1"]["status"],
                &cache["mail-1"]["folders"],
                "fresh",
            ),
        );
        // Match the real worker's startup event order, in the same controller poll.
        send_session_events(
            &events,
            Some(owner.api.clone()),
            session,
            pref_scope("account-a", "primary-a"),
            "primary-a",
            json!({"mailCache": cache, "dockColumns":[["mail-1"]]}),
            true,
            Some(vec![json!({"id":"mail-1", "name":"Mail", "kind":"mail"})]),
        );
        poll_state(&mut state);
        assert_eq!(state.mail.session, Some(session));
        assert!(crate::view::island_dock::is_shown(&state, "mail-1"));
        let mailbox = &state.mail.boxes["mail-1"];
        assert_eq!(
            mailbox.status.as_ref().unwrap().address.as_deref(),
            Some("owner@example.invalid")
        );
        assert_eq!(mailbox.folders[0].name, "INBOX");
        assert_eq!(mailbox.pages["INBOX\0All\0"].list[0].id, "cached");
        let saved = next_saved_prefs(&commands, None);
        assert_eq!(saved["mailCache"], state.mail.export_cache());
        assert!(saved["mailCache"].get("mail-1").is_some());
        assert!(
            state.mail.in_flight.is_some(),
            "the restored visible mailbox must refresh"
        );
        let requests = refresh.join().unwrap();
        assert_eq!(requests[0].path, "/api/mail/mail-1/status");
        wait_until(3, "cached mailbox did not finish refreshing", || {
            poll_state(&mut state);
            state.mail.in_flight.is_none()
        });
        assert!(!state.mail.boxes["mail-1"].needs_refresh);
        assert_eq!(
            state.mail.boxes["mail-1"].pages["INBOX\0All\0"].list[0].id,
            "fresh"
        );
        commands.try_iter().for_each(drop);

        send_session_events(
            &events,
            Some(owner.api.clone()),
            session,
            pref_scope(next_owner, next_primary),
            next_primary,
            json!({}),
            true,
            None,
        );
        poll_state(&mut state);
        assert!(state.mail.boxes.is_empty());
        assert_eq!(next_saved_prefs(&commands, None)["mailCache"], json!({}));
    }
}

#[test]
fn same_scope_reconnect_refreshes_two_loaded_mailboxes_in_the_new_session() {
    use crate::mail_operations::{Letter, MailAction};
    let owner = Owner::new();
    while owner.server.state() != BackendState::Ready(7) {
        owner.server.advance_session().unwrap();
    }
    let old_api = Api::new(owner.api.port, owner.server.clone(), Some(7));
    let scope = pref_scope("account-a", "primary-a");
    let (mut state, commands, events) = super::super::tests::connected();
    state.backend_session = Some(7);
    let bridge = state.bridge.as_mut().unwrap();
    bridge.session = Some(7);
    bridge.workbench = Some(WorkbenchConnection {
        scope: scope.clone(),
        connection: "primary-a".into(),
    });
    bridge.preferences_loaded = true;
    let cache: serde_json::Map<String, Value> = ["mail-1", "mail-2"].into_iter().map(|id| (id.into(), json!({
        "status":{"address":format!("{id}@example.invalid"),"bot":null,"folders":null},
        "folders":[{"name":"INBOX","label":"Inbox","role":"inbox"}],
        "pages":{"INBOX\0All\0":{"messages":[{"id":format!("cached-{id}")}],"more":false}}
    }))).collect();
    state.mail.session = Some(7);
    state.mail.restore_cache(&Value::Object(cache.clone()));
    for id in ["mail-1", "mail-2"] {
        let b = state.mail.boxes.get_mut(id).unwrap();
        b.needs_refresh = false;
        b.letter = Some(Letter {
            id: "old-letter".into(),
            ..Default::default()
        });
        b.selected.insert("old-selection".into());
        b.selecting = true;
    }
    state.mail.activate(Some("mail-1".into()));
    state.islands = ["mail-1", "mail-2"]
        .into_iter()
        .map(|id| json!({"id":id,"name":id,"kind":"mail"}))
        .collect();
    let columns = json!([["mail-1", "mail-2"]]);
    state.island_dock.layout = crate::view::island_dock::Layout::restore(&columns);
    assert!(crate::view::island_dock::is_shown(&state, "mail-1"));
    assert!(crate::view::island_dock::is_shown(&state, "mail-2"));
    let cached = state.mail.export_cache();
    let revisions = [
        state.mail.boxes["mail-1"].revision,
        state.mail.boxes["mail-2"].revision,
    ];
    let old_scope = state.mail.scope().unwrap();
    state.mail.enqueue(MailAction::ReadStatus(old_scope));
    state.mail.in_flight = Some(crate::mail_operations::InFlight::new(
        19,
        Some("mail-1".into()),
        None,
    ));

    assert_eq!(owner.server.advance_session(), Some(8));
    assert!(!old_api.is_current());
    for ev in [
        Event::Onboarding(SetupResponse::Opening),
        Event::SessionReset,
        Event::Status {
            ready: false,
            message: "Reconnecting".into(),
        },
    ] {
        events.send(ev).unwrap();
    }
    poll_state(&mut state);
    assert!(
        state.onboarding.active()
            && state.mail.in_flight.is_none()
            && state.mail.actions.is_empty()
    );
    assert_eq!(state.mail.export_cache(), cached);

    let new_api = Api::new(owner.api.port, owner.server.clone(), Some(8));
    let replies = ["mail-1", "mail-2"]
        .into_iter()
        .flat_map(|id| {
            mail_refresh_replies(
                &cache[id]["status"],
                &cache[id]["folders"],
                &format!("fresh-{id}"),
            )
        })
        .collect();
    let refresh = scripted(&owner, replies);
    events
        .send(Event::Onboarding(SetupResponse::Finished(Ok(()))))
        .unwrap();
    send_session_events(
        &events,
        Some(new_api),
        8,
        scope,
        "primary-a",
        json!({"mailCache":cached,"dockColumns":columns}),
        false,
        Some(state.islands.clone()),
    );
    poll_state(&mut state);
    assert_eq!(
        (
            state.mail.session,
            state
                .mail
                .in_flight
                .as_ref()
                .and_then(|job| job.owner.as_deref()),
        ),
        (Some(8), Some("mail-1"))
    );
    assert_eq!(state.mail.export_cache(), cached);
    assert!(
        matches!(state.mail.actions.front(), Some(MailAction::Refresh { scope, .. }) if scope.session == 8 && scope.island == "mail-2")
    );
    for (i, id) in ["mail-1", "mail-2"].into_iter().enumerate() {
        let b = &state.mail.boxes[id];
        assert!(b.needs_refresh && b.letter.is_none() && b.selected.is_empty() && !b.selecting);
        assert_eq!(b.revision, revisions[i] + 1);
    }
    assert_eq!(next_saved_prefs(&commands, Some(8))["mailCache"], cached);
    wait_until(
        5,
        "both reconnected mailboxes must finish refreshing",
        || {
            poll_state(&mut state);
            !state.mail.busy
        },
    );
    let requests = refresh.join().unwrap();
    assert_eq!(requests.len(), 10);
    assert!(requests.iter().all(|r| r.method == "GET"));
    assert_eq!(
        (requests[0].path.as_str(), requests[5].path.as_str()),
        ("/api/mail/mail-1/status", "/api/mail/mail-2/status")
    );
    for id in ["mail-1", "mail-2"] {
        assert!(!state.mail.boxes[id].needs_refresh);
        assert_eq!(
            state.mail.boxes[id].pages["INBOX\0All\0"].list[0].id,
            format!("fresh-{id}")
        );
    }
}

#[test]
fn immediate_quit_flushes_the_last_sidebar_change_to_the_same_workbench() {
    let owner = Owner::new();
    let session = owner.api.session().unwrap();
    let api = owner.api.clone();
    let backend = owner.server.clone();
    let prefs = Preferences::load(Some(owner._home.path())).unwrap();
    let server = scripted(
        &owner,
        vec![(200, json!({"preferences":{"dockColumns":[]}}))],
    );
    let mut bridge = super::super::spawn(
        None,
        move |receive, _, control, emit| {
            let (mut worker, _) = super::etag_tests::test_worker();
            control.install(backend.clone()).unwrap();
            worker.backend = backend;
            worker.control = control;
            worker.api = Some(api);
            worker.prefs = prefs;
            worker.receive = receive;
            worker.workbench = Some(WorkbenchConnection {
                scope: pref_scope("account", "primary"),
                connection: "fixture".into(),
            });
            worker.shared_snapshot = Some(json!({"dockColumns":[["bots"]]}));
            emit(Event::Connected(session));
            // Hold the last edit in the queue until the UI requests Quit.
            wait_until(3, "waiting for Quit", || worker.control.is_quitting());
            worker.shutdown();
        },
        || {},
    )
    .unwrap();
    bridge.events.recv_timeout(Duration::from_secs(3)).unwrap();
    bridge.preferences_loaded = true;
    bridge.control.flush_wait = Some(Duration::from_secs(30));
    bridge
        .commands
        .send(Command::Preferences {
            session,
            value: json!({"dockColumns":[],"drafts":{"alpha":"unsent"}}),
        })
        .unwrap();
    drop(bridge);
    let calls = server.join().unwrap();
    assert_eq!(calls[0].method, "PATCH");
    assert_eq!(calls[0].path, "/api/desktop/preferences");
    assert_eq!(calls[0].body, json!({"dockColumns":[]}));
    let saved = Preferences::load(Some(owner._home.path())).unwrap();
    assert_eq!(
        saved.navigation(&pref_scope("account", "primary"))["drafts"]["alpha"],
        "unsent"
    );
}

#[test]
fn what_was_typed_without_the_server_is_on_this_device_before_the_app_ends() {
    let home = tempfile::tempdir().unwrap();
    let scope = pref_scope("account", "primary");
    let mut prefs = Preferences::load(Some(home.path())).unwrap();
    let before = json!({"selected":"beta","drafts":{"alpha":"old"}});
    prefs.save_snapshot(&scope, &before).unwrap();
    let mut bridge = super::super::spawn(
        None,
        move |receive, _, control, emit| {
            let (mut worker, _) = super::etag_tests::test_worker();
            worker.control = control;
            worker.prefs = prefs;
            worker.receive = receive;
            emit(Event::SessionReset);
            wait_until(3, "waiting for Quit", || worker.control.is_quitting());
            worker.shutdown();
        },
        || {},
    )
    .unwrap();
    bridge.events.recv_timeout(Duration::from_secs(3)).unwrap();
    bridge.workbench = Some(WorkbenchConnection {
        scope: scope.clone(),
        connection: "primary".into(),
    });
    let state = crate::model::State {
        bridge: Some(bridge),
        selected: Some("alpha".into()),
        composer: rune::TextEdit::new("typed offline"),
        ..Default::default()
    };
    super::super::flush_preferences(&state);
    drop(state);
    let saved = Preferences::load(Some(home.path())).unwrap();
    let saved = saved.navigation(&scope);
    assert_eq!(saved["drafts"]["alpha"], "typed offline");
    assert_eq!(saved["selected"], "beta");
}

#[test]
fn quitting_saves_what_is_typed_into_a_spreadsheet() {
    // Taken by the server, or refused.
    quit_with_cells(200, &["on its way"]);
    quit_with_cells(409, &["on its way", "set", "typed"]);
}

/// `status` answers the save made as the app quits; `kept` is on this device afterwards.
fn quit_with_cells(status: u16, kept: &[&str]) {
    let owner = Owner::new();
    let session = owner.api.session().unwrap();
    let api = owner.api.clone();
    let backend = owner.server.clone();
    let prefs = Preferences::load(Some(owner._home.path())).unwrap();
    let server = scripted(
        &owner,
        vec![
            (status, json!({"path":"a.csv","version":"v2"})),
            (200, json!({"preferences":{}})),
        ],
    );
    let (quit, quitting) = mpsc::channel();
    let mut bridge = super::super::spawn(
        None,
        move |receive, _, control, emit| {
            let (mut worker, _) = super::etag_tests::test_worker();
            control.install(backend.clone()).unwrap();
            worker.backend = backend;
            worker.control = control;
            worker.api = Some(api);
            worker.prefs = prefs;
            worker.receive = receive;
            worker.workbench = Some(WorkbenchConnection {
                scope: pref_scope("account", "primary"),
                connection: "fixture".into(),
            });
            worker.shared_snapshot = Some(json!({"dockColumns":[["bots"]]}));
            emit(Event::Connected(session));
            quitting.recv().unwrap();
            worker.shutdown();
        },
        || {},
    )
    .unwrap();
    bridge.events.recv_timeout(Duration::from_secs(3)).unwrap();
    bridge.preferences_loaded = true;
    bridge.session = Some(session);
    let mut state = crate::model::State {
        bridge: Some(bridge),
        ..Default::default()
    };
    crate::view::space::sheet::typing_for_test(&mut state, session, "mine/a.csv");
    super::super::flush_preferences(&state);
    // The app is not closed yet, which would give a busy machine half a second for all of it.
    quit.send(()).unwrap();
    let calls = server.join().unwrap();
    assert_eq!(calls[0].path, "/api/space/sheet?base=v1");
    assert_eq!(calls[1].path, "/api/desktop/preferences");
    let cells: Vec<_> = calls[0].body["edits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cell| (&cell["row"], &cell["col"], &cell["value"]))
        .collect();
    assert_eq!(
        json!(cells),
        json!([[0, 1, "set"], [1, 0, "typed"]]),
        "the one set before is on its way already"
    );
    drop(state);
    let saved = Preferences::load(Some(owner._home.path())).unwrap();
    let saved = saved.navigation(&pref_scope("account", "primary"));
    let cells = saved["unsent"]["sheets"]["mine/a.csv"]["cells"].as_array();
    let left: Vec<_> = cells.unwrap().iter().map(|cell| &cell["value"]).collect();
    assert_eq!(json!(left), json!(kept), "{status}");
}

#[test]
fn quit_saves_drafts_locally_once_the_backend_is_stopping() {
    let owner = Owner::new();
    let scope = pref_scope("account-a", "primary");
    let session = owner.api.session().unwrap();
    owner.server.quit();
    assert!(!owner.api.is_current());
    let mut ctx = PrefsCtx::new(owner.api.clone(), json!({}));
    ctx.quit(
        session,
        &scope,
        json!({"selected":"alpha","drafts":{"alpha":"typed"},"theme":"dark"}),
    )
    .unwrap();
    let saved = fs::read(ctx.file()).unwrap();
    assert_eq!(ctx.reload().navigation(&scope)["drafts"]["alpha"], "typed");
    ctx.quit(
        session + 1,
        &scope,
        json!({"selected":"alpha","drafts":{"alpha":"late"}}),
    )
    .unwrap();
    assert_eq!(fs::read(ctx.file()).unwrap(), saved);
}

/// The workbench chosen instead may never open, and the one that was left is opened again.
#[test]
fn a_workbench_that_was_left_keeps_what_was_typed_there() {
    use crate::controller::tests::{Change, connected};
    let (mut state, commands, events) = connected();
    let open = |session| {
        let preferences = Event::Preferences {
            session,
            scope: pref_scope("account", "mac"),
            connection: "mac".into(),
            value: json!({"drafts": {"alpha": "half a message"}}),
        };
        for event in [Event::Connected(session), preferences] {
            events.send(event).unwrap();
        }
    };
    open(1);
    poll_state(&mut state);
    let (mut worker, told) = super::etag_tests::test_worker();
    worker.run_ext_mutation(1, 1, Arc::new(Change(true)));
    told.try_iter()
        .for_each(|event| events.send(event).unwrap());
    poll_state(&mut state);
    assert!(state.drafts.is_empty());

    // The app quits before another one is open.
    commands.try_iter().for_each(drop);
    super::super::flush_preferences(&state);
    assert!(commands.try_recv().is_err());

    open(2);
    poll_state(&mut state);
    assert_eq!(state.drafts["alpha"], "half a message");
}

#[test]
fn account_switch_persists_only_the_new_scopes_drafts_and_rejects_old_session_saves() {
    let owner = Owner::new();
    let scope_a = pref_scope("account-a", "primary");
    let scope_b = pref_scope("account-b", "primary");
    let (mut state, commands, events) = super::super::tests::connected();
    let session_a = owner.api.session().unwrap();
    send_session_events(
        &events,
        None,
        session_a,
        scope_a.clone(),
        "primary",
        json!({"selected":"alpha", "drafts":{"alpha":"A private chat"}, "mailDrafts":{
            "mail-1": crate::mail_operations::DraftData { text:"A private mail".into(), ..Default::default() }
        }}),
        false,
        None,
    );
    poll_state(&mut state);
    let snapshot_a = next_saved_prefs(&commands, None);
    let mut ctx = PrefsCtx::new(
        owner.api.clone(),
        genmubot_client_core::workbench_preferences(&snapshot_a),
    );
    ctx.save(session_a, &scope_a, snapshot_a.clone()).unwrap();
    let loaded = ctx.reload();
    assert_eq!(
        loaded.navigation(&scope_a)["mailDrafts"]["mail-1"]["text"],
        "A private mail"
    );
    assert_eq!(loaded.navigation(&scope_b), json!({}));

    let api_b = owner.api.renew_session().unwrap();
    let session_b = api_b.session().unwrap();
    send_session_events(
        &events,
        None,
        session_b,
        scope_b.clone(),
        "primary",
        loaded.navigation(&scope_b),
        true,
        None,
    );
    poll_state(&mut state);
    let snapshot_b = next_saved_prefs(&commands, Some(session_b));
    ctx.shared = genmubot_client_core::workbench_preferences(&snapshot_b);
    ctx.baseline = None;
    ctx.api = Some(api_b);
    ctx.save(session_b, &scope_b, snapshot_b).unwrap();
    let before_late_save = fs::read(ctx.file()).unwrap();
    assert!(ctx.save(session_a, &scope_b, snapshot_a).is_err());
    assert_eq!(fs::read(ctx.file()).unwrap(), before_late_save);
    let reloaded = ctx.reload();
    assert_eq!(reloaded.navigation(&scope_b)["mailDrafts"], json!({}));
    assert_eq!(reloaded.navigation(&scope_b)["drafts"], json!({}));
    assert!(
        !String::from_utf8(before_late_save)
            .unwrap()
            .contains("A private")
    );
    assert!(
        owner.listener.accept().is_err(),
        "navigation saves must remain local"
    );
}

#[test]
fn complete_ui_snapshot_saves_scoped_navigation_and_only_patches_the_primary_delta() {
    let owner = Owner::new();
    let scope = pref_scope("account", "mac");
    let mut state = crate::model::State {
        selected: Some("bot".into()),
        composer: rune::TextEdit::new("unsent"),
        ..Default::default()
    };
    state.repositories.chosen = vec!["personal/first".into()];
    let initial = super::super::saved(&state);
    let session = owner.api.session().unwrap();
    let saved_fields = json!({
        "language":"zh","fontSize":16,"composerHeight":240,"projectUpdateRepos":["personal/first"]
    });
    let script = scripted(
        &owner,
        vec![
            (
                200,
                json!({"preferences":{"projectUpdateRepos":["personal/first"]}}),
            ),
            (200, json!({"preferences":saved_fields})),
        ],
    );
    let mut ctx = PrefsCtx::new(owner.api.clone(), owner.api.desktop_preferences().unwrap());
    ctx.save(session, &scope, initial).unwrap();
    assert!(
        owner.listener.accept().is_err(),
        "hydration uploaded defaults"
    );
    state.font_size = 16.0;
    state.composer_height = Some(240.0);
    ctx.save(session, &scope, super::super::saved(&state))
        .unwrap();
    ctx.save(session, &scope, super::super::saved(&state))
        .unwrap();
    let requests = script.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("GET", "/api/desktop/preferences")
    );
    assert_eq!(
        (requests[1].method.as_str(), requests[1].path.as_str()),
        ("PATCH", "/api/desktop/preferences")
    );
    assert_eq!(
        requests[1].body,
        json!({"fontSize":16.0,"composerHeight":240.0})
    );
    assert_eq!(ctx.shared["projectUpdateRepos"], json!(["personal/first"]));
    assert_eq!(ctx.prefs.navigation(&scope)["drafts"]["bot"], "unsent");
    assert!(ctx.prefs.navigation(&scope)["fontSize"].is_null());
    assert!(ctx.prefs.navigation(&scope).get("composerHeight").is_none());
    let local = fs::read_to_string(ctx.file()).unwrap();
    for shared in [
        "language",
        "fontSize",
        "composerHeight",
        "projectUpdateRepos",
        "teamProjectUpdateRepos",
    ] {
        assert!(!local.contains(shared));
    }
}

/// The primary's own test takes exactly this file, so neither side can rename a setting or change
/// its values alone.
#[test]
fn every_setting_reaches_the_primary_as_its_own_test_takes_it() {
    let owner = Owner::new();
    let session = owner.api.session().unwrap();
    let scope = pref_scope("owner", "mac");
    let sent: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/workbench-preferences.json"
    ))
    .unwrap();
    let mut state = crate::model::State::default();
    super::super::apply_shared_preferences(&mut state, &sent);
    let mut ctx = PrefsCtx::new(owner.api.clone(), json!({"colourTheme":"teal"}));
    ctx.baseline = Some(json!({}));
    let script = scripted(
        &owner,
        vec![
            (200, json!({"preferences":{}})),
            (200, json!({"preferences":{}})),
        ],
    );
    ctx.save(session, &scope, super::super::saved(&state))
        .unwrap();
    // As `bottom`, 72 would come back as the room of the bar that used to sit there.
    state.island_dock.panel.bottom = 72.0;
    ctx.save(session, &scope, super::super::saved(&state))
        .unwrap();
    let requests = script.join().unwrap();
    assert!(
        genmubot_client_core::workbench_preference_equal(&requests[0].body, &sent),
        "{}",
        requests[0].body
    );
    let panel = json!({"left":10.0,"right":300.0,"top":12.0,"bottom":71.99});
    assert_eq!(requests[1].body, json!({"dockPanel":panel}));
    assert_eq!(
        crate::view::island_dock::PanelBox::restore(&panel).bottom,
        71.99
    );
}

#[test]
fn a_panel_saved_under_the_old_name_is_not_news_on_every_poll() {
    for (stored, gap) in [(40.0, 40.0), (71.99, 71.99), (72.0, 10.0)] {
        let remote = json!({"dockPanel":{"left":10,"right":300,"top":12,"bottom":stored}});
        let mut state = crate::model::State::default();
        super::super::apply_shared_preferences(&mut state, &remote);
        assert_eq!(state.island_dock.panel.bottom, gap);
        let shown = genmubot_client_core::workbench_preferences(&super::super::saved(&state));
        assert!(sync_preferences(1, remote, &mut json!({}), Some(&shown)).is_none());
    }
}

#[test]
fn first_frame_theme_edits_reach_the_primary_but_legacy_servers_keep_their_keys() {
    for supported in [true, false] {
        let owner = Owner::new();
        let session = owner.api.session().unwrap();
        let scope = pref_scope("owner", "mac");
        let reply = |id: &str| {
            let mut response = json!({"preferences":{"glassTint":40.0}});
            if supported {
                response["colourTheme"] = json!(id);
            }
            response
        };
        let mut responses = vec![(200, reply("teal"))];
        if supported {
            responses.push((200, reply("ocean")));
        }
        let script = scripted(&owner, responses);
        let mut ctx = PrefsCtx::new(owner.api.clone(), owner.api.desktop_preferences().unwrap());
        let mut state = crate::model::State {
            glass_tint: 75.0,
            ..Default::default()
        };
        // Restore the primary before the first save, just as an untouched slider does.
        let mut restored = ctx.shared.clone();
        restored["colourTheme"] = json!("ocean");
        super::super::apply_preferences(&mut state, session, restored);
        assert_eq!(state.glass_tint, 40.0);
        let mut pending = None;
        stage_preferences(
            &mut pending,
            &mut ctx.baseline,
            &ctx.shared,
            session,
            super::super::saved(&state),
            Instant::now(),
        );
        let (_, value, _) = pending.unwrap();
        ctx.save(session, &scope, value).unwrap();
        let requests = script.join().unwrap();
        if supported {
            assert_eq!(requests[1].body, json!({"colourTheme":"ocean"}));
            assert_eq!(ctx.shared["colourTheme"], "ocean");
        } else {
            assert!(owner.listener.accept().is_err());
        }
        assert_eq!(ctx.reload().local_colour_theme(&scope), Some("ocean"));
    }
}

#[test]
fn first_frame_carries_only_the_edited_appearance_values_to_the_primary() {
    let owner = Owner::new();
    let session = owner.api.session().unwrap();
    let scope = pref_scope("owner", "mac");
    let mut ctx = PrefsCtx::new(owner.api.clone(), json!({"colourTheme":"pine"}));
    let state = crate::model::State {
        glass_mode: "solid".into(),
        colour_theme: "pine".into(),
        glass_tint: 65.0,
        theme_mode: "light".into(),
        ..Default::default()
    };
    let mut pending = None;
    stage_preferences(
        &mut pending,
        &mut ctx.baseline,
        &ctx.shared,
        session,
        super::super::saved(&state),
        Instant::now(),
    );
    let (_, value, _) = pending.unwrap();
    let expected = json!({"glassMode":"solid","glassTint":65.0,"themeMode":"light"});
    assert_eq!(
        genmubot_client_core::workbench_preference_delta(ctx.baseline.as_ref(), &value),
        expected
    );
    let script = scripted(
        &owner,
        vec![(200, json!({"preferences":expected,"colourTheme":"pine"}))],
    );
    ctx.save(session, &scope, value).unwrap();
    assert_eq!(script.join().unwrap()[0].body, expected);
}

#[test]
fn a_glass_edit_never_sends_the_cached_theme() {
    let owner = Owner::new();
    let session = owner.api.session().unwrap();
    let scope = pref_scope("owner", "mac");
    let mut state = crate::model::State {
        colour_theme: "olive".into(),
        ..Default::default()
    };
    let mut ctx = PrefsCtx::new(
        owner.api.clone(),
        genmubot_client_core::workbench_preferences(&super::super::saved(&state)),
    );
    // Another device has changed the theme since this frame was loaded.
    let reply = json!({"preferences":{"glassTint":65.0},"colourTheme":"mulberry"});
    let script = scripted(&owner, vec![(200, reply)]);
    state.glass_tint = 65.0;
    let mut pending = None;
    stage_preferences(
        &mut pending,
        &mut ctx.baseline,
        &ctx.shared,
        session,
        super::super::saved(&state),
        Instant::now(),
    );
    let (_, value, _) = pending.unwrap();
    ctx.save(session, &scope, value).unwrap();
    let requests = script.join().unwrap();
    assert_eq!(requests[0].body, json!({"glassTint":65.0}));
    assert_eq!(ctx.shared["colourTheme"], "mulberry");
}

#[test]
fn an_edit_inside_the_first_debounce_window_is_sent_to_the_primary() {
    let owner = Owner::new();
    let scope = pref_scope("account", "mac");
    let mut state = crate::model::State::default();
    let initial = super::super::saved(&state);
    let mut ctx = PrefsCtx::new(
        owner.api.clone(),
        genmubot_client_core::workbench_preferences(&initial),
    );
    let mut pending = None;
    let now = Instant::now();
    let session = owner.api.session().unwrap();
    stage_preferences(
        &mut pending,
        &mut ctx.baseline,
        &ctx.shared,
        session,
        initial,
        now,
    );
    state.font_size = 18.0;
    stage_preferences(
        &mut pending,
        &mut ctx.baseline,
        &ctx.shared,
        session,
        super::super::saved(&state),
        now + Duration::from_millis(50),
    );
    let script = scripted(
        &owner,
        vec![(200, json!({"preferences":{"language":"zh","fontSize":18}}))],
    );
    let (session, value, _) = pending.take().unwrap();
    ctx.save(session, &scope, value).unwrap();
    let requests = script.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].body, json!({"fontSize":18.0}));
}

#[test]
fn a_later_primary_poll_uses_real_http_and_its_ui_ack_does_not_echo_a_patch() {
    let owner = Owner::new();
    let scope = pref_scope("account", "mac");
    let mut state = crate::model::State::default();
    let initial = super::super::saved(&state);
    let base = genmubot_client_core::workbench_preferences(&initial);
    let mut ctx = PrefsCtx::new(owner.api.clone(), base.clone());
    ctx.baseline = Some(base);
    let script = scripted(
        &owner,
        vec![(200, json!({"preferences":{"language":"zh","fontSize":17}}))],
    );
    let session = owner.api.session().unwrap();
    let event = sync_preferences(
        session,
        owner.api.desktop_preferences().unwrap(),
        &mut ctx.shared,
        ctx.baseline.as_ref(),
    )
    .unwrap();
    match event {
        Event::SharedPreferences {
            session: got,
            expected,
            value,
        } => {
            assert_eq!(got, session);
            assert_eq!(expected["fontSize"], 14.0);
            assert_eq!(value["fontSize"], 17);
        }
        _ => panic!("expected primary preferences"),
    }
    let requests = script.join().unwrap();
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("GET", "/api/desktop/preferences")
    );
    state.font_size = 17.0;
    ctx.save(session, &scope, super::super::saved(&state))
        .unwrap();
    assert!(
        owner.listener.accept().is_err(),
        "remote preferences were echoed back as local edits"
    );
}

fn model_switch_gates_send_on_the_real_http_path(
    path: &str,
    tab: Option<&str>,
    choices: &[(Action, Value)],
    tuning: Option<(Action, Value)>,
) {
    let owner = Owner::new();
    let listener = owner.listener.try_clone().unwrap();
    let timeout = Duration::from_secs(3);
    let (arrived, received) = mpsc::channel();
    let (respond_to_request, responses) = mpsc::channel::<(u16, Value)>();
    let (finished, completions) = mpsc::channel();
    let operations = choices.len() + usize::from(tuning.is_some()) + 2;
    let http = thread::spawn(move || {
        for _ in 0..operations {
            let mut stream = accept(&listener);
            arrived.send(request(&mut stream)).unwrap();
            let (status, body) = responses.recv_timeout(timeout).unwrap();
            respond(&mut stream, status, &body);
        }
    });
    let (mut state, commands, events) = crate::controller::tests::connected();
    let session = owner.api.session().unwrap();
    state.backend_session = Some(session);
    state.bridge.as_mut().unwrap().session = Some(session);
    state.thread = tab.map(str::to_owned);
    state.bots = vec![json!({"id":"alpha","provider":"codex","model":"original"})];
    let company = matches!(choices[0].0, Action::ChooseCompanyModel { .. });
    if company {
        state.company_conversation_model = json!({
            "bot":"alpha","thread":tab,"provider":"codex","vendor":"openai","model":"original",
            "available":true,"overridden":true,
        });
    }
    let draft_key = state.draft_key();
    state.attachment_ready.insert(draft_key);
    state.composer = rune::TextEdit::new("message after model");
    let api = owner.api.clone();
    let worker = thread::spawn(move || {
        let mut completed = 0;
        while completed < operations {
            let (operation, reply) = match commands.recv_timeout(timeout).unwrap() {
                Command::Mutation {
                    operation,
                    session: expected,
                    action,
                    ..
                } => {
                    assert_eq!(expected, session);
                    assert!(matches!(
                        &action,
                        Action::ChooseModel { .. }
                            | Action::ChooseTabModel { .. }
                            | Action::ChooseCompanyModel { .. }
                    ));
                    let reply = mutate_bot(&api, action, Some("alpha"));
                    if company && let Ok(model) = &reply {
                        let saved = model.clone();
                        events
                            .send(Event::Ui(UiApply::state(move |s| {
                                super::super::apply_company_model_saved(s, session, saved)
                            })))
                            .unwrap();
                    }
                    (operation, reply.map(|_| ()))
                }
                Command::Send {
                    operation,
                    session: expected,
                    bot,
                    key,
                    sent,
                    attachment_ids,
                    snapshot,
                    body,
                    ..
                } => {
                    assert_eq!(expected, session);
                    let reply = api.post(&format!("/bots/{}/messages", encode(&bot)), body);
                    if reply.is_ok() {
                        events
                            .send(Event::Sent {
                                task_id: None,
                                key,
                                sent,
                                attachment_ids,
                                snapshot: Box::new(snapshot),
                            })
                            .unwrap();
                    }
                    (operation, reply.map(|_| ()))
                }
                Command::Preferences { .. } => continue,
                // Another model has another context: its figures are read again.
                Command::Action(Action::Scoped { action, .. })
                    if matches!(*action, Action::ReadPanel(_)) =>
                {
                    continue;
                }
                _ => panic!("unexpected command in model/send fixture"),
            };
            events.send(Event::Finished { operation, reply }).unwrap();
            finished.send(()).unwrap();
            completed += 1;
        }
    });
    let finish = |state: &mut crate::model::State, status: u16, body: Value| {
        respond_to_request.send((status, body)).unwrap();
        completions.recv_timeout(timeout).unwrap();
        poll_state(state);
    };
    let check_request = |method: &str, expected_path: &str| {
        let found = received.recv_timeout(timeout).unwrap();
        assert_eq!(
            (
                found.method.as_str(),
                found.path.as_str(),
                found.csrf.as_deref()
            ),
            (method, expected_path, Some("fixture-csrf-token"))
        );
        found.body
    };
    let try_send_while_blocked = |state: &mut crate::model::State| {
        state.queue_send();
        poll_state(state);
        assert!(!state.busy, "a refused send must not reserve the send slot");
        assert_eq!(state.composer.text, "message after model");
    };
    let accepted = |body: &Value| {
        if company {
            json!({
                "bot":"alpha","thread":tab,"provider":"codex","vendor":body["model"]["vendor"],
                "model":body["model"]["model"],"available":true,"overridden":true,
            })
        } else {
            json!({"id":"alpha"})
        }
    };

    state.dispatch(choices[0].0.clone());
    poll_state(&mut state);
    assert_eq!(check_request("PATCH", path), choices[0].1);
    for (action, _) in &choices[1..] {
        state.dispatch(action.clone());
    }
    try_send_while_blocked(&mut state);
    finish(&mut state, 200, accepted(&choices[0].1));
    for (_, body) in &choices[1..choices.len() - 1] {
        assert_eq!(&check_request("PATCH", path), body);
        try_send_while_blocked(&mut state);
        finish(&mut state, 200, accepted(body));
    }
    let (latest, expected) = choices.last().unwrap();
    assert_eq!(&check_request("PATCH", path), expected);
    try_send_while_blocked(&mut state);
    if let Some((action, _)) = &tuning {
        state.dispatch(action.clone());
        poll_state(&mut state);
    }
    finish(
        &mut state,
        400,
        json!({"error":"fixture model unavailable"}),
    );
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("fixture model unavailable"))
    );
    if let Some((_, body)) = &tuning {
        assert_eq!(&check_request("PATCH", path), body);
        finish(&mut state, 200, accepted(body));
    }
    assert!(matches!(
        state.conversation_model_status(),
        Some(crate::model::ModelChangeStatus::Failed)
    ));
    try_send_while_blocked(&mut state);
    assert!(received.try_recv().is_err());

    state.dispatch(latest.clone());
    poll_state(&mut state);
    assert_eq!(&check_request("PATCH", path), expected);
    finish(&mut state, 200, accepted(expected));
    assert!(state.conversation_model_status().is_none());
    if company {
        assert_eq!(
            state.company_conversation_model["model"],
            expected["model"]["model"]
        );
    }
    assert_eq!(state.composer.text, "message after model");
    assert!(
        received.try_recv().is_err(),
        "sending still requires confirmation"
    );
    state.queue_send();
    poll_state(&mut state);
    let sent = check_request("POST", "/api/bots/alpha/messages");
    assert_eq!(
        (&sent["content"], sent["thread"].as_str()),
        (&json!("message after model"), tab)
    );
    assert!(sent["request_id"].as_str().is_some_and(|id| !id.is_empty()));
    finish(&mut state, 200, json!({"id":"message"}));
    worker.join().unwrap();
    http.join().unwrap();
    assert!(
        !state.busy
            && state.composer.text.is_empty()
            && state.bridge.as_ref().unwrap().pending_operations.is_empty()
    );
}

#[test]
fn slow_personal_model_changes_preserve_the_draft_until_the_latest_succeeds() {
    let choices = [
        json!({"model":"next","vendor":null,"effort":null,"speed":null}),
        json!({"effort":"high"}),
        json!({"speed":"fast"}),
        json!({"model":"latest","vendor":null,"effort":null,"speed":null}),
    ]
    .map(|body| {
        (
            Action::ChooseModel {
                id: "alpha".into(),
                body: body.clone(),
            },
            body,
        )
    });
    let tuning = json!({"effort":"low"});
    model_switch_gates_send_on_the_real_http_path(
        "/api/bots/alpha",
        None,
        &choices,
        Some((
            Action::ChooseModel {
                id: "alpha".into(),
                body: tuning.clone(),
            },
            tuning,
        )),
    );
}

#[test]
fn slow_company_model_changes_preserve_the_same_tab_draft_until_the_latest_succeeds() {
    let choices = ["first", "second"].map(|model| {
        let body = json!({"thread":"tab-a","model":{"vendor":"openai","model":model}});
        (
            Action::ChooseCompanyModel {
                id: "alpha".into(),
                body: body.clone(),
            },
            body,
        )
    });
    model_switch_gates_send_on_the_real_http_path(
        "/api/bots/alpha/model-choice",
        Some("tab-a"),
        &choices,
        None,
    );
}

#[test]
fn the_busy_model_action_cannot_forward_profile_permissions_or_arbitrary_fields() {
    let owner = Owner::new();
    for body in [
        json!({}),
        json!({"access":"full"}),
        json!({"model":"next","confirm_full":true}),
        json!({"provider":"unknown"}),
        json!({"effort":7}),
        json!({"model":"next","fast":true}),
    ] {
        assert!(choose_model(&owner.api, "alpha", body).is_err());
    }
    assert_no_request(&owner);
}

fn draft(id: &str) -> Value {
    json!({"id":id,"bot_id":"alpha","filename":format!("{id}.txt"),"size_bytes":4,"status":"draft","thread":"tab"})
}

#[test]
fn closing_saved_and_unsent_tabs_deletes_their_drafts_and_retains_sent_files() {
    for saved in [false, true] {
        let owner = Owner::new();
        let mut sent = draft("sent");
        sent["status"] = json!("sent");
        let mut replies = Vec::new();
        if saved {
            replies.push((200, json!({"closed":"tab"})));
        }
        replies.extend([
            (200, json!({"attachments":[draft("a"), draft("b"), sent]})),
            (200, json!({"deleted":true,"id":"a"})),
            (200, json!({"deleted":true,"id":"b"})),
        ]);
        let http = scripted(&owner, replies);
        let chat = Chat {
            body: json!({"threads":if saved { vec![json!({"id":"tab"})] } else { vec![] }}),
            ..Default::default()
        };
        let mut removed = Vec::new();
        close_tab(&owner, saved, Some("alpha"), &chat, |id, r| {
            removed.push((id, r));
        })
        .unwrap();
        assert_eq!(
            removed
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(removed.iter().all(|(_, reply)| reply.is_ok()));
        let requests = http.join().unwrap();
        let offset = usize::from(saved);
        if saved {
            assert_eq!(
                (requests[0].method.as_str(), requests[0].path.as_str()),
                ("DELETE", "/api/bots/alpha/threads/tab")
            );
        }
        assert_eq!(
            (
                requests[offset].method.as_str(),
                requests[offset].path.as_str()
            ),
            ("GET", "/api/bots/alpha/attachments?status=draft&thread=tab")
        );
        assert_eq!(
            (
                requests[offset + 1].method.as_str(),
                requests[offset + 1].path.as_str()
            ),
            ("DELETE", "/api/bots/alpha/attachments/a")
        );
        assert_eq!(
            (
                requests[offset + 2].method.as_str(),
                requests[offset + 2].path.as_str()
            ),
            ("DELETE", "/api/bots/alpha/attachments/b")
        );
        assert!(
            requests
                .iter()
                .filter(|found| found.method == "DELETE")
                .all(|found| found.csrf.as_deref() == Some("fixture-csrf-token"))
        );
    }
}

#[test]
fn failed_tab_draft_cleanup_preserves_the_tab_and_only_acknowledges_completed_deletions() {
    let owner = Owner::new();
    let http = scripted(
        &owner,
        vec![
            (200, json!({"attachments":[draft("a"), draft("b")]})),
            (200, json!({"deleted":true,"id":"a"})),
            (503, json!({"error":"fixture deletion unavailable"})),
        ],
    );
    let chat = Chat {
        body: json!({"threads":[]}),
        ..Default::default()
    };
    let mut removed = Vec::new();
    let error = close_tab(&owner, false, Some("alpha"), &chat, |id, r| {
        removed.push((id, r));
    })
    .unwrap_err();
    assert!(error.contains("对话仍保留"));
    assert_eq!(removed[0].0, "a");
    assert!(removed[0].1.is_ok());
    assert_eq!(removed[1].0, "b");
    assert!(removed[1].1.is_err());
    let requests = http.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        !requests
            .iter()
            .any(|found| found.path.contains("/threads/"))
    );
    assert_no_request(&owner);
}

#[test]
fn an_unconfirmed_or_stale_tab_does_not_delete_any_drafts() {
    let owner = Owner::new();
    let chat = Chat {
        body: json!({"threads":[{"id":"tab"}]}),
        ..Default::default()
    };
    assert!(
        close_tab(&owner, false, Some("alpha"), &chat, |_, _| {
            panic!("must not remove drafts before confirmation")
        })
        .is_err()
    );
    assert!(
        close_tab(&owner, true, Some("beta"), &chat, |_, _| {
            panic!("must not remove another chat's drafts")
        })
        .is_err()
    );
    assert!(
        close_named(&owner, false, &chat).is_err(),
        "unconfirmed, only the tab still open closes"
    );
    assert_no_request(&owner);
}

/// The tab `close_tab` closes, asked for while another tab is the one open.
fn close_named(owner: &Owner, confirmed: bool, chat: &Chat) -> Result<(), String> {
    let target = crate::composition::Conversation::new("alpha", Some("tab"));
    let (bot, open) = (Some("alpha"), Some("other"));
    close_thread(&owner.api, &target, confirmed, bot, open, chat, |_, _| {
        panic!("no drafts to remove")
    })
}

/// Confirmations stay bound to the named conversation when the selected tab changes.
#[test]
fn a_confirmed_close_names_its_own_tab_whichever_is_open() {
    let owner = Owner::new();
    let chat = Chat {
        body: json!({"threads":[{"id":"tab"}]}),
        ..Default::default()
    };
    let http = scripted(
        &owner,
        vec![
            (200, json!({"closed":"tab"})),
            (200, json!({"attachments":[]})),
        ],
    );
    close_named(&owner, true, &chat).unwrap();
    let requests = http.join().unwrap();
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("DELETE", "/api/bots/alpha/threads/tab")
    );
    assert_eq!(
        (requests[1].method.as_str(), requests[1].path.as_str()),
        ("GET", "/api/bots/alpha/attachments?status=draft&thread=tab")
    );
}

#[test]
fn a_busy_background_thread_conflict_preserves_its_draft_attachments() {
    let owner = Owner::new();
    let chat = Chat {
        body: json!({"threads":[{"id":"tab"}]}),
        ..Default::default()
    };
    let http = scripted(
        &owner,
        vec![(409, json!({"error":"请等这段对话的回复结束"}))],
    );
    let error = close_named(&owner, true, &chat).unwrap_err();
    assert!(error.contains("请等这段对话的回复结束"), "{error}");
    let requests = http.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("DELETE", "/api/bots/alpha/threads/tab")
    );
    assert_no_request(&owner);
}

#[test]
fn read_onboarding_session_notifies_when_primary_moved() {
    let owner = Owner::new();
    let port = owner.listener.local_addr().unwrap().port();
    let session = owner.api.session().unwrap();
    let http = scripted(
        &owner,
        vec![
            (
                200,
                json!({"csrf_token":"local-token","moved_to":"New Mac"}),
            ),
            (200, json!({"csrf_token":"local-token"})),
        ],
    );
    let mut notified = Vec::new();
    let (client, reply) = read_onboarding_session_with(port, &owner.server, session, |to| {
        notified.push(to.to_owned());
    });
    assert!(client.is_some());
    assert_eq!(reply.unwrap()["moved_to"], "New Mac");
    assert_eq!(notified, vec!["New Mac"]);

    let (client, reply) = read_onboarding_session_with(port, &owner.server, session, |to| {
        notified.push(to.to_owned());
    });
    assert!(client.is_some());
    assert!(reply.is_ok());
    assert_eq!(notified, vec!["New Mac"]);
    let requests = http.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|found| found.path == "/api/desktop-setup/session")
    );
}

#[test]
fn desktop_reports_its_connection_and_restores_only_the_authenticated_workbench_draft() {
    let team = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let connection = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let draft = json!({"main":"kept draft"});
    for (saved_workbench, user, should_restore) in [
        ("tanaka", Some("tanaka"), true),
        ("sato", Some("sato"), true),
        ("sato", Some("tanaka"), false),
        ("tanaka", Some("sato"), false),
        (connection, Some("tanaka"), false), // legacy scope, even on the same NAS
        (connection, None, true),            // personal primary
    ] {
        let account = if user.is_some() {
            format!("team:{team}/tanaka")
        } else {
            "gen12345678".into()
        };
        let team_info = user.map(|user| json!({"company":team,"user":user}));
        let owner = Owner::new();
        let mut prefs = Preferences::load(Some(owner._home.path())).unwrap();
        prefs
            .save_snapshot(
                &PreferenceScope {
                    owner: account.clone(),
                    primary: if saved_workbench == connection {
                        connection.into()
                    } else {
                        format!("team:{team}/{saved_workbench}")
                    },
                },
                &json!({"drafts":draft}),
            )
            .unwrap();
        let fixture = scripted(
            &owner,
            vec![
                (200, json!({"csrf_token":"local-token"})),
                (
                    200,
                    json!({"csrf_token":"primary-token","owner":account,"primary":connection,
                    "team":team_info}),
                ),
                (200, json!({"preferences":{}})),
                (200, json!({"bots":[{"id":"main"}]})),
            ],
        );
        let tw = TestWorker::start_hook(owner, prefs, |event, control, backend| {
            if matches!(event, Event::Preferences { .. }) {
                control.release();
                backend.quit();
            }
        });
        let Event::Onboarding(SetupResponse::Session(Some(session), Ok(_), _)) =
            tw.wait_for("onboarding", |e| {
                matches!(
                    e,
                    Event::Onboarding(SetupResponse::Session(Some(_), Ok(_), _))
                )
            })
        else {
            unreachable!()
        };
        tw.commands
            .send(Command::Onboarding(SetupRequest::Complete {
                session,
                bot: "main".into(),
                preserve_navigation: true,
            }))
            .unwrap();
        let Event::Preferences {
            scope,
            connection: actual_connection,
            value,
            ..
        } = tw.wait_for("preferences", |e| matches!(e, Event::Preferences { .. }))
        else {
            unreachable!()
        };
        tw.worker.join().unwrap();
        assert_eq!(scope.owner, account);
        assert_eq!(actual_connection, connection);
        assert_eq!(
            scope.primary,
            user.map_or_else(|| connection.into(), |user| format!("team:{team}/{user}"))
        );
        if should_restore {
            assert_eq!(value["drafts"], draft);
        } else {
            assert!(value.get("drafts").is_none());
        }
        assert_eq!(
            fixture
                .join()
                .unwrap()
                .iter()
                .map(|req| req.path.as_str())
                .collect::<Vec<_>>(),
            [
                "/api/desktop-setup/session",
                "/api/desktop-setup/bootstrap",
                "/api/desktop/preferences",
                "/api/bots"
            ]
        );
    }
}

#[test]
fn a_damaged_preferences_file_does_not_stop_the_sign_in_worker() {
    let owner = Owner::new();
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join(".genmubot/app/desktop.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let damaged = b"{ an incomplete saved draft";
    std::fs::write(&path, damaged).unwrap();
    let fixture = scripted(
        &owner,
        vec![(200, json!({"csrf_token":"local-token","configured":true}))],
    );
    let backend = owner.server.clone();
    let port = owner.listener.local_addr().unwrap().port();
    let profile_path = profile.path().to_owned();
    let (commands, receive) = mpsc::channel();
    let commands = Arc::new(commands);
    let wake = Arc::downgrade(&commands);
    let (emit, events) = mpsc::channel();
    let worker = thread::spawn(move || {
        let emit = Mutex::new(emit);
        let emit: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(move |event| {
            let _ = emit.lock().unwrap().send(event);
        });
        run(
            profile_path,
            port,
            backend,
            crate::hooks::default_hooks(),
            receive,
            wake,
            super::super::lifecycle::Control::default(),
            emit,
        );
    });
    assert!(matches!(
        events.recv_timeout(Duration::from_secs(5)).unwrap(),
        Event::ReadError(_)
    ));
    loop {
        if let Event::Onboarding(SetupResponse::Session(_, result, _)) =
            events.recv_timeout(Duration::from_secs(5)).unwrap()
        {
            assert_eq!(result.unwrap()["configured"], true);
            break;
        }
    }
    commands.send(Command::Quit).unwrap();
    worker.join().unwrap();
    assert_eq!(
        fixture.join().unwrap()[0].path,
        "/api/desktop-setup/session"
    );
    assert_eq!(std::fs::read(path).unwrap(), damaged);
}

#[test]
fn sync_waiter_fetches_only_changed_domain_and_wakes_immediately() {
    use std::sync::{Mutex, atomic::AtomicUsize};

    let (tw, listener) = TestWorker::launch();
    let (wait_stream_tx, wait_stream_rx) = mpsc::channel::<std::net::TcpStream>();
    let paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let record_paths = paths.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let chat_version = Arc::new(AtomicUsize::new(1));
    let server_chat_version = chat_version.clone();
    let bots_version = Arc::new(AtomicUsize::new(1));
    let server_bots_version = bots_version.clone();
    let fixture = thread::spawn(move || {
        let mut wait_calls = 0usize;
        listener.set_nonblocking(true).unwrap();
        while !server_stop.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            if stream.peek(&mut [0]).unwrap_or(0) == 0 {
                continue;
            }
            let req = request(&mut stream);
            if req.path.starts_with("/api/sync/wait") {
                wait_calls += 1;
                if wait_calls == 1 {
                    respond(
                        &mut stream,
                        200,
                        &json!({"changed":false,"boot":1,"bots":1,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":1}),
                    );
                } else {
                    // Hold the long-poll stream on a channel so the server keeps serving chat/list requests.
                    let _ = wait_stream_tx.send(stream);
                }
                continue;
            }
            record_paths.lock().unwrap().push(req.path.clone());
            let response = if let Some(v) = setup_reply(&req.path, "workbench", None) {
                v
            } else {
                match req.path.as_str() {
                    "/api/bots" => {
                        let name = if server_bots_version.load(Ordering::SeqCst) == 1 {
                            "Alpha"
                        } else {
                            "Alpha Updated"
                        };
                        json!({"bots":[{"id":"alpha","name":name}]})
                    }
                    "/api/bot-groups" => json!({"groups":[]}),
                    "/api/islands" => json!({"islands":[]}),
                    "/api/desktop/preferences" => json!({"preferences":{}}),
                    p if p.starts_with("/api/bots/alpha/chat?") => {
                        if server_chat_version.load(Ordering::SeqCst) == 1 {
                            json!({"entries":[{"id":1,"kind":"user_message","content":"hi"}],"next_cursor":1})
                        } else {
                            json!({"entries":[{"id":2,"kind":"assistant_message","content":"hello"}],"next_cursor":2})
                        }
                    }
                    _ => json!({}),
                }
            };
            respond(&mut stream, 200, &response);
        }
    });

    let _session = tw.connect("alpha");
    let (mut saw_snapshot, mut saw_chat) = (false, false);
    while !(saw_snapshot && saw_chat) {
        let ev = tw.wait_for("initial snapshot and chat", |e| {
            matches!(e, Event::Snapshot { .. } | Event::ChatPrepared { .. })
        });
        match ev {
            Event::Snapshot { .. } => saw_snapshot = true,
            Event::ChatPrepared { bot, prepared, .. }
                if bot == "alpha" && prepared.next_cursor == 1 =>
            {
                saw_chat = true;
            }
            _ => {}
        }
    }
    // Wait until SyncWaiter has completed its initial handshake and parked on long-poll #2.
    let mut wait_stream_2 = wait_stream_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("sync waiter long-poll #2");
    paths.lock().unwrap().clear();

    // Bump ONLY `chat` revision: worker must wake immediately and fetch ONLY chat, 0 list endpoints.
    chat_version.store(2, Ordering::SeqCst);
    respond(
        &mut wait_stream_2,
        200,
        &json!({"changed":true,"boot":1,"bots":1,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":2}),
    );
    tw.wait_for("push chat update", |e| {
        matches!(e, Event::ChatPrepared { bot, prepared, .. }
            if bot == "alpha" && prepared.next_cursor == 2)
    });
    {
        let seen = paths.lock().unwrap();
        assert!(
            seen.iter().any(|p| p.starts_with("/api/bots/alpha/chat?")),
            "expected chat fetch, saw {seen:?}"
        );
        assert!(
            !seen.iter().any(|p| matches!(
                p.as_str(),
                "/api/bootstrap"
                    | "/api/bots"
                    | "/api/bot-groups"
                    | "/api/islands"
                    | "/api/desktop/preferences"
            )),
            "chat-only bump must not fetch list endpoints, saw {seen:?}"
        );
    }
    paths.lock().unwrap().clear();

    // Wait for SyncWaiter to re-arm long-poll #3, then bump ONLY `bots` revision!
    let mut wait_stream_3 = wait_stream_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("sync waiter long-poll #3");
    bots_version.store(2, Ordering::SeqCst);
    respond(
        &mut wait_stream_3,
        200,
        &json!({"changed":true,"boot":1,"bots":2,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":2}),
    );
    tw.wait_for("push bots update", |e| {
        matches!(e, Event::Snapshot { bots, .. }
            if bots.first().is_some_and(|b| b["name"] == "Alpha Updated"))
    });
    {
        let seen = paths.lock().unwrap();
        assert!(
            seen.iter().any(|p| p == "/api/bots"),
            "expected /api/bots fetch, saw {seen:?}"
        );
        for forbidden in [
            "/api/bootstrap",
            "/api/bot-groups",
            "/api/islands",
            "/api/desktop/preferences",
        ] {
            assert!(
                !seen.iter().any(|p| p == forbidden),
                "bots-only bump must not fetch {forbidden}, saw {seen:?}"
            );
        }
    }

    stop.store(true, Ordering::Release);
    drop(wait_stream_rx);
    tw.quit(false, false);
    fixture.join().unwrap();
}

#[test]
fn sync_waiter_falls_back_silently_on_404_and_stops_retrying() {
    use std::sync::atomic::AtomicUsize;

    let (tw, listener) = TestWorker::launch();
    let sync_wait_calls = Arc::new(AtomicUsize::new(0));
    let server_wait_calls = sync_wait_calls.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let bots_version = Arc::new(AtomicUsize::new(1));
    let server_bots_version = bots_version.clone();
    let fixture = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !server_stop.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            if stream.peek(&mut [0]).unwrap_or(0) == 0 {
                continue;
            }
            let req = request(&mut stream);
            if req.path.starts_with("/api/sync/wait") {
                server_wait_calls.fetch_add(1, Ordering::SeqCst);
                respond(&mut stream, 404, &json!({"error":"not found"}));
                continue;
            }
            let response = if let Some(v) = setup_reply(&req.path, "workbench", None) {
                v
            } else {
                match req.path.as_str() {
                    "/api/bots" => {
                        let v = server_bots_version.load(Ordering::SeqCst);
                        json!({"bots":[{"id":"alpha","name":format!("Alpha {v}")}]})
                    }
                    "/api/bot-groups" => json!({"groups":[]}),
                    "/api/islands" => json!({"islands":[]}),
                    "/api/desktop/preferences" => json!({"preferences":{}}),
                    p if p.starts_with("/api/bots/alpha/chat?") => {
                        json!({"entries":[{"id":1}],"next_cursor":1})
                    }
                    _ => json!({}),
                }
            };
            respond(&mut stream, 200, &response);
        }
    });

    let session = tw.connect("alpha");
    tw.wait_for("initial snapshot", |e| matches!(e, Event::Snapshot { .. }));
    // Wait for the one-time /api/sync/wait probe to hit 404.
    let deadline = Instant::now() + Duration::from_secs(3);
    while sync_wait_calls.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(sync_wait_calls.load(Ordering::SeqCst), 1);

    // Trigger a refresh and verify normal polling still works without re-calling /api/sync/wait.
    bots_version.store(2, Ordering::SeqCst);
    tw.action(session, Action::Refresh);
    tw.wait_for("fallback snapshot", |e| {
        matches!(e, Event::Snapshot { bots, .. }
            if bots.first().is_some_and(|b| b["name"] == "Alpha 2"))
    });
    assert_eq!(
        sync_wait_calls.load(Ordering::SeqCst),
        1,
        "/api/sync/wait must not be retried after 404 in the same session"
    );

    stop.store(true, Ordering::Release);
    tw.quit(false, false);
    fixture.join().unwrap();
}

#[test]
fn live_chat_reply_is_not_dropped_when_sync_waiter_bumps_next_chat() {
    let (tw, listener) = TestWorker::launch();
    let (wait_stream_tx, wait_stream_rx) = mpsc::channel::<std::net::TcpStream>();
    let (chat_stream_tx, chat_stream_rx) = mpsc::channel::<(String, std::net::TcpStream)>();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let hold_chat = Arc::new(AtomicBool::new(false));
    let server_hold_chat = hold_chat.clone();
    let fixture = thread::spawn(move || {
        let mut wait_calls = 0usize;
        listener.set_nonblocking(true).unwrap();
        while !server_stop.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            if stream.peek(&mut [0]).unwrap_or(0) == 0 {
                continue;
            }
            let req = request(&mut stream);
            if req.path.starts_with("/api/sync/wait") {
                wait_calls += 1;
                if wait_calls == 1 {
                    respond(
                        &mut stream,
                        200,
                        &json!({"changed":false,"boot":1,"bots":1,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":1}),
                    );
                } else {
                    let _ = wait_stream_tx.send(stream);
                }
                continue;
            }
            if req.path.starts_with("/api/bots/alpha/chat?")
                && server_hold_chat.load(Ordering::SeqCst)
            {
                let _ = chat_stream_tx.send((req.path, stream));
                continue;
            }
            let response = if let Some(v) = setup_reply(&req.path, "workbench", None) {
                v
            } else {
                match req.path.as_str() {
                    "/api/bots" => json!({"bots":[{"id":"alpha","name":"Alpha"}]}),
                    "/api/bot-groups" => json!({"groups":[]}),
                    "/api/islands" => json!({"islands":[]}),
                    "/api/desktop/preferences" => json!({"preferences":{}}),
                    p if p.starts_with("/api/bots/alpha/chat?") => {
                        json!({"entries":[{"id":1,"kind":"user_message","content":"hi"}],"next_cursor":1})
                    }
                    _ => json!({}),
                }
            };
            respond(&mut stream, 200, &response);
        }
    });

    let _session = tw.connect("alpha");
    let (mut saw_snapshot, mut saw_chat) = (false, false);
    while !(saw_snapshot && saw_chat) {
        let ev = tw.wait_for("initial snapshot and chat", |e| {
            matches!(e, Event::Snapshot { .. } | Event::ChatPrepared { .. })
        });
        match ev {
            Event::Snapshot { .. } => saw_snapshot = true,
            Event::ChatPrepared { bot, prepared, .. }
                if bot == "alpha" && prepared.next_cursor == 1 =>
            {
                saw_chat = true;
            }
            _ => {}
        }
    }
    let mut wait_stream_2 = wait_stream_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("sync waiter long-poll #2");
    hold_chat.store(true, Ordering::SeqCst);

    // Trigger live chat poll #1 (after=1) via SyncWaiter bump to chat=2.
    respond(
        &mut wait_stream_2,
        200,
        &json!({"changed":true,"boot":1,"bots":1,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":2}),
    );
    let (path1, mut chat_stream_1) = chat_stream_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first held live chat poll");
    assert!(
        path1.contains("after=1"),
        "expected first held chat poll after=1, got {path1}"
    );
    let mut wait_stream_3 = wait_stream_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("sync waiter long-poll #3");

    // While chat poll #1 is still in flight, bump chat=3 so poll_sync_wait updates next_chat.
    respond(
        &mut wait_stream_3,
        200,
        &json!({"changed":true,"boot":1,"bots":1,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":3}),
    );
    let _wait_stream_4 = wait_stream_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("sync waiter long-poll #4");
    thread::sleep(Duration::from_millis(50));

    // Complete held chat poll #1: reply must still be emitted and advance cursor to 2.
    respond(
        &mut chat_stream_1,
        200,
        &json!({"entries":[{"id":2,"kind":"assistant_message","content":"chunk-2"}],"next_cursor":2}),
    );
    tw.wait_for("in-flight live chat reply preserved", |e| {
        matches!(e, Event::ChatPrepared { bot, prepared, .. }
            if bot == "alpha" && prepared.next_cursor == 2)
    });

    // Follow-up poll must start immediately from the advanced cursor (after=2).
    let (path2, mut chat_stream_2) = chat_stream_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("follow-up live chat poll");
    assert!(
        path2.contains("after=2"),
        "follow-up poll must start from advanced cursor after=2, got {path2}"
    );
    respond(
        &mut chat_stream_2,
        200,
        &json!({"entries":[{"id":3,"kind":"assistant_message","content":"chunk-3"}],"next_cursor":3}),
    );
    tw.wait_for("follow-up live chat reply", |e| {
        matches!(e, Event::ChatPrepared { bot, prepared, .. }
            if bot == "alpha" && prepared.next_cursor == 3)
    });

    stop.store(true, Ordering::Release);
    drop(wait_stream_rx);
    drop(chat_stream_rx);
    tw.quit(false, false);
    fixture.join().unwrap();
}

#[test]
fn transient_poll_classification_and_signed_out_check_policy() {
    let transport_err = Refusal::from("连不上 Genmubot，请检查网络。".to_owned());
    let gateway_err = Refusal {
        said: "远程连接暂时不可用".into(),
        code: None,
        status: 502,
    };
    let auth_err = Refusal {
        said: "请先登录 GenmuID".into(),
        code: None,
        status: 401,
    };
    let coded_err = Refusal {
        said: "refused".into(),
        code: Some("workbench_refused".into()),
        status: 503,
    };

    assert!(is_transient_poll_error(transport_err.status, None));
    assert!(is_transient_poll_error(gateway_err.status, None));
    assert!(!is_transient_poll_error(auth_err.status, None));
    assert!(!is_transient_poll_error(
        coded_err.status,
        coded_err.code.as_deref()
    ));

    // 1st transient transport/gateway error skips synchronous GET /api/genmu.
    assert!(!should_check_signed_out(&transport_err, 0));
    assert!(!should_check_signed_out(&gateway_err, 0));
    // 2nd consecutive failure (prior_failures >= 1) and any 401/403 check signed_out.
    assert!(should_check_signed_out(&transport_err, 1));
    assert!(should_check_signed_out(&gateway_err, 1));
    assert!(should_check_signed_out(&auth_err, 0));
    assert!(should_check_signed_out(&coded_err, 0));
}

#[test]
fn transient_list_and_chat_blips_debounce_first_failure_and_surface_second() {
    use std::sync::atomic::AtomicUsize;

    let (tw, listener) = TestWorker::launch();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let bots_fail_remaining = Arc::new(AtomicUsize::new(0));
    let server_bots_fail = bots_fail_remaining.clone();
    let bots_calls = Arc::new(AtomicUsize::new(0));
    let server_bots_calls = bots_calls.clone();
    let chat_fail_remaining = Arc::new(AtomicUsize::new(0));
    let server_chat_fail = chat_fail_remaining.clone();
    let chat_calls = Arc::new(AtomicUsize::new(0));
    let server_chat_calls = chat_calls.clone();
    let genmu_calls = Arc::new(AtomicUsize::new(0));
    let server_genmu_calls = genmu_calls.clone();
    let fixture = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !server_stop.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            if stream.peek(&mut [0]).unwrap_or(0) == 0 {
                continue;
            }
            let req = request(&mut stream);
            if req.path.starts_with("/api/sync/wait") {
                respond(&mut stream, 404, &json!({"error":"not found"}));
                continue;
            }
            if req.path == "/api/genmu" {
                server_genmu_calls.fetch_add(1, Ordering::SeqCst);
                respond(
                    &mut stream,
                    200,
                    &json!({"configured":true,"account":{"genmu_id":"me"}}),
                );
                continue;
            }
            if let Some(v) = setup_reply(&req.path, "workbench", None) {
                respond(&mut stream, 200, &v);
                continue;
            }
            match req.path.as_str() {
                "/api/bots" => {
                    server_bots_calls.fetch_add(1, Ordering::SeqCst);
                    let left = server_bots_fail.load(Ordering::SeqCst);
                    if left > 0 {
                        server_bots_fail.store(left - 1, Ordering::SeqCst);
                        respond(&mut stream, 503, &json!({"error":"transient"}));
                    } else {
                        respond(
                            &mut stream,
                            200,
                            &json!({"bots":[{"id":"alpha","name":"Alpha"}]}),
                        );
                    }
                }
                "/api/bot-groups" => respond(&mut stream, 200, &json!({"groups":[]})),
                "/api/islands" => respond(&mut stream, 200, &json!({"islands":[]})),
                "/api/desktop/preferences" => respond(&mut stream, 200, &json!({"preferences":{}})),
                p if p.starts_with("/api/bots/alpha/chat?") => {
                    server_chat_calls.fetch_add(1, Ordering::SeqCst);
                    let left = server_chat_fail.load(Ordering::SeqCst);
                    if left > 0 {
                        server_chat_fail.store(left - 1, Ordering::SeqCst);
                        respond(&mut stream, 503, &json!({"error":"chat transient"}));
                    } else {
                        respond(
                            &mut stream,
                            200,
                            &json!({"entries":[{"id":1,"kind":"user_message","content":"hi"}],"next_cursor":1}),
                        );
                    }
                }
                _ => respond(&mut stream, 200, &json!({})),
            }
        }
    });

    let session = tw.connect("alpha");
    let (mut saw_snapshot, mut saw_chat) = (false, false);
    while !(saw_snapshot && saw_chat) {
        match tw.wait_for("initial snapshot and chat", |e| {
            matches!(e, Event::Snapshot { .. } | Event::ChatPrepared { .. })
        }) {
            Event::Snapshot { .. } => saw_snapshot = true,
            Event::ChatPrepared { .. } => saw_chat = true,
            _ => {}
        }
    }
    // Drain any initial queued events.
    while tw.events.try_recv().is_ok() {}
    let genmu_before = genmu_calls.load(Ordering::SeqCst);

    // 1st transient list blip: must NOT emit Status { ready: false } or call /api/genmu,
    // and must fast-retry (~800ms) and recover cleanly.
    let before_bots = bots_calls.load(Ordering::SeqCst);
    bots_fail_remaining.store(1, Ordering::SeqCst);
    tw.action(session, Action::Refresh);
    let deadline = Instant::now() + Duration::from_secs(4);
    while bots_calls.load(Ordering::SeqCst) < before_bots + 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        bots_calls.load(Ordering::SeqCst) >= before_bots + 2,
        "list poll must fast-retry after 1st transient blip"
    );
    assert_eq!(
        genmu_calls.load(Ordering::SeqCst),
        genmu_before,
        "1st transient list blip must skip synchronous /api/genmu check"
    );
    while let Ok(ev) = tw.events.try_recv() {
        assert!(
            !matches!(ev, Event::Status { ready: false, .. }),
            "1st transient list blip must not flip UI offline: {ev:?}"
        );
    }

    // 2nd consecutive transient list failure MUST surface Status { ready: false }.
    bots_fail_remaining.store(2, Ordering::SeqCst);
    tw.action(session, Action::Refresh);
    tw.wait_for("2nd consecutive list failure surfaces offline", |e| {
        matches!(e, Event::Status { ready: false, .. })
    });
    // Trigger immediate refresh to recover ready status without waiting for the 10s backoff.
    tw.action(session, Action::Refresh);
    tw.wait_for("list poll recovers ready status", |e| {
        matches!(e, Event::Status { ready: true, .. })
    });
    while tw.events.try_recv().is_ok() {}

    // 1st transient chat blip after chat loaded: must NOT emit ChatReadFailed.
    let before_chat = chat_calls.load(Ordering::SeqCst);
    chat_fail_remaining.store(1, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(4);
    while chat_calls.load(Ordering::SeqCst) < before_chat + 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        chat_calls.load(Ordering::SeqCst) >= before_chat + 2,
        "chat poll must fast-retry after 1st transient blip"
    );
    while let Ok(ev) = tw.events.try_recv() {
        assert!(
            !matches!(ev, Event::ChatReadFailed { .. }),
            "1st transient chat blip must not emit ChatReadFailed: {ev:?}"
        );
    }

    // 2 consecutive transient chat failures MUST emit ChatReadFailed.
    chat_fail_remaining.store(2, Ordering::SeqCst);
    tw.wait_for(
        "2nd consecutive chat failure surfaces ChatReadFailed",
        |e| matches!(e, Event::ChatReadFailed { .. }),
    );

    stop.store(true, Ordering::Release);
    tw.quit(false, false);
    fixture.join().unwrap();
}

#[test]
fn sync_waiter_tolerates_two_transient_errors_and_recovers_after_cooldown() {
    use std::sync::atomic::AtomicUsize;

    struct ResetCooldown;
    impl Drop for ResetCooldown {
        fn drop(&mut self) {
            TEST_SYNC_WAIT_RETRY_COOLDOWN_MS.store(0, Ordering::Relaxed);
        }
    }
    TEST_SYNC_WAIT_RETRY_COOLDOWN_MS.store(400, Ordering::Relaxed);
    let _reset = ResetCooldown;

    let (tw, listener) = TestWorker::launch();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let sync_calls = Arc::new(AtomicUsize::new(0));
    let server_sync_calls = sync_calls.clone();
    let bots_version = Arc::new(AtomicUsize::new(1));
    let server_bots_version = bots_version.clone();
    let fixture = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !server_stop.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            if stream.peek(&mut [0]).unwrap_or(0) == 0 {
                continue;
            }
            let req = request(&mut stream);
            if req.path.starts_with("/api/sync/wait") {
                let call = server_sync_calls.fetch_add(1, Ordering::SeqCst) + 1;
                match call {
                    1 => {
                        // Initial baseline handshake succeeds.
                        respond(
                            &mut stream,
                            200,
                            &json!({"changed":false,"boot":1,"bots":1,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":1}),
                        );
                    }
                    2..=4 => {
                        // 3 consecutive transient errors trigger fallback polling + cooldown.
                        respond(&mut stream, 502, &json!({"error":"relay blip"}));
                    }
                    _ => {
                        // Post-cooldown probe succeeds and announces bots=2!
                        server_bots_version.store(2, Ordering::SeqCst);
                        respond(
                            &mut stream,
                            200,
                            &json!({"changed":true,"boot":1,"bots":2,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":1}),
                        );
                    }
                }
                continue;
            }
            let response = if let Some(v) = setup_reply(&req.path, "workbench", None) {
                v
            } else {
                match req.path.as_str() {
                    "/api/bots" => {
                        let v = server_bots_version.load(Ordering::SeqCst);
                        json!({"bots":[{"id":"alpha","name":format!("Alpha {v}")}]})
                    }
                    "/api/bot-groups" => json!({"groups":[]}),
                    "/api/islands" => json!({"islands":[]}),
                    "/api/desktop/preferences" => json!({"preferences":{}}),
                    p if p.starts_with("/api/bots/alpha/chat?") => {
                        json!({"entries":[{"id":1}],"next_cursor":1})
                    }
                    _ => json!({}),
                }
            };
            respond(&mut stream, 200, &response);
        }
    });

    let _session = tw.connect("alpha");
    tw.wait_for("initial snapshot", |e| matches!(e, Event::Snapshot { .. }));
    // Wait for the 3 transient errors + cooldown retry to recover and push bots=2.
    tw.wait_for("recovered snapshot after sync_wait cooldown", |e| {
        matches!(e, Event::Snapshot { bots, .. }
            if bots.first().is_some_and(|b| b["name"] == "Alpha 2"))
    });
    assert!(
        sync_calls.load(Ordering::SeqCst) >= 5,
        "sync_wait must retry after 3 errors + cooldown, saw {} calls",
        sync_calls.load(Ordering::SeqCst)
    );

    stop.store(true, Ordering::Release);
    tw.quit(false, false);
    fixture.join().unwrap();
}

mod retry_classifier_properties {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn transient_poll_error_classifier_exhaustive_over_all_http_statuses() {
        for status in 0u16..=599 {
            let expected = matches!(status, 0 | 502 | 503 | 504);
            assert_eq!(
                is_transient_poll_error(status, None),
                expected,
                "status={status} code=None"
            );
            assert!(
                !is_transient_poll_error(status, Some("structured_error")),
                "coded error must never retry: status={status}"
            );
            assert!(
                !is_transient_poll_error(status, Some("")),
                "even empty Some(code) must never retry: status={status}"
            );
            if (400..=499).contains(&status) {
                assert!(
                    !is_transient_poll_error(status, None),
                    "4xx must never retry: status={status}"
                );
            }
        }
    }

    proptest! {
        #[test]
        fn transient_poll_error_classifier_only_retries_uncoded_gateway_and_transport_failures(
            status in 0u16..=599,
            code in prop::option::of("[a-zA-Z0-9_.-]{0,32}"),
            prior_failures in 0u32..=10,
            base_ms in 0u64..=60_000,
            f1 in 0u32..=64,
            f2 in 0u32..=64,
        ) {
            let transient = is_transient_poll_error(status, code.as_deref());
            prop_assert_eq!(
                transient,
                code.is_none() && matches!(status, 0 | 502 | 503 | 504)
            );

            let refusal = Refusal {
                said: "fixture refusal".into(),
                code,
                status,
            };
            let check_signed_out = should_check_signed_out(&refusal, prior_failures);
            // Only the very first transient transport/gateway error skips the extra signed-out
            // round-trip; auth, 4xx, coded errors, and repeated failures always check.
            prop_assert_eq!(check_signed_out, !(prior_failures == 0 && transient));

            // Reconnect/retry backoff is strictly bounded by 30s and monotonic in failure count.
            let (lo, hi) = if f1 <= f2 { (f1, f2) } else { (f2, f1) };
            let d_zero = backoff(base_ms, 0);
            let d_lo = backoff(base_ms, lo);
            let d_hi = backoff(base_ms, hi);
            prop_assert_eq!(d_zero, Duration::from_millis(base_ms.min(30_000)));
            prop_assert!(d_lo <= Duration::from_millis(30_000));
            prop_assert!(d_hi <= Duration::from_millis(30_000));
            prop_assert!(d_lo <= d_hi, "backoff not monotonic: lo={lo} ({d_lo:?}) > hi={hi} ({d_hi:?})");
        }
    }
}

#[test]
fn batch_actions_partition_by_bot_chunk_at_twenty_and_localize_error_detail() {
    let mut items = Vec::new();
    for i in 0..25 {
        items.push(crate::model::BatchActionItem {
            id: format!("p-{i}"),
            payload_hash: format!("hp-{i}"),
            bot: None,
        });
    }
    items.push(crate::model::BatchActionItem {
        id: "t1-0".into(),
        payload_hash: "ht1-0".into(),
        bot: Some("tb1".into()),
    });
    for i in 0..21 {
        items.push(crate::model::BatchActionItem {
            id: format!("t2-{i}"),
            payload_hash: format!("ht2-{i}"),
            bot: Some("tb2".into()),
        });
    }
    let chunks = partition_batch_items(items);
    let summary: Vec<(Option<String>, usize)> = chunks
        .iter()
        .map(|(bot, group)| (bot.clone(), group.len()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (None, 20),
            (None, 5),
            (Some("tb1".into()), 1),
            (Some("tb2".into()), 20),
            (Some("tb2".into()), 1),
        ]
    );
    assert_eq!(
        format_batch_failure(2, 1, ""),
        genmubot_client_core::i18n::t("已完成 {0} 项，{1} 项失败。", &["2", "1"])
    );
    let detail = "不支持的批量操作";
    assert_eq!(
        format_batch_failure(2, 1, detail),
        genmubot_client_core::i18n::t(
            "已完成 {0} 项，{1} 项失败：{2}",
            &["2", "1", &genmubot_client_core::i18n::t_server(detail)],
        )
    );
}

#[test]
fn promotion_is_one_targeted_patch_even_on_a_conflict_or_lost_reply() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let (tw, listener) = TestWorker::launch();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let send_calls = Arc::new(AtomicUsize::new(0));
    let server_send_calls = send_calls.clone();
    let last_send_body = Arc::new(std::sync::Mutex::new(Value::Null));
    let server_last_send_body = last_send_body.clone();
    let fixture = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !server_stop.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            if stream.peek(&mut [0]).unwrap_or(0) == 0 {
                continue;
            }
            let req = request(&mut stream);
            assert_ne!(req.method, "DELETE");
            assert_ne!(req.path, "/api/bots/alpha/messages");
            if req.method == "PATCH" && req.path.starts_with("/api/bots/alpha/queued/") {
                server_send_calls.fetch_add(1, Ordering::SeqCst);
                *server_last_send_body.lock().unwrap() = req.body.clone();
                assert_eq!(req.body["supplement"], "active");
                assert_eq!(req.body["expected"], req.body["content"]);
                match req.path.as_str() {
                    "/api/bots/alpha/queued/q-ok?thread=" => {
                        respond(&mut stream, 200, &json!({"task":"q-ok"}))
                    }
                    "/api/bots/alpha/queued/claimed?thread=" => {
                        respond(&mut stream, 409, &json!({"error":"queued already started"}))
                    }
                    _ => respond(&mut stream, 500, &json!({"error":"request failed"})),
                }
                continue;
            }
            let response = if let Some(v) = setup_reply(&req.path, "workbench", None) {
                v
            } else {
                match req.path.as_str() {
                    "/api/bots" => json!({"bots":[{"id":"alpha","name":"Alpha"}]}),
                    "/api/bot-groups" => json!({"groups":[]}),
                    "/api/islands" => json!({"islands":[]}),
                    "/api/desktop/preferences" => json!({"preferences":{}}),
                    p if p.starts_with("/api/bots/alpha/chat?") => {
                        json!({"entries":[{"id":1}],"next_cursor":1})
                    }
                    p if p.starts_with("/api/sync/wait") => {
                        json!({"changed":false,"boot":1,"bots":1,"groups":1,"islands":1,"prefs":1,"waiting":0,"chat":1})
                    }
                    _ => json!({}),
                }
            };
            respond(&mut stream, 200, &response);
        }
    });

    let session = tw.connect("alpha");
    tw.wait_for("initial snapshot", |e| matches!(e, Event::Snapshot { .. }));

    let scope = Scope::new(session, "alpha", None);

    for (operation, task, text, error) in [
        (1, "q-ok", "now", None),
        (2, "claimed", "stale", Some("queued already started")),
        (3, "failed", "", Some("request failed")),
    ] {
        tw.mutate(
            operation,
            session,
            Action::PromoteQueued {
                scope: scope.clone(),
                task: task.into(),
                target: "active".into(),
                expected: text.into(),
            },
        );
        if error.is_none() {
            let ui_ev = tw.wait_for("queued promoted ui event", |e| matches!(e, Event::Ui(_)));
            if let Event::Ui(apply) = ui_ev {
                let mut probe = crate::model::State {
                    ready: true,
                    backend_session: Some(session),
                    selected: Some("alpha".into()),
                    unread_divider_after: Some(5),
                    pending_unread_divider: true,
                    ..Default::default()
                };
                assert!(apply.run(&mut probe, &mut rune::Tx::default()));
                assert_eq!(probe.unread_divider_after, None);
            }
        }
        let finished = tw.wait_for(
            "promotion completion without restoring a duplicate draft",
            |e| {
                matches!(e, Event::Finished { operation: id, .. } if *id == operation)
                    || matches!(e, Event::Unsent { .. })
            },
        );
        let Event::Finished { reply, .. } = finished else {
            panic!("unexpected send or restore")
        };
        assert_eq!(reply.as_ref().err().map(String::as_str), error);
        assert_eq!(send_calls.load(Ordering::SeqCst), operation as usize);
        assert_eq!(last_send_body.lock().unwrap()["content"], text);
    }

    stop.store(true, Ordering::Release);
    tw.quit(false, false);
    fixture.join().unwrap();
}

#[test]
fn backups_and_usage_budget_reads_and_backup_reload_are_session_scoped() {
    use crate::model::USAGE_BUDGET;
    use crate::view::panels::storage::BACKUPS;

    let (tw, listener) = TestWorker::launch();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let fixture = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut created = false;
        while !server_stop.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            if stream.peek(&mut [0]).unwrap_or(0) == 0 {
                continue;
            }
            let req = request(&mut stream);
            if req.path.starts_with("/api/sync/wait") {
                respond(&mut stream, 404, &json!({"error":"not found"}));
                continue;
            }
            let body = if req.method == "GET"
                && let Some(v) = setup_reply(&req.path, "workbench", None)
            {
                v
            } else {
                match (req.method.as_str(), req.path.as_str()) {
                    ("GET", "/api/bots") => json!({"bots":[]}),
                    ("GET", "/api/bot-groups") => json!({"groups":[]}),
                    ("GET", "/api/islands") => json!({"islands":[]}),
                    ("GET", "/api/desktop/preferences") => json!({"preferences":{}}),
                    ("GET", "/api/backups") => {
                        let id = if created {
                            "b-after-create"
                        } else {
                            "b-initial"
                        };
                        json!({"backups":[{"id": id}]})
                    }
                    ("POST", "/api/backups") => {
                        created = true;
                        json!({"id": "b-after-create"})
                    }
                    ("GET", "/api/usage/budget") => json!({"daily_usd": 10.0}),
                    _ => json!({}),
                }
            };
            respond(&mut stream, 200, &body);
        }
    });

    let session = tw.connect("");

    for path in [BACKUPS, USAGE_BUDGET] {
        tw.action(session, Action::ReadPanel(path.into()));
        let reply = tw.wait_for(path, |e| {
            matches!(
                e,
                Event::Panel { path: f, .. } | Event::PanelFor { path: f, .. } if f == path
            )
        });
        match reply {
            Event::PanelFor {
                session: found,
                value,
                ..
            } => {
                assert_eq!(found, session);
                assert!(value.is_ok(), "{path}: {value:?}");
            }
            other => panic!("expected Event::PanelFor for {path}, got {other:?}"),
        }
    }

    tw.mutate(
        1,
        session,
        Action::CreateBackup {
            include_space: false,
        },
    );
    let reload = tw.wait_for("backup reload PanelFor", |e| {
        matches!(
            e,
            Event::Panel { path: f, .. } | Event::PanelFor { path: f, .. } if f == BACKUPS
        )
    });
    match reload {
        Event::PanelFor {
            session: found,
            value,
            ..
        } => {
            assert_eq!(found, session);
            assert_eq!(value.unwrap()["backups"][0]["id"], "b-after-create");
        }
        other => panic!("expected Event::PanelFor for backup reload, got {other:?}"),
    }
    let backup_ui = tw.wait_for("backup finished ui", |e| matches!(e, Event::Ui(_)));
    if let Event::Ui(apply) = backup_ui {
        let mut probe = crate::model::State {
            ready: true,
            backend_session: Some(session),
            backup_busy: true,
            ..Default::default()
        };
        assert!(apply.run(&mut probe, &mut rune::Tx::default()));
        assert!(!probe.backup_busy);
        assert!(probe.backup_error.is_none());
        assert!(probe.notice.is_some());
    }
    tw.wait_for("backup finished receipt", |e| {
        matches!(
            e,
            Event::Finished {
                operation: 1,
                reply: Ok(())
            }
        )
    });
    // What is done on the usage page is told on it.
    let export = Action::ExportUsageCsv { days: 30 };
    let export = super::super::AsyncJob::try_from_action(session, export);
    let sent = tw.commands.send(Command::Async(export.ok().unwrap()));
    assert!(sent.is_ok());
    let exported = tw.wait_for("usage exported", |e| matches!(e, Event::Ui(_)));
    let budget = Action::SaveUsageBudget {
        daily_usd: Some(10.0),
        monthly_usd: None,
        warn_percent: 80,
    };
    tw.mutate(2, session, budget);
    let saved = tw.wait_for("budget saved", |e| matches!(e, Event::Ui(_)));
    for told in [exported, saved] {
        let Event::Ui(apply) = told else {
            unreachable!()
        };
        let mut probe = crate::model::State {
            ready: true,
            backend_session: Some(session),
            panel: Some("usage".into()),
            ..Default::default()
        };
        assert!(apply.run(&mut probe, &mut rune::Tx::default()));
        assert!(probe.usage.notice.is_some() && probe.notice.is_none());
    }

    stop.store(true, Ordering::Release);
    tw.quit(false, false);
    fixture.join().unwrap();
}
