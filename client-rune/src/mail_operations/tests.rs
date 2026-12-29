use super::*;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

type ExpectedReply = (&'static str, String, Result<Value, String>);

struct Fake {
    live: Cell<bool>,
    session: u32,
    replies: RefCell<VecDeque<ExpectedReply>>,
    calls: RefCell<Vec<(String, String, Value)>>,
    bytes: RefCell<VecDeque<Vec<u8>>>,
    uploads: RefCell<Vec<(String, String, Vec<u8>)>>,
    fail_upload: Cell<Option<usize>>,
}
impl Fake {
    fn new() -> Self {
        Self {
            live: Cell::new(true),
            session: 7,
            replies: RefCell::new(VecDeque::new()),
            calls: RefCell::new(vec![]),
            bytes: RefCell::new(VecDeque::new()),
            uploads: RefCell::new(vec![]),
            fail_upload: Cell::new(None),
        }
    }
    fn reply(&self, method: &'static str, path: &str, value: Value) {
        self.replies
            .borrow_mut()
            .push_back((method, path.into(), Ok(value)));
    }
    fn fail(&self, method: &'static str, path: &str, error: &str) {
        self.replies
            .borrow_mut()
            .push_back((method, path.into(), Err(error.into())));
    }
    fn run(&self, method: &str, path: &str, body: Value) -> Result<Value, String> {
        self.calls
            .borrow_mut()
            .push((method.into(), path.into(), body));
        let (expected_method, expected_path, result) = self
            .replies
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected synthetic request {method} {path}"));
        assert_eq!((method, path), (expected_method, expected_path.as_str()));
        result
    }
}
impl MailTransport for Fake {
    fn current(&self) -> bool {
        self.live.get()
    }
    fn session(&self) -> Option<u32> {
        Some(self.session)
    }
    fn get(&self, path: &str) -> Result<Value, String> {
        self.run("GET", path, Value::Null)
    }
    fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        self.run("POST", path, body)
    }
    fn patch(&self, path: &str, body: Value) -> Result<Value, String> {
        self.run("PATCH", path, body)
    }
    fn delete(&self, path: &str) -> Result<Value, String> {
        self.run("DELETE", path, Value::Null)
    }
    fn bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        self.calls
            .borrow_mut()
            .push(("BYTES".into(), path.into(), Value::Null));
        Ok(self
            .bytes
            .borrow_mut()
            .pop_front()
            .expect("expected attachment read"))
    }
    fn upload(
        &self,
        _: &ChatTarget,
        name: &str,
        id: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, String> {
        let n = self.uploads.borrow().len();
        self.uploads
            .borrow_mut()
            .push((name.into(), id.into(), bytes));
        if self.fail_upload.get() == Some(n) {
            Err("上传结果尚不确定".into())
        } else {
            Ok(json!({"id":format!("attachment-{id}"),"filename":name,"status":"draft"}))
        }
    }
}
fn status() -> Value {
    json!({"address":"owner@example.invalid","protocol":"imap","name":"Owner","signature":"签名","folders":null,"unread_only":false,"bot":null,"google":false})
}
fn scope() -> Scope {
    Scope {
        session: 7,
        island: "mail-1".into(),
        address: Some("owner@example.invalid".into()),
        login_id: String::new(),
        folder: "INBOX".into(),
        revision: 1,
    }
}
fn summary(id: &str) -> Summary {
    Summary {
        id: id.into(),
        from: Some("sender@example.invalid".into()),
        subject: Some(format!("邮件{id}")),
        date: Some(format!("2026-11-06T00:00:0{id}Z")),
        ..Default::default()
    }
}
fn state() -> MailState {
    let mut state = MailState {
        session: Some(7),
        current: Some("mail-1".into()),
        ..MailState::default()
    };
    let mut b = Mailbox {
        status: Some(serde_json::from_value(status()).unwrap()),
        folders: vec![
            Folder {
                name: "INBOX".into(),
                label: "收件箱".into(),
                role: Some("inbox".into()),
            },
            Folder {
                name: "Trash".into(),
                label: "垃圾箱".into(),
                role: Some("trash".into()),
            },
        ],
        ..Mailbox::default()
    };
    b.pages.insert(
        b.key(),
        Page {
            list: vec![summary("1"), summary("2")],
            more: true,
        },
    );
    state.boxes.insert("mail-1".into(), b);
    state
}

fn approval_runtime() -> rune::Runtime<crate::model::State> {
    let app = crate::model::State {
        fixture: true,
        ready: true,
        backend_session: Some(7),
        selected: Some("alpha".into()),
        bots: vec![json!({"id":"alpha","name":"Main","main":true})],
        messages: vec![json!({"id":"approval-entry","role":"approval","action":{
            "id":"approve-1","connector":"mail","payload_hash":"h","status":"pending",
            "request":{"method":"DELETE","path":"/mail-1/messages/7","query":{"folder":"INBOX"}}}})],
        mail: state(),
        ..Default::default()
    };
    let mut rt = rune::Runtime::new(
        app,
        crate::view::view,
        (1120.0, 780.0),
        rune::Env::new(false, 1.0),
    );
    approval_frames(&mut rt);
    rt
}

fn approval_frames(rt: &mut rune::Runtime<crate::model::State>) {
    for _ in 0..4 {
        rt.invalidate();
        rt.frame(0.0);
    }
    rt.settle_all();
    rt.frame(0.0);
    // Settling a resized card reports its drawn layout; the following frame
    // delivers that queued callback, as Rune's normal frame loop does.
    rt.frame(0.0);
}

fn approval_shows(rt: &rune::Runtime<crate::model::State>, text: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref().is_some_and(|shown| shown.contains(text)))
}

fn approval_reply(t: &Fake, address: &str, subject: &str) {
    let mut account = status();
    account["address"] = json!(address);
    t.reply("GET", "/mail/mail-1/status", account.clone());
    t.reply(
        "GET",
        "/mail/mail-1/messages?folder=INBOX&ids=7",
        json!({
            "address":address,"messages":[{"id":"7","subject":subject,"from":address}]
        }),
    );
    t.reply("GET", "/mail/mail-1/status", account);
}

fn approval_result(rt: &mut rune::Runtime<crate::model::State>, t: &Fake) -> (Scope, Outcome) {
    assert_eq!(
        rt.state.mail.actions.len(),
        1,
        "frames must deduplicate the read"
    );
    let action = rt.state.mail.actions.pop_front().unwrap();
    assert!(matches!(action, MailAction::ReadApproval { .. }));
    assert!(!action.mutation());
    let scope = action.scope().unwrap().clone();
    (scope, execute(t, action).unwrap())
}

fn approval_relogin(rt: &mut rune::Runtime<crate::model::State>) {
    rt.update(|app, _| {
        let old = app.mail.scope().unwrap();
        super::runtime::apply(
            &mut app.mail,
            Some(&old),
            super::runtime::Kind::Login,
            Outcome::Islands(vec![]),
        );
        assert!(app.mail.boxes["mail-1"].approval_reads.is_empty());
        let refresh = app.mail.actions.pop_front().unwrap();
        assert!(matches!(refresh, MailAction::Refresh { .. }));
        let mut account: MailStatus = serde_json::from_value(status()).unwrap();
        account.address = Some("account-b@example.invalid".into());
        super::runtime::apply(
            &mut app.mail,
            refresh.scope(),
            super::runtime::Kind::Read,
            Outcome::Refreshed {
                status: account,
                folders: vec![Folder {
                    name: "INBOX".into(),
                    label: "Inbox".into(),
                    role: Some("inbox".into()),
                }],
                page: Some(Page::default()),
                folder: "INBOX".into(),
                filter: Filter::All,
            },
        );
    });
    approval_frames(rt);
}

#[test]
fn mail_approval_discovers_an_unloaded_account_and_retries_after_revision_changes() {
    let mut s = state();
    s.boxes.insert("mail-1".into(), Mailbox::default());
    let mut scope = s.scope().unwrap();
    scope.folder = "Archive".into();
    s.read_approval(scope.clone(), Some("7".into()));
    s.read_approval(scope, Some("7".into()));
    assert_eq!(s.actions.len(), 1);
    let action = s.actions.pop_front().unwrap();
    assert!(matches!(
        &action,
        MailAction::ReadApproval { scope, .. } if scope.folder == "INBOX" && scope.address.is_none()
    ));
    let sent = action.scope().unwrap().clone();
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    let result = execute(&t, action).unwrap();
    super::runtime::apply(&mut s, Some(&sent), super::runtime::Kind::Read, result);
    assert!(s.mailbox().unwrap().approval_reads.is_empty());
    let mut scope = s.scope().unwrap();
    scope.folder = "Archive".into();
    s.read_approval(scope.clone(), Some("7".into()));
    let old = s.actions.pop_front().unwrap();
    s.filter(Filter::Unread);
    s.actions.clear();
    scope.revision = s.mailbox().unwrap().revision;
    s.read_approval(scope.clone(), Some("7".into()));
    s.read_approval(scope, Some("7".into()));
    assert_eq!(
        s.actions.len(),
        1,
        "a stale pending scope cannot suppress the new read"
    );
    assert_ne!(
        old.scope().unwrap().revision,
        s.actions[0].scope().unwrap().revision
    );
}

#[test]
fn mail_approval_relogin_reads_reused_uid_for_the_new_account() {
    let mut rt = approval_runtime();
    let t = Fake::new();
    approval_reply(&t, "owner@example.invalid", "Old A");
    let (scope, result) = approval_result(&mut rt, &t);
    rt.update(|app, _| {
        super::runtime::apply(
            &mut app.mail,
            Some(&scope),
            super::runtime::Kind::Read,
            result,
        )
    });
    approval_frames(&mut rt);
    assert!(approval_shows(&rt, "Old A"));
    assert!(rt.state.mail.actions.is_empty());

    approval_relogin(&mut rt);
    assert!(!approval_shows(&rt, "Old A"));
    assert!(!approval_shows(&rt, "owner@example.invalid"));
    approval_reply(&t, "account-b@example.invalid", "New B");
    let (scope, result) = approval_result(&mut rt, &t);
    assert_eq!(scope.address.as_deref(), Some("account-b@example.invalid"));
    rt.update(|app, _| {
        super::runtime::apply(
            &mut app.mail,
            Some(&scope),
            super::runtime::Kind::Read,
            result,
        )
    });
    approval_frames(&mut rt);
    assert!(approval_shows(&rt, "New B"));
    assert!(approval_shows(&rt, "account-b@example.invalid"));
    assert!(!approval_shows(&rt, "Old A"));
    assert!(rt.state.mail.actions.is_empty());
    let calls = t.calls.borrow();
    assert_eq!(
        calls
            .iter()
            .filter(|(_, path, _)| path == "/mail/mail-1/messages?folder=INBOX&ids=7")
            .count(),
        2
    );
    assert!(calls.iter().all(|(method, _, _)| method == "GET"));
    assert!(t.replies.borrow().is_empty());
}

#[test]
fn mail_approval_late_old_account_result_cannot_fill_the_new_account_cache() {
    let mut rt = approval_runtime();
    let t = Fake::new();
    approval_reply(&t, "owner@example.invalid", "Delayed A");
    let (old, delayed) = approval_result(&mut rt, &t);
    approval_relogin(&mut rt);
    rt.update(|app, _| {
        super::runtime::apply(
            &mut app.mail,
            Some(&old),
            super::runtime::Kind::Read,
            delayed,
        )
    });
    approval_frames(&mut rt);
    let path = "/mail/mail-1/messages?folder=INBOX&ids=7";
    assert!(
        rt.state.mail.boxes["mail-1"].approval_reads[path]
            .1
            .is_none()
    );
    assert!(!approval_shows(&rt, "Delayed A"));
    approval_reply(&t, "account-b@example.invalid", "Only B");
    let (scope, result) = approval_result(&mut rt, &t);
    rt.update(|app, _| {
        super::runtime::apply(
            &mut app.mail,
            Some(&scope),
            super::runtime::Kind::Read,
            result,
        )
    });
    approval_frames(&mut rt);
    assert!(approval_shows(&rt, "Only B"));
    assert!(!approval_shows(&rt, "Delayed A"));
    assert!(rt.state.mail.actions.is_empty());
    assert!(
        t.calls
            .borrow()
            .iter()
            .all(|(method, _, _)| method == "GET")
    );
    assert!(t.replies.borrow().is_empty());
}

#[test]
fn two_mailboxes_keep_transient_credentials_and_completion_ownership_separate() {
    let mut state = state();
    state.login.password = rune::TextEdit::new("synthetic-first").secure();
    state.writing = true;
    let first_scope = state.scope().unwrap();
    let second = Mailbox {
        status: Some(MailStatus {
            address: Some("second@example.invalid".into()),
            ..Default::default()
        }),
        letter: Some(Letter {
            id: "1".into(),
            text: "Second mailbox".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    state.boxes.insert("mail-2".into(), second);
    state.activate(Some("mail-2".into()));
    state.login.password = rune::TextEdit::new("synthetic-second").secure();
    state.notice = Some("Second notice".into());
    let first_status: MailStatus = serde_json::from_value(status()).unwrap();
    super::runtime::apply(
        &mut state,
        Some(&first_scope),
        super::runtime::Kind::Mutation,
        Outcome::Settings(first_status),
    );
    assert_eq!(state.current.as_deref(), Some("mail-2"));
    assert_eq!(state.notice.as_deref(), Some("Second notice"));
    assert_eq!(state.login.password.text, "synthetic-second");
    assert_eq!(
        state.ui_for("mail-1").unwrap().login.password.text,
        "synthetic-first"
    );
    assert!(state.ui_for("mail-1").unwrap().writing);

    super::runtime::apply(
        &mut state,
        Some(&first_scope),
        super::runtime::Kind::Read,
        Outcome::Read(
            Letter {
                id: "1".into(),
                text: "First mailbox".into(),
                ..Default::default()
            },
            None,
        ),
    );
    assert_eq!(
        state.boxes["mail-1"].letter.as_ref().unwrap().text,
        "First mailbox"
    );
    assert_eq!(
        state.boxes["mail-2"].letter.as_ref().unwrap().text,
        "Second mailbox"
    );
    state.clear_transient();
    assert!(state.login.password.text.is_empty());
    assert!(state.uis.len() <= 1 && !state.uis.contains_key("mail-1"));
}

#[test]
fn a_grant_updates_each_mailbox_list_and_a_pin_saves_without_a_banner() {
    let mut state = state();
    let mut known = status();
    known["bots"] = json!([]);
    state.mailbox_mut().unwrap().status = Some(serde_json::from_value(known).unwrap());
    let scope = scope();
    super::runtime::apply(
        &mut state,
        Some(&scope),
        super::runtime::Kind::Mutation,
        Outcome::Grants {
            bot: "helper".into(),
            boxes: json!([{"island": scope.island, "on": true}, {"island": "gone", "on": true}]),
        },
    );
    let bots = |state: &MailState| {
        serde_json::to_value(&state.mailbox().unwrap().status.as_ref().unwrap().bots).unwrap()
    };
    assert_eq!(bots(&state), json!(["helper"]));
    super::runtime::apply(
        &mut state,
        Some(&scope),
        super::runtime::Kind::Mutation,
        Outcome::Grants {
            bot: "helper".into(),
            boxes: json!([{"island": scope.island, "on": false}]),
        },
    );
    assert_eq!(bots(&state), json!([]));
    // A pinned folder shows as a tab; only other settings say they were saved.
    let mut pinned: MailStatus = serde_json::from_value(status()).unwrap();
    pinned.pins = vec!["INBOX.Notes".into()];
    super::runtime::apply(
        &mut state,
        Some(&scope),
        super::runtime::Kind::Mutation,
        Outcome::Settings(pinned.clone()),
    );
    assert_eq!(
        state.mailbox().unwrap().status.as_ref().unwrap().pins,
        ["INBOX.Notes"]
    );
    assert_eq!(state.notice, None);
    pinned.name = "Work".into();
    super::runtime::apply(
        &mut state,
        Some(&scope),
        super::runtime::Kind::Mutation,
        Outcome::Settings(pinned),
    );
    assert_eq!(state.notice.as_deref(), Some("邮箱设置已保存。"));
}

#[test]
fn a_partial_grant_reply_does_not_make_an_unknown_list_complete() {
    let mut state = state();
    let scope = scope();
    super::runtime::apply(
        &mut state,
        Some(&scope),
        super::runtime::Kind::Mutation,
        Outcome::Grants {
            bot: "helper".into(),
            boxes: json!([{"island": scope.island, "on": true}]),
        },
    );
    assert!(
        serde_json::to_value(&state.mailbox().unwrap().status.as_ref().unwrap().bots)
            .unwrap()
            .is_null()
    );
}

#[test]
fn one_mailbox_request_does_not_mark_another_pane_busy() {
    let mut state = state();
    state.enqueue(MailAction::ReadStatus(scope()));
    assert!(state.busy_for("mail-1"));
    assert!(!state.busy_for("mail-2"));
}
fn draft() -> DraftData {
    DraftData {
        account: scope().address,
        to: "to@example.invalid".into(),
        cc: "cc@example.invalid".into(),
        subject: "回复测试".into(),
        text: "保留正文".into(),
        folder: "收件&箱".into(),
        reply_to: Some("12".into()),
        ..Default::default()
    }
}

#[test]
fn microsofts_sign_in_page_is_checked_before_a_browser_opens() {
    const ATTEMPT: &str = "0123456789abcdef0123456789abcdef";
    let page = |origin: &str, state: &str| {
        format!("{origin}/common/oauth2/v2.0/authorize?client_id=synthetic-app&state={state}")
    };
    let microsoft = "https://login.microsoftonline.com";
    let t = Fake::new();
    let start = || MailAction::Microsoft {
        scope: scope(),
        address: "owner@outlook.example".into(),
    };
    for (url, attempt) in [
        (page("http://login.microsoftonline.com", ATTEMPT), ATTEMPT),
        (
            page("https://login.microsoftonline.com.example.invalid", ATTEMPT),
            ATTEMPT,
        ),
        (
            page("https://owner@login.microsoftonline.com", ATTEMPT),
            ATTEMPT,
        ),
        (
            page("https://login.microsoftonline.com:8443", ATTEMPT),
            ATTEMPT,
        ),
        (format!("{microsoft}/elsewhere?state={ATTEMPT}"), ATTEMPT),
        // Another attempt's page, the same page twice over, and no attempt at all.
        (page(microsoft, "ffffffffffffffffffffffffffffffff"), ATTEMPT),
        (
            page(microsoft, &format!("{ATTEMPT}&state={ATTEMPT}")),
            ATTEMPT,
        ),
        (page(microsoft, "not-an-attempt"), "not-an-attempt"),
    ] {
        t.reply(
            "POST",
            "/mail/mail-1/microsoft",
            json!({"url":url,"state":attempt}),
        );
        assert!(execute(&t, start()).is_err(), "{url}");
    }
    t.reply(
        "POST",
        "/mail/mail-1/microsoft",
        json!({"url":page(microsoft, ATTEMPT),"state":ATTEMPT}),
    );
    let Ok(Outcome::Authorization {
        url,
        state,
        address,
    }) = execute(&t, start())
    else {
        panic!("Microsoft's own page for this attempt opens");
    };
    assert_eq!(url.as_str(), page(microsoft, ATTEMPT));
    assert_eq!(
        (state.as_str(), address.as_str()),
        (ATTEMPT, "owner@outlook.example")
    );
    assert_eq!(
        t.calls.borrow().last().unwrap().2,
        json!({"address":"owner@outlook.example"})
    );

    let wait = || MailAction::MicrosoftWait {
        scope: scope(),
        state: ATTEMPT.into(),
    };
    let path = format!("/mail/mail-1/microsoft/wait/{ATTEMPT}");
    t.reply("POST", &path, json!({"pending":true}));
    assert!(matches!(execute(&t, wait()), Ok(Outcome::Pending)));
    t.reply(
        "POST",
        &path,
        json!({"islands":[{"id":"mail-1","kind":"mail"}]}),
    );
    assert!(matches!(execute(&t, wait()), Ok(Outcome::Islands(list)) if list.len() == 1));
    t.fail("POST", &path, "这次登录已经过期，重新开始");
    assert!(execute(&t, wait()).is_err());
}

#[test]
fn provider_presets_and_secret_match_the_web_contract() {
    assert_eq!(PROVIDERS.len(), 11);
    assert_eq!(provider("icloud").unwrap().outgoing, "smtp.mail.me.com:587");
    let form = LoginForm {
        provider: "gmail".into(),
        address: rune::TextEdit::new("owner@example.invalid"),
        password: rune::TextEdit::new("synthetic-app-password").secure(),
        ..LoginForm::default()
    };
    let attempt = form.build_attempt().unwrap();
    assert_eq!(attempt.incoming, ("imap.gmail.com".into(), 993));
    assert_eq!(attempt.body()["password"], "synthetic-app-password");
    let mut state = state();
    state.login = form;
    state.login.password = rune::TextEdit::new("not-for-prefs").secure();
    state.start_compose();
    state.compose_mut().unwrap().text = rune::TextEdit::new("可恢复草稿");
    let saved = state.export_drafts().to_string();
    assert!(!saved.contains("not-for-prefs"));
    assert!(!saved.contains("password"));
}

#[test]
fn invalid_login_does_not_enqueue_or_persist_a_secret() {
    let mut form = LoginForm {
        provider: "imap".into(),
        address: rune::TextEdit::new("bad\r\n@example.invalid"),
        password: rune::TextEdit::new("synthetic-secret").secure(),
        ..LoginForm::default()
    };
    assert!(form.build_attempt().is_err());
    form.clear_secret();
    assert!(form.password.text.is_empty());
}

#[test]
fn listing_encodes_folder_search_and_filter_separately() {
    let t = Fake::new();
    let mut scope = scope();
    scope.folder = "受信&seen=1".into();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply("GET","/mail/mail-1/messages?folder=%E5%8F%97%E4%BF%A1%26seen%3D1&q=%E6%97%A5%E6%9C%AC%26skip%3D999&unseen=1&skip=50",json!({"messages":[],"more":false}));
    t.reply("GET", "/mail/mail-1/status", status());
    assert!(
        execute(
            &t,
            MailAction::List {
                scope,
                q: "日本&skip=999".into(),
                filter: Filter::Unread,
                skip: 50
            }
        )
        .is_ok()
    );
}

#[test]
fn foreign_session_and_invalid_ids_do_not_touch_transport() {
    let t = Fake::new();
    let mut s = scope();
    s.session = 8;
    assert!(
        execute(
            &t,
            MailAction::Letter {
                scope: s,
                id: "1".into(),
                draft: false,
                card: None,
            }
        )
        .is_err()
    );
    assert!(t.calls.borrow().is_empty());
    for id in ["", "..", "one/two", "one,two", "one\\two"] {
        assert!(encode_id(id).is_err());
    }
}

#[test]
fn settings_status_does_not_read_mail_folders_or_messages() {
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    let result = execute(&t, MailAction::ReadStatus(scope())).unwrap();
    assert!(matches!(result, Outcome::Status(status) if status.address.is_some()));
    assert_eq!(t.calls.borrow().len(), 1);
}

#[test]
fn local_attachment_uses_the_same_account_and_exact_raw_route() {
    let t = Fake::new();
    let mut s = scope();
    s.folder = "Archive & Team".into();
    let mut other = status();
    other["address"] = json!("other@example.invalid");
    t.reply("GET", "/mail/mail-1/status", other);
    assert!(download_attachment(&t, &s, "message #1", 2).is_err());
    assert_eq!(t.calls.borrow().len(), 1);

    t.reply("GET", "/mail/mail-1/status", status());
    t.reply("GET", "/mail/mail-1/status", status());
    t.bytes.borrow_mut().push_back(vec![1, 2, 3]);
    assert_eq!(
        download_attachment(&t, &s, "message #1", 2).unwrap(),
        [1, 2, 3]
    );
    assert_eq!(
        t.calls
            .borrow()
            .iter()
            .find(|(method, _, _)| method == "BYTES")
            .unwrap()
            .1,
        "/mail/mail-1/raw/message%20%231/2?folder=Archive%20%26%20Team"
    );
}

#[test]
fn local_attachment_rejects_an_account_change_during_the_raw_fetch() {
    let t = Fake::new();
    let mut changed = status();
    changed["address"] = json!("other@example.invalid");
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply("GET", "/mail/mail-1/status", changed);
    t.bytes.borrow_mut().push_back(vec![1, 2, 3]);

    assert!(download_attachment(&t, &scope(), "1", 0).is_err());
    assert_eq!(
        t.calls
            .borrow()
            .iter()
            .map(|(method, _, _)| method.as_str())
            .collect::<Vec<_>>(),
        ["GET", "BYTES", "GET"]
    );
    assert!(t.replies.borrow().is_empty());
}

#[test]
fn refresh_uses_status_default_filter_and_falls_back_to_existing_inbox() {
    let t = Fake::new();
    let mut s = scope();
    s.folder = "Missing".into();
    let mut st = status();
    st["unread_only"] = json!(true);
    t.reply("GET", "/mail/mail-1/status", st);
    t.reply(
        "GET",
        "/mail/mail-1/folders",
        json!([{"name":"INBOX","label":"收件箱","role":"inbox"}]),
    );
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/messages?folder=INBOX&unseen=1",
        json!({"messages":[],"more":false}),
    );
    t.reply("GET", "/mail/mail-1/status", status());
    let result = execute(
        &t,
        MailAction::Refresh {
            scope: s,
            q: String::new(),
            filter: None,
            loaded: 0,
        },
    )
    .unwrap();
    assert!(matches!(result,Outcome::Refreshed{folder,filter:Filter::Unread,..}if folder=="INBOX"));
}

#[test]
fn message_reads_reject_an_account_change_before_fetching_the_same_uid() {
    for letter in [false, true] {
        let t = Fake::new();
        let mut changed = status();
        changed["address"] = json!("other@example.invalid");
        t.reply("GET", "/mail/mail-1/status", changed);
        let action = if letter {
            MailAction::Letter {
                scope: scope(),
                id: "1".into(),
                draft: false,
                card: None,
            }
        } else {
            MailAction::List {
                scope: scope(),
                q: String::new(),
                filter: Filter::All,
                skip: 0,
            }
        };
        assert!(execute(&t, action).is_err());
        assert_eq!(t.calls.borrow().len(), 1);
    }
}

#[test]
fn message_reads_reject_an_account_change_during_plaintext_or_page_fetch() {
    for letter in [false, true] {
        let t = Fake::new();
        let mut changed = status();
        changed["address"] = json!("other@example.invalid");
        t.reply("GET", "/mail/mail-1/status", status());
        let (path, body, action) = if letter {
            (
                "/mail/mail-1/messages/1?folder=INBOX",
                json!({"id":"1","text":"Private text from account B","html":false}),
                MailAction::Letter {
                    scope: scope(),
                    id: "1".into(),
                    draft: false,
                    card: None,
                },
            )
        } else {
            (
                "/mail/mail-1/messages?folder=INBOX",
                json!({"messages":[{"id":"1","subject":"Account B"}],"more":false}),
                MailAction::List {
                    scope: scope(),
                    q: String::new(),
                    filter: Filter::All,
                    skip: 0,
                },
            )
        };
        t.reply("GET", path, body);
        t.reply("GET", "/mail/mail-1/status", changed.clone());
        let result = execute(&t, action);
        assert!(result.is_err());
        assert!(t.replies.borrow().is_empty());
        // A different account's same UID never becomes a successful cache update.
        let mut state = state();
        if let Ok(outcome) = result {
            super::runtime::apply(
                &mut state,
                Some(&scope()),
                super::runtime::Kind::Read,
                outcome,
            );
        }
        assert!(state.mailbox().unwrap().letter.is_none());
        assert_ne!(
            state.mailbox().unwrap().page().unwrap().list[0]
                .subject
                .as_deref(),
            Some("Account B")
        );
        super::runtime::apply(
            &mut state,
            Some(&scope()),
            super::runtime::Kind::Read,
            Outcome::Status(serde_json::from_value(changed).unwrap()),
        );
        assert!(state.mailbox().unwrap().letter.is_none());
        assert!(state.mailbox().unwrap().pages.is_empty());
    }
}

#[test]
fn refresh_binds_reads_to_the_new_status_and_rejects_a_second_account_change() {
    for change_after in [None, Some("folders"), Some("page")] {
        let t = Fake::new();
        let mut next = status();
        next["address"] = json!("account-b@example.invalid");
        let mut changed = status();
        changed["address"] = json!("account-c@example.invalid");
        t.reply("GET", "/mail/mail-1/status", next.clone());
        t.reply(
            "GET",
            "/mail/mail-1/folders",
            json!([{"name":"INBOX","label":"Inbox","role":"inbox"}]),
        );
        t.reply(
            "GET",
            "/mail/mail-1/status",
            if change_after == Some("folders") {
                changed.clone()
            } else {
                next.clone()
            },
        );
        if change_after != Some("folders") {
            t.reply(
                "GET",
                "/mail/mail-1/messages?folder=INBOX",
                json!({"messages":[{"id":"1","subject":"Account B"}],"more":false}),
            );
            t.reply(
                "GET",
                "/mail/mail-1/status",
                if change_after == Some("page") {
                    changed
                } else {
                    next
                },
            );
        }
        let result = execute(
            &t,
            MailAction::Refresh {
                scope: scope(),
                q: String::new(),
                filter: None,
                loaded: 0,
            },
        );
        if change_after.is_none() {
            assert!(
                matches!(result, Ok(Outcome::Refreshed { status, page: Some(page), .. }) if status.address.as_deref() == Some("account-b@example.invalid") && page.list[0].id == "1")
            );
        } else {
            assert!(result.is_err());
        }
        if change_after == Some("folders") {
            assert!(
                !t.calls
                    .borrow()
                    .iter()
                    .any(|(_, path, _)| path.contains("/messages"))
            );
        }
        assert!(t.replies.borrow().is_empty());
    }
}

#[test]
fn refresh_rechecks_seen_flags_on_already_loaded_older_pages() {
    let t = Fake::new();
    let mut scope = scope();
    scope.folder = "INBOX".into();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/folders",
        json!([{"name":"INBOX","label":"收件箱","role":"inbox"}]),
    );
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/messages?folder=INBOX",
        json!({"messages":[{"id":"2","seen":false}],"more":true}),
    );
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/messages?folder=INBOX&skip=1",
        json!({"messages":[{"id":"1","seen":true}],"more":false}),
    );
    t.reply("GET", "/mail/mail-1/status", status());
    let outcome = execute(
        &t,
        MailAction::Refresh {
            scope,
            q: String::new(),
            filter: None,
            loaded: 2,
        },
    )
    .unwrap();
    let Outcome::Refreshed {
        page: Some(page), ..
    } = outcome
    else {
        panic!()
    };
    assert_eq!(page.list[1].id, "1");
    assert_eq!(page.list[1].seen, Some(true));
    assert!(!page.more);
}

#[test]
fn switching_folder_invalidates_picks_and_destructive_confirmation() {
    let mut state = state();
    state.folder("Trash".into());
    state.actions.clear();
    let b = state.mailbox_mut().unwrap();
    b.pages.insert(
        b.key(),
        Page {
            list: vec![summary("1")],
            more: false,
        },
    );
    state.request_delete(vec!["1".into()]).unwrap();
    assert!(state.confirmation.is_some());
    assert!(state.actions.is_empty());
    state.folder("INBOX".into());
    assert!(state.confirmation.is_none());
    assert!(state.confirm().is_err());
}

#[test]
fn permanent_delete_is_bound_to_current_mailbox_folder_and_snapshot() {
    let mut state = state();
    state.folder("Trash".into());
    state.actions.clear();
    let b = state.mailbox_mut().unwrap();
    b.pages.insert(
        b.key(),
        Page {
            list: vec![summary("1")],
            more: false,
        },
    );
    state.request_delete(vec!["1".into()]).unwrap();
    state.confirm().unwrap();
    let action = state.actions.pop_front().unwrap();
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/folders",
        json!([{"name":"Trash","label":"垃圾箱","role":"trash"}]),
    );
    t.reply(
        "GET",
        "/mail/mail-1/messages?folder=Trash&ids=1",
        json!({"messages":[summary("1")]}),
    );
    t.reply(
        "DELETE",
        "/mail/mail-1/messages/1?folder=Trash",
        json!({"deleted":true}),
    );
    assert!(matches!(
        execute(&t, action).unwrap(),
        Outcome::Changed { removed: true, .. }
    ));
}

#[test]
fn changed_message_blocks_previously_confirmed_permanent_delete() {
    let mut state = state();
    state.folder("Trash".into());
    state.actions.clear();
    let b = state.mailbox_mut().unwrap();
    b.pages.insert(
        b.key(),
        Page {
            list: vec![summary("1")],
            more: false,
        },
    );
    state.request_delete(vec!["1".into()]).unwrap();
    state.confirm().unwrap();
    let action = state.actions.pop_front().unwrap();
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/folders",
        json!([{"name":"Trash","label":"垃圾箱","role":"trash"}]),
    );
    let mut changed = summary("1");
    changed.subject = Some("已变化".into());
    t.reply(
        "GET",
        "/mail/mail-1/messages?folder=Trash&ids=1",
        json!({"messages":[changed]}),
    );
    assert!(execute(&t, action).is_err());
    assert!(
        !t.calls
            .borrow()
            .iter()
            .any(|(method, _, _)| method == "DELETE")
    );
}

#[test]
fn disappearing_trash_cannot_turn_a_move_into_unconfirmed_permanent_deletion() {
    let mut state = state();
    state.request_delete(vec!["1".into()]).unwrap();
    let action = state.actions.pop_front().unwrap();
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/folders",
        json!([{"name":"INBOX","label":"收件箱","role":"inbox"}]),
    );
    assert!(execute(&t, action).is_err());
    assert!(
        !t.calls
            .borrow()
            .iter()
            .any(|(method, _, _)| method == "DELETE")
    );
}

#[test]
fn changed_account_and_pop_cannot_perform_imap_mutations() {
    let t = Fake::new();
    let mut st = status();
    st["address"] = json!("other@example.invalid");
    t.reply("GET", "/mail/mail-1/status", st);
    assert!(
        execute(
            &t,
            MailAction::Move {
                scope: scope(),
                ids: vec!["1".into()],
                to: "Archive".into()
            }
        )
        .is_err()
    );
    assert_eq!(t.calls.borrow().len(), 1);
    let t = Fake::new();
    let mut st = status();
    st["protocol"] = json!("pop");
    t.reply("GET", "/mail/mail-1/status", st);
    assert!(
        execute(
            &t,
            MailAction::Mark {
                scope: scope(),
                ids: vec!["opaque-pop-id".into()],
                seen: None,
                flagged: Some(true)
            }
        )
        .is_err()
    );
    assert_eq!(t.calls.borrow().len(), 1);
}

#[test]
fn send_retains_cc_reply_scope_and_server_owned_signature() {
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "POST",
        "/mail/mail-1/send?folder=%E6%94%B6%E4%BB%B6%26%E7%AE%B1",
        json!({"sent":true}),
    );
    assert!(matches!(
        execute(
            &t,
            MailAction::Send {
                scope: scope(),
                draft: draft(),
                revision: 3
            }
        )
        .unwrap(),
        Outcome::Sent { revision: 3, .. }
    ));
    let calls = t.calls.borrow();
    assert_eq!(calls[1].2["cc"], "cc@example.invalid");
    assert_eq!(calls[1].2["reply_to"], "12");
    assert_eq!(calls[1].2["text"], "保留正文");
    assert!(calls[1].2.get("html").is_none());
    assert!(!calls[1].2.to_string().contains("签名"));
}

#[test]
fn fresh_mail_status_prevents_formatted_draft_writes_after_a_downgrade() {
    for save in [false, true] {
        let mut state = state();
        state
            .mailbox_mut()
            .unwrap()
            .status
            .as_mut()
            .unwrap()
            .rich_text = true;
        let mut data = draft();
        data.html = Some("<p><b>保留正文</b></p>".into());
        state.drafts.insert("mail-1".into(), Compose::new(data));
        let before = state.compose().unwrap().data();
        state.submit(save).unwrap();
        let action = state.actions.pop_front().unwrap();
        let t = Fake::new();
        t.reply("GET", "/mail/mail-1/status", status());
        state.compose_mut().unwrap().uncertain = true;
        let outcome = execute(&t, action).unwrap();
        assert!(matches!(outcome, Outcome::DraftFormatUnavailable { .. }));
        let revision = state.compose().unwrap().revision;
        let kind = if save {
            super::runtime::Kind::Draft(revision)
        } else {
            super::runtime::Kind::Send(revision)
        };
        super::runtime::apply(&mut state, Some(&scope()), kind, outcome);
        assert_eq!(t.calls.borrow().len(), 1);
        assert_eq!(state.compose().unwrap().data(), before);
        assert_eq!(state.submit(save).unwrap_err(), RICH_DRAFT_REQUIRES_UPDATE);
        assert!(state.actions.is_empty());
    }
}

#[test]
fn smtp_failure_preserves_the_exact_draft_and_never_replays_send() {
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    let before = state.compose().unwrap().data();
    state.submit(false).unwrap();
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.fail(
        "POST",
        "/mail/mail-1/send?folder=%E6%94%B6%E4%BB%B6%26%E7%AE%B1",
        "发送失败：synthetic SMTP rejection",
    );
    assert!(execute(&t, state.actions.pop_front().unwrap()).is_err());
    assert_eq!(state.compose().unwrap().data(), before);
    assert_eq!(
        t.calls
            .borrow()
            .iter()
            .filter(|(m, _, _)| m == "POST")
            .count(),
        1
    );
    assert!(state.actions.is_empty());
}

#[test]
fn send_without_positive_sent_ack_is_not_success() {
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "POST",
        "/mail/mail-1/send?folder=%E6%94%B6%E4%BB%B6%26%E7%AE%B1",
        json!({"ok":true}),
    );
    assert!(
        execute(
            &t,
            MailAction::Send {
                scope: scope(),
                draft: draft(),
                revision: 1
            }
        )
        .is_err()
    );
}

#[test]
fn a_completion_cannot_discard_a_newer_unsent_draft() {
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    let old_revision = state.compose().unwrap().revision;
    state.compose_mut().unwrap().changed();
    super::runtime::apply(
        &mut state,
        Some(&scope()),
        super::runtime::Kind::Send(old_revision),
        Outcome::Sent {
            revision: old_revision,
            warning: None,
        },
    );
    assert!(state.compose().is_some());
}

#[test]
fn drafts_roundtrip_unicode_cc_and_account_without_login_fields() {
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    state.login.address = rune::TextEdit::new("owner@example.invalid");
    state.login.password = rune::TextEdit::new("synthetic-private-token").secure();
    let serialized = state.export_drafts();
    let mut recovered = MailState::default();
    recovered.restore_drafts(&serialized);
    assert_eq!(recovered.drafts["mail-1"].data(), draft());
    assert!(!serialized.to_string().contains("synthetic-private-token"));
    let mut tampered = serialized;
    tampered["mail-1"]["password"] = json!("must-not-restore");
    let mut state = MailState::default();
    state.restore_drafts(&tampered);
    assert!(state.drafts.is_empty());
}

#[test]
fn switching_account_keeps_draft_but_requires_explicit_rebinding() {
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    state
        .mailbox_mut()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .address = Some("other@example.invalid".into());
    assert!(state.submit(false).is_err());
    assert!(state.actions.is_empty());
    assert_eq!(state.compose().unwrap().data(), draft());
}

#[test]
fn successful_relogin_clears_old_letter_before_another_account_reuses_its_uid() {
    use crate::{model::State, view::island_dock};
    let mut app = State {
        ready: true,
        mail: state(),
        islands: vec![json!({"id":"mail-1","kind":"mail"})],
        ..State::default()
    };
    let b = app.mail.mailbox_mut().unwrap();
    b.folder = "OldFolder".into();
    b.query = "old account search".into();
    b.selected.insert("1".into());
    b.selecting = true;
    b.letter = Some(Letter {
        id: "1".into(),
        html: true,
        subject: Some("Only account A".into()),
        ..Default::default()
    });
    island_dock::open_mail(&mut app, "mail-1");
    app.mail.actions.clear();
    app.mail.busy = false;
    // Its page shows only in the card it is open in.
    assert!(island_dock::requests(&app).is_empty());
    crate::view::mail::open_card(&mut app);
    assert_eq!(
        island_dock::requests(&app).len(),
        usize::from(crate::view::mail::PAGES)
    );
    app.mail
        .drafts
        .insert("mail-1".into(), Compose::new(draft()));
    app.mail.confirmation = Some(Confirmation::Logout(app.mail.scope().unwrap()));
    let old = app.mail.scope().unwrap();
    // Both password and Google login use Kind::Login and the Islands result.
    super::runtime::apply(
        &mut app.mail,
        Some(&old),
        super::runtime::Kind::Login,
        Outcome::Islands(app.islands.clone()),
    );
    let b = app.mail.mailbox().unwrap();
    assert!(b.letter.is_none());
    assert!(b.selected.is_empty());
    assert!(!b.selecting);
    assert!(b.pages.is_empty());
    assert!(b.folders.is_empty());
    assert_eq!(b.folder, "INBOX");
    assert!(b.query.is_empty());
    assert!(app.mail.confirmation.is_none());
    assert!(island_dock::requests(&app).is_empty());
    let refresh = app.mail.actions.pop_front().expect("new account refresh");
    let refreshed_scope = refresh.scope().unwrap().clone();
    assert!(matches!(refresh, MailAction::Refresh { .. }));
    assert_ne!(old.revision, refreshed_scope.revision);
    let mut next: MailStatus = serde_json::from_value(status()).unwrap();
    next.address = Some("account-b@example.invalid".into());
    super::runtime::apply(
        &mut app.mail,
        Some(&refreshed_scope),
        super::runtime::Kind::Read,
        Outcome::Refreshed {
            status: next,
            folders: vec![Folder {
                name: "INBOX".into(),
                label: "Inbox".into(),
                role: Some("inbox".into()),
            }],
            page: Some(Page {
                list: vec![summary("1")],
                more: false,
            }),
            folder: "INBOX".into(),
            filter: Filter::All,
        },
    );
    // Like the web, a fresh sign-in asks once whether to make this mailbox's assistant.
    assert!(
        matches!(app.mail.confirmation, Some(Confirmation::MakeBot(ref scope)) if scope.address.as_deref() == Some("account-b@example.invalid"))
    );
    assert!(app.mail.offer_bot.is_none());
    app.mail.confirmation = None;
    // An already completed read from A also cannot repopulate B's same UID.
    super::runtime::apply(
        &mut app.mail,
        Some(&old),
        super::runtime::Kind::Read,
        Outcome::Read(
            Letter {
                id: "1".into(),
                html: true,
                subject: Some("Late account A read".into()),
                ..Default::default()
            },
            None,
        ),
    );
    assert!(app.mail.mailbox().unwrap().letter.is_none());
    assert!(app.mail.mailbox().unwrap().selected.is_empty());
    assert!(island_dock::requests(&app).is_empty());
    assert!(app.mail.reply().is_err());
    assert!(app.mail.request_delete(vec!["old-only".into()]).is_err());
    assert_eq!(app.mail.drafts["mail-1"].data(), draft());
    assert!(app.mail.submit(false).is_err());
    assert!(app.mail.actions.is_empty());
}

#[test]
fn successful_relogin_preserves_only_the_settings_entry_mode() {
    let mut state = state();
    state.settings_page = true;
    state.writing = true;
    state.login.password = rune::TextEdit::new("synthetic-old-secret").secure();
    super::runtime::apply(
        &mut state,
        Some(&scope()),
        super::runtime::Kind::Login,
        Outcome::Islands(vec![json!({"id":"mail-1","kind":"mail"})]),
    );
    assert!(state.settings_page);
    assert!(!state.writing);
    assert!(state.login.password.text.is_empty());
    assert!(matches!(
        state.actions.front(),
        Some(MailAction::ReadStatus(_))
    ));
}

#[test]
fn unsafe_remote_drafts_cannot_be_lossily_resumed() {
    for (kind, value) in [
        ("attachments", json!([{"name":"a.pdf","size":3}])),
        ("bcc", json!(["private@example.invalid"])),
        ("truncated", json!(true)),
    ] {
        let mut state = state();
        let b = state.mailbox_mut().unwrap();
        b.folder = "Drafts".into();
        b.folders.push(Folder {
            name: "Drafts".into(),
            label: "草稿箱".into(),
            role: Some("drafts".into()),
        });
        let mut letter = json!({"id":"1","to":["to@example.invalid"],"text":"draft"});
        letter[kind] = value;
        b.letter = Some(serde_json::from_value(letter).unwrap());
        assert!(state.reply().is_err());
        assert!(state.drafts.is_empty());
    }
}

#[test]
fn backend_loss_marks_inflight_send_uncertain_without_dropping_text() {
    let mut state = state();
    let compose = Compose::new(draft());
    let revision = compose.revision;
    state.drafts.insert("mail-1".into(), compose);
    state.in_flight = Some(InFlight::new(
        1,
        Some("mail-1".into()),
        Some(("mail-1".into(), revision)),
    ));
    state.clear_transient();
    assert!(state.compose().unwrap().uncertain);
    assert!(state.submit(false).is_err());
    state.compose_mut().unwrap().checked_sent = true;
    assert!(state.submit(false).is_ok());
}

#[test]
fn grant_uses_owner_mailbox_endpoint_and_does_not_bypass_bot_approval() {
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "POST",
        "/bots/bot-1/mailboxes/mail-1",
        json!([{"island":"mail-1","on":true}]),
    );
    assert!(
        execute(
            &t,
            MailAction::Grant {
                scope: scope(),
                bot: "bot-1".into(),
                on: true
            }
        )
        .is_ok()
    );
    assert_eq!(t.calls.borrow()[1].2, json!({"on":true}));
    assert!(
        !t.calls
            .borrow()
            .iter()
            .any(|(_, path, _)| path.contains("approval"))
    );
}

#[test]
fn transfer_respects_room_and_does_not_read_oversized_parts() {
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply("GET","/mail/mail-1/messages/1?folder=INBOX",json!({"id":"1","subject":"a/subject","to":[],"text":"邮件正文","attachments":[{"name":"too-big.pdf","size":FILE_LIMIT+1},{"name":"small.txt","size":3}]}));
    t.reply("GET", "/mail/mail-1/status", status());
    let transfer = Transfer {
        account: scope().address,
        reference: MailRef {
            island: "mail-1".into(),
            folder: "INBOX".into(),
            id: "1".into(),
        },
        target: ChatTarget {
            session: 7,
            bot: "bot-1".into(),
            thread: Some("thread-1".into()),
            key: "bot-1#thread-1".into(),
            room: 1,
        },
        request_ids: (0..10).map(|n| format!("req-{n}")).collect(),
    };
    let result = execute(
        &t,
        MailAction::ToChat {
            scope: scope(),
            transfer,
        },
    )
    .unwrap();
    assert!(matches!(result,Outcome::Transferred{files,warning:Some(_),..}if files.len()==1));
    assert!(t.bytes.borrow().is_empty());
    let uploads = t.uploads.borrow();
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0].0, "a subject.eml");
    assert_eq!(uploads[0].1, "req-0");
    assert!(String::from_utf8_lossy(&uploads[0].2).contains("没有带上的附件"));
}

#[test]
fn transfer_unknown_result_retains_partial_files_for_draft_reconciliation() {
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/messages/1?folder=INBOX",
        json!({"id":"1","to":[],"text":"正文","attachments":[{"name":"part.txt","size":3}]}),
    );
    t.reply("GET", "/mail/mail-1/status", status());
    t.bytes.borrow_mut().push_back(b"abc".to_vec());
    t.fail_upload.set(Some(1));
    let transfer = Transfer {
        account: scope().address,
        reference: MailRef {
            island: "mail-1".into(),
            folder: "INBOX".into(),
            id: "1".into(),
        },
        target: ChatTarget {
            session: 7,
            bot: "bot".into(),
            thread: None,
            key: "bot".into(),
            room: 2,
        },
        request_ids: (0..10).map(|n| format!("stable-{n}")).collect(),
    };
    let result = execute(
        &t,
        MailAction::ToChat {
            scope: scope(),
            transfer,
        },
    )
    .unwrap();
    assert!(
        matches!(result,Outcome::Transferred{files,warning:Some(w),..}if files.len()==1&&w.contains("未确认"))
    );
    assert_eq!(t.uploads.borrow()[1].1, "stable-1");
}

#[test]
fn transfer_cannot_export_another_accounts_same_uid_after_a_read() {
    let t = Fake::new();
    let mut changed = status();
    changed["address"] = json!("account-b@example.invalid");
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply(
        "GET",
        "/mail/mail-1/messages/1?folder=INBOX",
        json!({"id":"1","text":"Private account B text","attachments":[{"name":"private.txt","size":3}]}),
    );
    t.bytes.borrow_mut().push_back(b"abc".to_vec());
    t.reply("GET", "/mail/mail-1/status", changed);
    let transfer = Transfer {
        account: scope().address,
        reference: MailRef {
            island: "mail-1".into(),
            folder: "INBOX".into(),
            id: "1".into(),
        },
        target: ChatTarget {
            session: 7,
            bot: "bot-1".into(),
            thread: None,
            key: "bot-1".into(),
            room: 2,
        },
        request_ids: (0..10).map(|n| format!("no-upload-{n}")).collect(),
    };
    assert!(
        execute(
            &t,
            MailAction::ToChat {
                scope: scope(),
                transfer
            }
        )
        .is_err()
    );
    assert!(t.uploads.borrow().is_empty());
    assert!(t.replies.borrow().is_empty());
}

#[test]
fn a_bots_mail_preview_preserves_the_readers_selection() {
    let mut state = state();
    state.mailbox_mut().unwrap().selected.insert("1".into());
    for status in ["pending", "executed"] {
        state.follow_bot(&json!({"id":"look","connector":"mail","status":status,
            "request":{"method":"GET","path":"/mail-1/messages/1"}}));
    }
    assert!(state.actions.is_empty());
    assert!(state.notice.is_none());
    assert!(state.mailbox().unwrap().selected.contains("1"));
}

#[test]
fn a_bots_change_that_ran_reads_its_mailbox_again_once() {
    let mut state = state();
    state.busy = false;
    state.actions.clear();
    let action = |status: &str| {
        json!({"id":"a1","connector":"mail","status":status,
            "request":{"method":"DELETE","path":"/mail-1/messages/2","query":{"folder":"INBOX"}}})
    };
    let rows = |state: &MailState| {
        let b = &state.boxes["mail-1"];
        b.pages[&b.key()]
            .list
            .iter()
            .map(|r| (r.id.clone(), r.seen))
            .collect::<Vec<_>>()
    };
    // One already done when the chat first showed it changes nothing now.
    state.follow_bot(&action("executed"));
    assert!(state.actions.is_empty());
    state.follow_bot(&action("pending"));
    state.follow_bot(&action("pending"));
    assert!(state.actions.is_empty());
    state.follow_bot(&action("executed"));
    assert!(matches!(
        state.actions.back(),
        Some(MailAction::Refresh { scope, .. }) if scope.island == "mail-1"
    ));
    // The row disappears as soon as the deletion is confirmed.
    assert!(rows(&state).iter().all(|(id, _)| id != "2"));
    // The same UID in another folder is another letter: the one open here stays open.
    state.boxes.get_mut("mail-1").unwrap().letter = Some(Letter {
        id: "1".into(),
        ..Letter::default()
    });
    let elsewhere = json!({"id":"a3","connector":"mail","status":"pending",
        "request":{"method":"DELETE","path":"/mail-1/messages/1","query":{"folder":"Trash"}}});
    state.follow_bot(&elsewhere);
    state.follow_bot(
        &json!({"id":"a3","connector":"mail","status":"executed","request":elsewhere["request"]}),
    );
    assert!(state.boxes["mail-1"].letter.is_some());
    state.actions.clear();
    state.follow_bot(&action("executed"));
    assert!(state.actions.is_empty());
    let mark = |status: &str| {
        json!({"id":"a2","connector":"mail","status":status,
            "request":{"method":"PATCH","path":"/mail-1/messages/1","body":{"seen":true}}})
    };
    state.follow_bot(&mark("approved"));
    state.follow_bot(&mark("executed"));
    assert_eq!(rows(&state), [("1".to_owned(), Some(true))]);
}

#[test]
fn a_late_bot_change_after_relogin_only_refreshes_the_mailbox() {
    let action = |status: &str| {
        json!({"id":"a1","connector":"mail","status":status,
            "request":{"method":"DELETE","path":"/mail-1/messages/1","query":{"folder":"INBOX"}}})
    };
    for address in ["new@example.invalid", "owner@example.invalid"] {
        let mut state = state();
        state.actions.clear();
        let original = state.scope().unwrap();
        state.follow_bot(&action("pending"));
        super::runtime::apply(
            &mut state,
            Some(&original),
            super::runtime::Kind::Login,
            Outcome::Islands(vec![json!({"id":"mail-1","kind":"mail"})]),
        );
        let new_scope = state.scope().unwrap();
        let mut new_status = status();
        new_status["address"] = json!(address);
        super::runtime::apply(
            &mut state,
            Some(&new_scope),
            super::runtime::Kind::Read,
            Outcome::Refreshed {
                status: serde_json::from_value(new_status).unwrap(),
                folders: vec![],
                page: Some(Page {
                    list: vec![summary("1")],
                    more: false,
                }),
                folder: "INBOX".into(),
                filter: Filter::All,
            },
        );
        let b = state.mailbox_mut().unwrap();
        b.letter = Some(Letter {
            id: "1".into(),
            ..Letter::default()
        });
        b.selected.insert("1".into());
        state.actions.clear();
        state.follow_bot(&action("running"));
        state.follow_bot(&action("executed"));

        let b = state.mailbox().unwrap();
        assert_eq!(b.pages[&b.key()].list[0].id, "1");
        assert_eq!(b.letter.as_ref().unwrap().id, "1");
        assert!(b.selected.contains("1"));
        assert!(matches!(
            state.actions.pop_front(),
            Some(MailAction::Refresh { scope, .. })
                if scope.island == "mail-1" && scope.address.as_deref() == Some(address)
        ));
        assert!(state.actions.is_empty());
    }
}

#[test]
fn owner_logout_requires_current_bound_confirmation_and_retains_local_drafts() {
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    state.confirmation = Some(Confirmation::Logout(scope()));
    state.confirm().unwrap();
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    t.reply("POST", "/mail/mail-1/logout", json!({"islands":[]}));
    let result = execute(&t, state.actions.pop_front().unwrap()).unwrap();
    super::runtime::apply(
        &mut state,
        Some(&scope()),
        super::runtime::Kind::Mutation,
        result,
    );
    assert!(state.boxes.is_empty());
    assert!(state.drafts.contains_key("mail-1"));
    assert!(state.current.is_none());
}

#[test]
fn settings_logout_reopens_status_without_reading_mail() {
    let mut state = state();
    state.settings_page = true;
    super::runtime::apply(
        &mut state,
        Some(&scope()),
        super::runtime::Kind::Mutation,
        Outcome::LoggedOut(vec![json!({"id":"mail-1","kind":"mail"})]),
    );
    assert!(state.settings_page);
    assert!(
        matches!(state.actions.front(), Some(MailAction::ReadStatus(scope)) if scope.island == "mail-1" && scope.address.is_none())
    );
}

#[test]
fn deleting_a_mailbox_signs_out_only_the_account_it_was_asked_about() {
    let listed = json!({"islands":[{"id":"mail-1","kind":"mail"},{"id":"other"}]});
    for signed_in in [true, false] {
        let (mut account, mut asked) = (status(), scope());
        if !signed_in {
            account["address"] = Value::Null;
            asked.address = None;
        }
        let t = Fake::new();
        t.reply("GET", "/islands", listed.clone());
        t.reply("GET", "/mail/mail-1/status", account);
        if signed_in {
            t.reply("POST", "/mail/mail-1/logout", json!({"islands":[]}));
        }
        t.reply("DELETE", "/islands/mail-1", json!({"deleted":true}));
        let done = execute(&t, MailAction::DeleteMailbox(asked));
        assert!(matches!(done, Ok(Outcome::LoggedOut(left)) if left == [json!({"id":"other"})]));
        assert!(t.replies.borrow().is_empty());
    }
    let mut asked = scope();
    asked.login_id = "original".into();
    let mut account = status();
    account["login_id"] = json!("original");
    let t = Fake::new();
    t.reply("GET", "/islands", listed.clone());
    t.reply("GET", "/mail/mail-1/status", account.clone());
    t.fail("POST", "/mail/mail-1/logout", "changed after reading");
    assert!(execute(&t, MailAction::DeleteMailbox(asked)).is_err());
    assert_eq!(
        t.calls.borrow().last().unwrap().2,
        json!({"expected":{"address":"owner@example.invalid", "login_id":"original"}})
    );
    let t = Fake::new();
    t.reply("GET", "/islands", listed.clone());
    t.reply("GET", "/mail/mail-1/status", account.clone());
    assert!(execute(&t, MailAction::DeleteMailbox(scope())).is_err());

    account["address"] = json!("new@example.invalid");
    account["login_id"] = json!("");
    let t = Fake::new();
    t.reply("GET", "/islands", listed);
    t.reply("GET", "/mail/mail-1/status", account);
    assert!(execute(&t, MailAction::DeleteMailbox(scope())).is_err());

    // The answer to the first try was lost, or another device was faster: it is gone.
    let t = Fake::new();
    t.reply("GET", "/islands", json!({"islands":[{"id":"other"}]}));
    let done = execute(&t, MailAction::DeleteMailbox(scope()));
    assert!(matches!(done, Ok(Outcome::LoggedOut(left)) if left == [json!({"id":"other"})]));
}

#[test]
fn double_submit_before_the_worker_tick_cannot_queue_two_sends() {
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    state.submit(false).unwrap();
    assert!(state.busy);
    assert!(state.submit(false).is_err());
    assert_eq!(state.actions.len(), 1);
}

#[test]
fn uncertainty_survives_restart_and_revision_check_is_cheap_and_content_free() {
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    let old = state.draft_revision();
    state.compose_mut().unwrap().uncertain = true;
    assert_ne!(state.draft_revision(), old);
    let saved = state.export_drafts();
    let mut next = MailState::default();
    next.restore_drafts(&saved);
    assert!(next.drafts["mail-1"].uncertain);
    assert!(!next.drafts["mail-1"].checked_sent);
}

#[test]
fn uncertain_transfer_only_retries_with_its_original_request_ids_after_refresh() {
    let mut state = state();
    let reference = MailRef {
        island: "mail-1".into(),
        folder: "INBOX".into(),
        id: "1".into(),
    };
    let target = ChatTarget {
        session: 7,
        bot: "bot".into(),
        thread: None,
        key: "bot".into(),
        room: 2,
    };
    state.transfer(reference.clone(), target.clone());
    let Some(MailAction::ToChat { transfer, .. }) = state.actions.pop_front() else {
        panic!("missing transfer");
    };
    state.busy = false;
    state.transfer_needs_retry = true;
    state.transfer(reference, target.clone());
    assert!(state.actions.is_empty());
    assert!(state.retry_transfer(&target).is_err());
    state.transfer_reconcile_requested = true;
    assert!(
        state
            .retry_transfer(&ChatTarget {
                bot: "other".into(),
                ..target.clone()
            })
            .is_err()
    );
    state.retry_transfer(&target).unwrap();
    let Some(MailAction::ToChat {
        transfer: retry, ..
    }) = state.actions.pop_front()
    else {
        panic!("missing retry");
    };
    assert_eq!(retry.request_ids, transfer.request_ids);
}

#[test]
fn the_assistant_button_reads_status_again_before_opening_or_offering() {
    for (bot, opens) in [(json!("b1"), true), (Value::Null, false)] {
        let mut state = state();
        let mut now = status();
        now["bot"] = bot;
        let scope = state.scope().unwrap();
        super::runtime::apply(
            &mut state,
            Some(&scope),
            super::runtime::Kind::Assistant,
            Outcome::Status(serde_json::from_value(now).unwrap()),
        );
        assert!(state.open_assistant.is_none());
        assert_eq!(
            state
                .effects
                .iter()
                .any(|e| matches!(e, MailEffect::SelectBot(id) if id == "b1")),
            opens
        );
        assert_eq!(
            matches!(state.confirmation, Some(Confirmation::MakeBot(_))),
            !opens
        );
    }
}

#[test]
fn the_list_cache_survives_a_restart_and_only_for_signed_in_mailboxes() {
    let mut before = state();
    let b = before.mailbox_mut().unwrap();
    let key = b.key();
    b.pages.insert(
        key.clone(),
        Page {
            list: (0..60).map(|i| summary(&i.to_string())).collect(),
            more: false,
        },
    );
    before.boxes.insert("signed-out".into(), Mailbox::default());
    let saved = before.export_cache();
    assert!(saved.get("signed-out").is_none());
    let mut after = MailState::default();
    after.restore_cache(&saved);
    let b = &after.boxes["mail-1"];
    assert!(b.needs_refresh);
    assert_eq!(
        b.status.as_ref().unwrap().address.as_deref(),
        Some("owner@example.invalid")
    );
    let page = &b.pages[&key];
    assert_eq!((page.list.len(), page.more), (50, true));
    assert_eq!(b.folders.len(), before.boxes["mail-1"].folders.len());
}

#[test]
fn reconnect_preserves_both_caches_but_invalidates_old_mailbox_scopes_once() {
    let mut state = state();
    state.boxes.insert(
        "mail-2".into(),
        Mailbox {
            status: state.boxes["mail-1"].status.clone(),
            pages: state.boxes["mail-1"].pages.clone(),
            ..Default::default()
        },
    );
    let mut old_scopes = Vec::new();
    for id in ["mail-1", "mail-2"] {
        state.activate(Some(id.into()));
        let b = state.mailbox_mut().unwrap();
        b.letter = Some(Letter {
            id: "old-letter".into(),
            ..Default::default()
        });
        b.selected.insert("1".into());
        b.selecting = true;
        old_scopes.push(state.scope().unwrap());
    }
    state.activate(Some("mail-1".into()));
    let cached = state.export_cache();
    state.enqueue(MailAction::ReadStatus(old_scopes[0].clone()));
    state.in_flight = Some(InFlight::new(19, Some("mail-1".into()), None));
    assert!(state.set_session(8));
    assert!(
        !state.set_session(8),
        "runtime and Preferences must not invalidate twice"
    );
    state.restore_cache(&cached);
    assert_eq!(state.export_cache(), cached);
    assert!(state.actions.is_empty());
    assert!(state.in_flight.is_none());
    for scope in old_scopes {
        let b = &state.boxes[&scope.island];
        assert!(b.needs_refresh);
        assert_eq!(b.revision, scope.revision + 1);
        assert!(b.letter.is_none());
        assert!(b.selected.is_empty());
        assert!(!b.selecting);
        let mut stale = b.status.clone().unwrap();
        stale.address = Some("stale@example.invalid".into());
        super::runtime::apply(
            &mut state,
            Some(&scope),
            super::runtime::Kind::Read,
            Outcome::Status(stale),
        );
        assert_eq!(
            state.export_cache(),
            cached,
            "old-session replies cannot repopulate either mailbox"
        );
    }
}

#[test]
fn notices_expire_in_every_docked_mailbox_not_only_the_active_one() {
    let mut state = MailState::default();
    let past = std::time::Instant::now() - std::time::Duration::from_secs(4);
    let mut other = MailUi {
        notice: Some("已保存".into()),
        ..Default::default()
    };
    other.notice_shown = Some(("已保存".into(), past));
    state.uis.insert("other".into(), other);
    let mut fresh = MailUi {
        notice: Some("新的".into()),
        ..Default::default()
    };
    fresh.notice_shown = None;
    state.uis.insert("fresh".into(), fresh);

    let (cleared, next) = state.expire_notice();
    assert!(cleared);
    assert!(state.uis["other"].notice.is_none());
    assert_eq!(state.uis["fresh"].notice.as_deref(), Some("新的"));
    assert!(next.is_some_and(|next| next <= std::time::Duration::from_secs(3)));
}

#[test]
fn a_saved_draft_comes_back_with_its_formatting() {
    let mut state = state();
    let b = state.mailbox_mut().unwrap();
    b.folders = vec![Folder {
        name: "Drafts".into(),
        label: "草稿".into(),
        role: Some("drafts".into()),
    }];
    b.folder = "Drafts".into();
    b.status.as_mut().unwrap().rich_text = true;
    state.read("9".into());
    let mut capable = status();
    capable["rich_text"] = json!(true);
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", capable.clone());
    t.reply(
        "GET",
        "/mail/mail-1/messages/9?folder=Drafts&draft=1",
        json!({"id":"9","text":"hello","html":true,"draft_html":"<p><b>hello</b></p>"}),
    );
    t.reply("GET", "/mail/mail-1/status", capable);
    let Outcome::Read(letter, _) = execute(&t, state.actions.pop_front().unwrap()).unwrap() else {
        panic!("expected a letter");
    };
    state.busy = false;
    state.mailbox_mut().unwrap().letter = Some(letter);
    state.reply().unwrap();
    let html = state.compose().unwrap().data().html.unwrap();
    assert!(
        html.contains("hello</b>") || html.contains("hello</strong>"),
        "{html}"
    );
}

#[test]
fn older_server_can_continue_plain_drafts_and_preserves_formatted_mailbox_drafts() {
    for has_html in [false, true] {
        let mut state = state();
        let b = state.mailbox_mut().unwrap();
        b.folders.push(Folder {
            name: "Drafts".into(),
            label: "草稿".into(),
            role: Some("drafts".into()),
        });
        b.folder = "Drafts".into();
        state.read("9".into());
        let t = Fake::new();
        t.reply("GET", "/mail/mail-1/status", status());
        t.reply(
            "GET",
            "/mail/mail-1/messages/9?folder=Drafts",
            json!({"id":"9","text":"hello","html":has_html}),
        );
        t.reply("GET", "/mail/mail-1/status", status());
        let Outcome::Read(letter, _) = execute(&t, state.actions.pop_front().unwrap()).unwrap()
        else {
            panic!("expected a letter");
        };
        state.mailbox_mut().unwrap().letter = Some(letter);
        state.busy = false;
        if has_html {
            assert_eq!(
                state.reply().unwrap_err(),
                "无法载入这份草稿的格式，请在原来的邮箱里接着写。"
            );
            assert!(state.compose().is_none());
            assert!(state.mailbox().unwrap().letter.is_some());
        } else {
            state.reply().unwrap();
            assert!(!state.compose().unwrap().text.is_rich());
            state.submit(true).unwrap();
            t.reply("GET", "/mail/mail-1/status", status());
            t.reply(
                "POST",
                "/mail/mail-1/drafts?folder=Drafts",
                json!({"saved":true}),
            );
            assert!(matches!(
                execute(&t, state.actions.pop_front().unwrap()).unwrap(),
                Outcome::DraftSaved { .. }
            ));
            assert!(t.calls.borrow().last().unwrap().2.get("html").is_none());
        }
    }
}

#[test]
fn space_files_stay_in_the_selected_draft_and_recheck_the_account_before_reading() {
    let mut state = state();
    state
        .mailbox_mut()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .attachments = true;
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    state.writing = true;
    for _ in 0..2 {
        state.attach_space_file("company/guide.txt".into(), "guide.txt".into(), 3);
    }
    assert_eq!(state.compose().unwrap().files.len(), 1);
    let draft = state.compose().unwrap().data();
    let mut current = status();
    current["attachments"] = json!(true);
    let action = || MailAction::Send {
        scope: scope(),
        draft: draft.clone(),
        revision: 1,
    };
    let t = Fake::new();
    let mut changed = current.clone();
    changed["address"] = json!("other@example.invalid");
    t.reply("GET", "/mail/mail-1/status", changed);
    assert!(execute(&t, action()).is_err());
    assert_eq!(t.calls.borrow().len(), 1);

    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", current.clone());
    t.bytes.borrow_mut().push_back(vec![1]);
    assert!(matches!(
        execute(&t, action()),
        Ok(Outcome::DraftNotSubmitted {
            was_uncertain: false,
            ..
        })
    ));
    assert_eq!(t.calls.borrow().len(), 2);

    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", current);
    t.bytes.borrow_mut().push_back(vec![1, 2, 3]);
    t.reply(
        "POST",
        "/mail/mail-1/send?folder=%E6%94%B6%E4%BB%B6%26%E7%AE%B1",
        json!({"sent":true}),
    );
    execute(&t, action()).unwrap();
    let calls = t.calls.borrow();
    assert_eq!(calls[1].1, "/team/space/file?path=guide.txt");
    assert_eq!(
        calls[2].2["attachments"],
        json!([{"name":"guide.txt","data":"AQID"}])
    );
}

#[test]
fn a_draft_takes_files_while_mailboxes_refresh_but_not_once_it_is_leaving() {
    let mut state = state();
    let status = state.mailbox_mut().unwrap().status.as_mut().unwrap();
    status.attachments = true;
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    state.writing = true;
    let attached = |state: &mut MailState, name: &str| {
        state.attach_space_file(name.into(), name.into(), 1);
        state.compose().unwrap().files.len()
    };
    // Mailboxes read themselves again now and then, this one too.
    for (n, island) in (1..).zip(["mail-2", "mail-1"]) {
        state.enqueue(MailAction::ReadStatus(Scope {
            island: island.into(),
            ..scope()
        }));
        assert_eq!(attached(&mut state, island), n, "{island}");
    }
    state.actions.clear();
    state.submit(false).unwrap();
    assert_eq!(attached(&mut state, "late"), 2);
}

#[test]
fn attached_files_go_with_the_letter_and_stay_within_the_limits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("报告.bin");
    std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
    let big = dir.path().join("big.bin");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(crate::attachments::MAX_FILE_BYTES as u64)
        .unwrap();
    let mut state = state();
    state.drafts.insert("mail-1".into(), Compose::new(draft()));
    // Not while the draft is left behind a letter, nor on a primary from before attachments.
    state.attach(vec![file.clone()]);
    assert!(state.compose().unwrap().files.is_empty());
    state.writing = true;
    state.attach(vec![file.clone()]);
    assert!(state.compose().unwrap().files.is_empty());
    assert_eq!(state.error.as_deref(), Some(ATTACHMENTS_NEED_UPDATE));
    state.error = None;
    state
        .mailbox_mut()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .attachments = true;
    // A folder, the same file twice, and more than 25 MB together: one file goes in.
    state.attach(vec![
        dir.path().to_path_buf(),
        file.clone(),
        file.clone(),
        big,
    ]);
    let d = state.compose().unwrap();
    assert_eq!(d.files.len(), 1);
    assert_eq!((d.files[0].name.as_str(), d.files[0].size), ("报告.bin", 3));
    assert!(!d.untouched());
    assert!(state.error.is_some());

    let draft = state.compose().unwrap().data();
    // A primary from before attachments would send the words alone: nothing leaves.
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    let refused = execute(
        &t,
        MailAction::Send {
            scope: scope(),
            draft: draft.clone(),
            revision: 1,
        },
    );
    assert_eq!(refused.err().as_deref(), Some(ATTACHMENTS_NEED_UPDATE));
    assert_eq!(t.calls.borrow().len(), 1);
    let mut current = status();
    current["attachments"] = json!(true);
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", current.clone());
    t.reply(
        "POST",
        "/mail/mail-1/send?folder=%E6%94%B6%E4%BB%B6%26%E7%AE%B1",
        json!({"sent":true}),
    );
    execute(
        &t,
        MailAction::Send {
            scope: scope(),
            draft: draft.clone(),
            revision: 1,
        },
    )
    .unwrap();
    let calls = t.calls.borrow();
    assert_eq!(
        calls[1].2["attachments"],
        json!([{"name": "报告.bin", "data": "//4A"}])
    );
    drop(calls);
    // A file gone since it was added stops the letter before it leaves.
    std::fs::remove_file(&file).unwrap();
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", current);
    assert!(matches!(
        execute(
            &t,
            MailAction::Send {
                scope: scope(),
                draft,
                revision: 1
            }
        ),
        Ok(Outcome::DraftNotSubmitted {
            was_uncertain: false,
            ..
        })
    ));
    assert_eq!(t.calls.borrow().len(), 1);
}

/// A mailbox with a long letter open that has files of these sizes.
fn opened(sizes: &[u64]) -> MailState {
    let mut state = state();
    let b = state.mailbox_mut().unwrap();
    b.status.as_mut().unwrap().attachments = true;
    b.letter = Some(Letter {
        id: "7".into(),
        subject: Some("报价".into()),
        text: "只有开头".into(),
        truncated: true,
        attachments: (1..)
            .zip(sizes)
            .map(|(n, size)| Part {
                name: format!("{n}.pdf"),
                size: *size,
            })
            .collect(),
        ..Default::default()
    });
    state
}

#[test]
fn a_forward_takes_the_whole_letter_and_its_files_along() {
    let mut state = opened(&[3, 4]);
    state.forward().unwrap();
    state.compose_mut().unwrap().to = rune::TextEdit::new("boss@example.invalid");
    // The app may be opened again before it is sent.
    let saved = state.export_drafts().to_string();
    let mut state = opened(&[]);
    state.restore_drafts(&serde_json::from_str(&saved).unwrap());
    state.submit(false).unwrap();
    let Some(MailAction::Send { draft, .. }) = state.actions.pop_front() else {
        panic!("expected a letter to send");
    };
    let action = || MailAction::Send {
        scope: scope(),
        draft: draft.clone(),
        revision: 1,
    };
    // A primary from before attachments would send the words alone: nothing leaves.
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", status());
    assert_eq!(
        execute(&t, action()).err().as_deref(),
        Some(ATTACHMENTS_NEED_UPDATE)
    );
    let mut current = status();
    current["attachments"] = json!(true);
    let t = Fake::new();
    t.reply("GET", "/mail/mail-1/status", current);
    t.reply(
        "POST",
        "/mail/mail-1/send?folder=INBOX",
        json!({"sent":true}),
    );
    execute(&t, action()).unwrap();
    let body = &t.calls.borrow()[1].2;
    assert_eq!(body["forward"], "7");
    assert_eq!(body["subject"], "Fwd: 报价");
    // The server adds the letter's words, all of them: what is open here is cut short.
    assert_eq!(body["text"], "");

    // Without plain words the laid-out ones are quoted, and those can be cut as well.
    for cut in [true, false] {
        let mut state = opened(&[]);
        let letter = state.mailbox_mut().unwrap().letter.as_mut().unwrap();
        (letter.text, letter.truncated) = (" ".into(), false);
        (letter.html_text, letter.html_truncated) = (Some("报价 100".into()), cut);
        state.forward().unwrap();
        let d = state.compose().unwrap();
        assert_eq!(d.forward.is_some(), cut);
        assert_eq!(d.text.text.ends_with("报价 100"), !cut, "{}", d.text.text);
    }
}

#[test]
fn a_forward_with_too_many_files_stays_until_some_are_taken_out() {
    let max = crate::attachments::MAX_FILE_BYTES as u64;
    let ten = "附件最多 10 个。";
    let total = "附件加起来不能超过 25 MB。";
    let opened = |sizes: &[u64], cut| {
        let mut state = opened(sizes);
        let letter = state.mailbox_mut().unwrap().letter.as_mut().unwrap();
        letter.truncated = cut;
        state
    };
    for (sizes, reason) in [(vec![1; 11], ten), (vec![max, 1], total)] {
        // A letter that goes whole keeps all its files.
        let mut state = opened(&sizes, true);
        assert_eq!(state.forward(), Err(reason.into()));
        assert!(state.compose().is_none());
        // Any other opens with all of them, and says at once that some have to go.
        let mut state = opened(&sizes, false);
        state.forward().unwrap();
        assert_eq!(state.error.as_deref(), Some(reason));
        state.compose_mut().unwrap().to = rune::TextEdit::new("boss@example.invalid");
        for save in [true, false] {
            assert_eq!(state.submit(save), Err(reason.into()));
        }
        assert!(state.actions.is_empty());
        state.compose_mut().unwrap().files.pop();
        state.submit(false).unwrap();
        let Some(MailAction::Send { draft, .. }) = state.actions.pop_front() else {
            panic!("expected a letter to send");
        };
        assert_eq!(draft.files.len(), sizes.len() - 1);
    }
    for cut in [true, false] {
        // What goes along leaves less room for files added here.
        for (sizes, reason) in [(vec![1; 10], ten), (vec![max], total)] {
            let mut state = opened(&sizes, cut);
            state.forward().unwrap();
            state.attach_space_file("guide.txt".into(), "guide.txt".into(), 1);
            assert_eq!(state.compose().unwrap().attached().count(), sizes.len());
            assert_eq!(state.error.as_deref(), Some(reason));
        }
    }
}

#[test]
fn a_forward_leaves_with_what_is_left_of_the_quote_and_the_files() {
    let mut state = opened(&[3, 1, 2]);
    let letter = state.mailbox_mut().unwrap().letter.as_mut().unwrap();
    letter.truncated = false;
    letter.text = "报价 100\n内部：成本 80".into();
    // Nobody here chose these names, and no server takes them.
    letter.attachments[1].name = format!("{}.pdf", "报".repeat(100));
    letter.attachments[2].name = " ".into();
    state.forward().unwrap();
    let d = state.compose_mut().unwrap();
    let text = d.text.text.replace("\n内部：成本 80", "");
    assert!(
        text.contains("Subject: 报价") && text.ends_with("报价 100"),
        "{text}"
    );
    d.text = rune::TextEdit::new(&text);
    d.to = rune::TextEdit::new("boss@example.invalid");
    assert_eq!(d.files.remove(0).name, "1.pdf");
    d.changed();
    // The app may be opened again before it is sent, and in another folder.
    let saved = state.export_drafts().to_string();
    let mut state = opened(&[]);
    state.mailbox_mut().unwrap().folder = "Trash".into();
    state.restore_drafts(&serde_json::from_str(&saved).unwrap());
    state.submit(false).unwrap();
    let Some(MailAction::Send { scope, draft, .. }) = state.actions.pop_front() else {
        panic!("expected a letter to send");
    };
    let action = || MailAction::Send {
        scope: scope.clone(),
        draft: draft.clone(),
        revision: 1,
    };
    let mut current = status();
    current["attachments"] = json!(true);
    let t = Fake::new();
    // The account is asked for before the letter leaves and around every file.
    for _ in 0..5 {
        t.reply("GET", "/mail/mail-1/status", current.clone());
    }
    t.bytes.borrow_mut().extend([vec![1], vec![2, 3]]);
    t.reply(
        "POST",
        "/mail/mail-1/send?folder=INBOX",
        json!({"sent":true}),
    );
    assert!(matches!(execute(&t, action()), Ok(Outcome::Sent { .. })));
    let calls = t.calls.borrow();
    let read = calls.iter().filter(|call| call.0 == "BYTES");
    assert_eq!(
        read.map(|call| call.1.as_str()).collect::<Vec<_>>(),
        [
            "/mail/mail-1/raw/7/1?folder=INBOX",
            "/mail/mail-1/raw/7/2?folder=INBOX"
        ]
    );
    let body = &calls.last().unwrap().2;
    assert_eq!(body["text"], text);
    assert!(body.get("forward").is_none());
    assert_eq!(
        body["attachments"],
        json!([
            {"name": format!("{}.pdf", "报".repeat(83)), "data": "AQ=="},
            {"name": "附件", "data": "AgM="},
        ])
    );

    // Another account signed in meanwhile: there the same number is another letter.
    let mut other = current.clone();
    other["address"] = json!("other@example.invalid");
    let t = Fake::new();
    for status in [current.clone(), current, other] {
        t.reply("GET", "/mail/mail-1/status", status);
    }
    t.bytes.borrow_mut().push_back(vec![1]);
    let Ok(Outcome::DraftNotSubmitted { error, .. }) = execute(&t, action()) else {
        panic!("expected the letter to stay");
    };
    assert_eq!(error, "邮箱账号已变化，请重新读取后操作。");
}

#[test]
fn drafts_of_every_release_load_beside_one_that_cannot_be_read() {
    // As 1.0.3 to 1.0.22 wrote them: a forward held the words alone, and a file was a path.
    let mut saved = json!({"mail-1": {
        "to": "", "cc": "", "subject": "Fwd: 报价",
        "text": "\n\n---------- Forwarded message ---------\nSubject: 报价\n\n正文",
        "reply_to": null, "draft": null, "in_reply_to": null,
        "folder": "INBOX", "account": "owner@example.invalid", "uncertain": false,
        "files": [
            {"path": "/a/guide.pdf", "name": "guide.pdf", "size": 3},
            {"path": {"space": "guide.txt"}, "name": "guide.txt", "size": 1},
        ],
    }});
    // A later version may keep a file somewhere this one does not know.
    saved["mail-2"] = saved["mail-1"].clone();
    saved["mail-2"]["files"][0]["path"] = json!({"elsewhere": "guide.pdf"});
    let mut state = MailState::default();
    state.restore_drafts(&saved);
    assert_eq!(state.drafts.keys().collect::<Vec<_>>(), ["mail-1"]);
    assert_eq!(json!(state.drafts["mail-1"].data()), saved["mail-1"]);
}

#[test]
fn compose_new_allocates_monotonic_revisions_for_draft_invalidation() {
    let mut state = state();
    let first = Compose::new(DraftData::default());
    let first_rev = first.revision;
    state.drafts.insert("mail-1".into(), first);
    let drafts_rev_1 = state.drafts_only_revision();

    let second = Compose::new(draft());
    assert!(
        second.revision > first_rev,
        "Compose::new must allocate strictly increasing revisions"
    );
    state.drafts.insert("mail-1".into(), second);
    let drafts_rev_2 = state.drafts_only_revision();
    assert_ne!(
        drafts_rev_1, drafts_rev_2,
        "replacing an untouched draft must change drafts_only_revision"
    );
}

#[test]
fn cache_revision_invalidates_on_status_folder_and_filter_changes() {
    let mut state = state();
    let rev0 = state.cache_revision();

    state
        .mailbox_mut()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .signature = "新签名".into();
    let rev1 = state.cache_revision();
    assert_ne!(
        rev0, rev1,
        "status.signature change must invalidate cache_revision"
    );

    state
        .mailbox_mut()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .pins
        .push("Archive".into());
    let rev2 = state.cache_revision();
    assert_ne!(
        rev1, rev2,
        "status.pins change must invalidate cache_revision"
    );

    state.mailbox_mut().unwrap().filter = Filter::Unread;
    let rev3 = state.cache_revision();
    assert_ne!(
        rev2, rev3,
        "mailbox filter change must invalidate cache_revision"
    );

    state.mailbox_mut().unwrap().folders = vec![Folder {
        name: "INBOX".into(),
        label: "收件箱".into(),
        role: Some("inbox".into()),
    }];
    let rev4 = state.cache_revision();
    assert_ne!(
        rev3, rev4,
        "mailbox folders change must invalidate cache_revision"
    );

    state.mailbox_mut().unwrap().folders[0].label = "Inbox Updated".into();
    let rev5 = state.cache_revision();
    assert_ne!(
        rev4, rev5,
        "folder label change with same len must invalidate cache_revision"
    );
}

#[test]
fn reply_all_preserves_rfc5322_quoted_comma_display_names() {
    let mut state = state();
    let b = state.mailbox_mut().unwrap();
    b.letter = Some(Letter {
        id: "7".into(),
        from: Some("\"Doe, Jane\" <jane@example.com>".into()),
        reply_to: "\"Doe, Jane\" <jane@example.com>".into(),
        to: vec![
            "owner@example.invalid, \"Smith, \\\"Al\\\"\" <al@example.com>".into(),
            "Carol (Sales, EMEA) <carol@example.com>".into(),
        ],
        cc: vec!["\"Yamada, Taro\" <taro@example.com>, Bob <bob@example.com>".into()],
        subject: Some("Q3 Budget".into()),
        text: "Please review.".into(),
        ..Default::default()
    });
    state.reply_all().unwrap();
    let draft = state.compose().expect("reply-all draft");
    assert_eq!(
        draft.to.text,
        "\"Doe, Jane\" <jane@example.com>, \"Smith, \\\"Al\\\"\" <al@example.com>, Carol (Sales, EMEA) <carol@example.com>"
    );
    assert_eq!(
        draft.cc.text,
        "\"Yamada, Taro\" <taro@example.com>, Bob <bob@example.com>"
    );
}

#[test]
fn search_prunes_old_non_empty_search_query_pages() {
    let mut state = state();
    let b = state.mailbox_mut().unwrap();
    b.folder = "INBOX".into();
    b.pages.insert("INBOX\0All\0".into(), Page::default());
    for i in 1..=7 {
        let query = format!("q{i}");
        state.search(query.clone());
        state.actions.clear();
        state.busy = false;
        let b = state.mailbox_mut().unwrap();
        let key = b.key();
        b.pages.insert(key, Page::default());
        b.prune_search_pages();
    }
    let b = state.mailbox().unwrap();
    // Non-search folder cache stays untouched.
    assert!(b.pages.contains_key("INBOX\0All\0"));
    // At most 4 search query pages remain, keeping the most recent queries.
    let search_keys: Vec<&String> = b
        .pages
        .keys()
        .filter(|k| k.splitn(3, '\0').nth(2).is_some_and(|q| !q.is_empty()))
        .collect();
    assert_eq!(search_keys.len(), 4);
    for recent in [
        "INBOX\0All\0q4",
        "INBOX\0All\0q5",
        "INBOX\0All\0q6",
        "INBOX\0All\0q7",
    ] {
        assert!(b.pages.contains_key(recent), "missing {recent}");
    }
    assert!(!b.pages.contains_key("INBOX\0All\0q1"));
    assert!(!b.pages.contains_key("INBOX\0All\0q2"));
    assert!(!b.pages.contains_key("INBOX\0All\0q3"));
}

#[test]
fn reply_card_mail_draft_follows_only_the_requested_letter_and_current_grant() {
    for change in [
        "ok", "revoked", "closed", "other", "draft", "changed", "stale", "during", "after",
    ] {
        let mut s = state();
        let mut granted = status();
        granted["bots"] = json!(["alpha"]);
        s.mailbox_mut().unwrap().status = Some(serde_json::from_value(granted.clone()).unwrap());
        s.card = s.current.clone();
        let t = Fake::new();
        t.reply("GET", "/mail/mail-1/status", granted.clone());
        t.reply(
            "GET",
            "/mail/mail-1/messages/1?folder=INBOX",
            json!({
                "id":if change=="changed" {"2"}else{"1"},
                "reply_to":"sender@example.invalid","subject":"Subject","text":"Hello","html":false
            }),
        );
        if change == "during" {
            granted["address"] = json!("other@example.invalid");
        }
        t.reply(
            "GET",
            "/mail/mail-1/status",
            if change == "revoked" {
                status()
            } else {
                granted
            },
        );
        let scope = s.scope().unwrap();
        s.read_letter(
            "1".into(),
            Some(CardRead {
                owner: "alpha".into(),
                proposal: Some("Proposal".into()),
            }),
        );
        let result = execute(&t, s.actions.pop_front().unwrap());
        assert!(t.calls.borrow().iter().all(|(verb, _, _)| verb == "GET"));
        if matches!(change, "revoked" | "changed" | "during") {
            assert!(result.is_err());
            continue;
        }
        match change {
            "closed" => s.card = None,
            "other" => s.read("2".into()),
            "after" => {
                let b = s.mailbox_mut().unwrap();
                b.status.as_mut().unwrap().address = Some("other@example.invalid".into());
            }
            "stale" => s.mailbox_mut().unwrap().needs_refresh = true,
            "draft" => {
                s.start_compose();
                s.compose_mut().unwrap().text = rune::TextEdit::new("My draft");
            }
            _ => {}
        }
        super::runtime::apply(
            &mut s,
            Some(&scope),
            super::runtime::Kind::Read,
            result.unwrap(),
        );
        match change {
            "ok" => {
                let draft = s.compose().unwrap();
                assert_eq!(draft.text.text, "Proposal");
                assert_eq!(draft.to.text, "sender@example.invalid");
                assert_eq!(draft.reply_to.as_deref(), Some("1"));
                assert!(s.writing);
            }
            "draft" => assert_eq!(s.compose().unwrap().text.text, "My draft"),
            _ => assert!(s.compose().is_none(), "{change}"),
        }
    }
}
