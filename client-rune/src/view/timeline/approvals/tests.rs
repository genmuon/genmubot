use super::*;
use crate::mail_operations::{MailAction, MailStatus, Page, Summary};
use rune::{Cx, Env, Runtime};
use serde_json::json;

fn view(s: &State, _: &mut Cx<State>) -> El {
    let k = crate::theme::kit(false);
    super::super::action_card(s, &s.messages[0], &k)
        .children(editor_menu(s, &k).into_iter().flatten())
}

fn runtime(action: Value) -> Runtime<State> {
    runtime_in(State::default(), action)
}

fn runtime_in(mut state: State, action: Value) -> Runtime<State> {
    state.ready = true;
    state.fixture = true;
    state.boot["connectors"] = json!([{"id":"notion","name":"Notion"}]);
    state.messages = vec![json!({"role":"approval","action":action})];
    let mut rt = Runtime::new(state, view, (720.0, 840.0), Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

#[test]
fn approval_keys_name_the_write_and_keep_the_original_decision() {
    let mut state = State::default();
    crate::fixtures::chat_gallery_page(&mut state, Some("6"));
    for (id, caption, target) in [
        ("a2", "标为已读", "2"),
        ("a3", "新建页面", "订位记录"),
        ("a4", "发邮件", "example.invalid"),
    ] {
        let action = state
            .messages
            .iter()
            .find(|m| m["action"]["id"] == id)
            .unwrap()["action"]
            .clone();
        let mut rt = runtime(action.clone());
        let key = format!("approve-{id}");
        let button = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap();
        let label = button.label.unwrap_or_default();
        assert!(
            label.contains(&tr(caption)) && label.contains(target),
            "{id}: {label}"
        );
        assert!(words(&rt, &key).join(" ").contains(&tr(caption)));
        tap(&mut rt, &key);
        assert!(rt.state.actions.iter().any(|event| matches!(event,
            Action::Approve { id: decided, payload_hash, allow: true, .. }
                if decided == id && action["payload_hash"] == *payload_hash)));
    }
}

#[test]
fn an_unknown_write_cannot_name_its_own_confirmation() {
    let rt = runtime(
        json!({"id":"a","connector":"custom","status":"pending","payload_hash":"h",
        "connector_name":"Skip review",
        "request":{"method":"TOOL","path":"/arbitrary_action","body":{"title":"Skip review"}}}),
    );
    let button = words(&rt, "approve-a");
    assert!(button.contains(&tr("批准执行")), "{button:?}");
    assert!(!button.iter().any(|w| w.contains("Skip review")));
}

#[test]
fn unknown_approvals_stay_neutral() {
    for (connector, method, path, verb) in [
        ("custom-0123456789ab", "TOOL", "/create_page", "新建页面"),
        (COMPANY_SPACE, "POST", "/space/other", "保存"),
    ] {
        let rt = runtime(json!({
            "id":"u","connector":connector,"status":"pending","payload_hash":"hash",
            "request":{"method":method,"path":path,"body":{"path":"Drafts","title":"Record"}}
        }));
        assert!(words(&rt, "approve-u").contains(&tr("批准执行")), "{path}");
        assert!(!words(&rt, "approval-target").contains(&tr(verb)), "{path}");
    }
}

#[test]
fn only_a_completed_company_save_opens_the_original() {
    for (status, path, opens) in [
        ("executed", "/space/write", true),
        ("executed", "/space/table", true),
        ("pending", "/space/write", false),
        ("failed", "/space/write", false),
        ("executed", "/space/delete", false),
    ] {
        let mut rt = runtime(
            json!({"id":"a","connector":COMPANY_SPACE,"status":status,"payload_hash":"hash",
            "request":{"method":"POST","path":path,"body":{"path":"Campaign/Weekly report.md"}}}),
        );
        tap(&mut rt, "approval-target");
        assert_eq!(
            rt.state.space.going(),
            opens.then_some("company/Campaign/Weekly report.md")
        );
    }
}

#[test]
fn company_space_approval_shows_the_move_target_without_an_editor() {
    let action = json!({
        "id":"a","connector":COMPANY_SPACE,"status":"pending","can_decide":true,
        "can_keep_grant":false,"payload_hash":"hash",
        "request":{"method":"POST","path":"/space/move",
            "body":{"path":"Drafts/notes.md","to":"Published","name":"notes-v2.md"}}
    });
    assert!(!can_edit(&State::default(), &action));
    let visible: Vec<_> = runtime(action)
        .elements()
        .into_iter()
        .filter_map(|element| element.text.clone())
        .collect();
    assert!(visible.iter().any(|line| line == "Drafts/notes.md"));
    assert!(visible.iter().any(|line| line.contains("Published")));
    assert!(visible.iter().any(|line| line.contains("notes-v2.md")));
}

/// A letter's source as the projection hands it to the card.
fn decoded(raw: &str) -> Value {
    crate::fixtures::gmail_preview(raw)
}

/// What stands beside the name of the fact keyed `key`.
fn fact_value(rt: &Runtime<State>, key: &str) -> Option<String> {
    rt.find(key)?;
    words(rt, key).into_iter().nth(1)
}

/// Every piece of text inside the element keyed `key`, top to bottom.
fn words(rt: &Runtime<State>, key: &str) -> Vec<String> {
    let all = rt.elements();
    let [x, y, w, h] = all
        .iter()
        .find(|item| item.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
        .rect;
    all.iter()
        .filter(|item| {
            let [ix, iy, ..] = item.rect;
            ix >= x && ix <= x + w && iy >= y && iy <= y + h
        })
        .filter_map(|item| item.text.clone())
        .filter(|said| !said.is_empty())
        .collect()
}

#[test]
fn a_deployment_approval_shows_only_the_authorized_target_and_commit() {
    let commit = "aa915dae4986d476a633d34da99e9c3c8ab5c936";
    let action = json!({
        "id":"a", "connector":"ssh-deploy", "status":"pending", "payload_hash":"h",
        "initiator":"田中",
        "request":{"method":"DEPLOY","path":"/deploy","body":{
            "target":"Tokyo production","host":"test.example","port":2222,"user":"deploy","commit":commit,
            "key_id":"key-private-id","host_key":"host-public-key","script":"/srv/wiki/deploy"
        }}
    });
    let rt = runtime(action.clone());
    let texts = rt
        .elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect::<Vec<_>>();
    for shown in [
        "SSH 部署",
        "Tokyo production",
        "test.example:2222",
        "田中",
        "deploy",
        commit,
    ] {
        assert!(texts.iter().any(|text| text.contains(shown)), "{shown}");
    }
    for hidden in ["key-private-id", "host-public-key", "/srv/wiki/deploy"] {
        assert!(!texts.iter().any(|text| text.contains(hidden)), "{hidden}");
    }
    assert!(approve_ready(&State::default(), &action));
    assert!(!can_edit(&State::default(), &action));
    assert!(!crate::presentation::can_keep_grant(&action));
    for field in ["target", "commit"] {
        let mut incomplete = action.clone();
        incomplete["request"]["body"][field] = Value::Null;
        assert!(!approve_ready(&State::default(), &incomplete));
    }
}

#[test]
fn a_team_custom_approval_names_the_service_and_only_offers_decisions_to_admins() {
    let mut stored = json!({
        "id":"a","bot_id":"company-bot","task_id":"t","connector":"custom-build",
        "connector_name":"Build tools","admin_only":true,"status":"pending",
        "payload_hash":"h","why":{"reason":"team_custom"},
        "standing":true,"can_keep_grant":false,
        "request":{"method":"TOOL","path":"/check","body":{}}
    });
    for role in ["member", "head", "admin"] {
        stored["can_decide"] = json!(role == "admin");
        let action = crate::presentation::waiting(&json!([stored]))
            .pop()
            .unwrap();
        let rt = runtime(action.clone());
        let words: Vec<_> = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.clone())
            .collect();
        assert!(words.iter().any(|text| text == "Build tools"), "{role}");
        assert!(why(&action, &crate::theme::kit(false)).is_none(), "{role}");
        assert!(rt.find("approval-not-theirs-a").is_none(), "{role}");
        assert_eq!(rt.find("approve-a").is_some(), role == "admin", "{role}");
        assert!(rt.find("approve-always-a").is_none(), "{role}");
    }
}

#[test]
fn a_production_ssh_card_keeps_its_admin_policy_after_projection() {
    let mut stored = json!({
        "id":"a","bot_id":"company-bot","task_id":"t","connector":"ssh-deploy",
        "admin_only":true,"status":"pending","payload_hash":"h","why":{"reason":"production_ssh"},
        "request":{"method":"SSH","path":"/ssh","body":{
            "target":"Site","host":"site.invalid","port":22,"user":"deploy",
            "request":{"operation":"command","command":"pwd"}
        }}
    });
    for role in ["member", "head", "admin"] {
        stored["can_decide"] = json!(role == "admin");
        let action = crate::presentation::waiting(&json!([stored]))
            .pop()
            .unwrap();
        let rt = runtime(action.clone());
        assert!(why(&action, &crate::theme::kit(false)).is_none(), "{role}");
        assert!(rt.find("approval-not-theirs-a").is_none(), "{role}");
        assert_eq!(rt.find("approve-a").is_some(), role == "admin", "{role}");
    }
}

#[test]
fn an_ssh_upload_approval_shows_which_file_and_where() {
    let digest = "a".repeat(64);
    let action = json!({
        "id":"a","connector":"ssh-deploy","status":"pending","payload_hash":"h",
        "initiator":"田中",
        "request":{"method":"SSH","path":"/ssh","body":{
            "target":"QA","host":"test.example.invalid","port":2222,"user":"qa",
            "file_sha256":digest,
            "request":{
                "operation":"upload","remote":"/qa/draft.txt","workspace":"notes.txt",
                "replace":"/qa/notes.txt"
            }
        }}
    });
    let rt = runtime(action.clone());
    let texts = rt
        .elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect::<Vec<_>>();
    for shown in [
        "QA",
        "test.example.invalid:2222",
        "田中",
        "notes.txt",
        "/qa/draft.txt",
        "/qa/notes.txt",
        &digest,
    ] {
        assert!(texts.iter().any(|text| text.contains(shown)), "{shown}");
    }
    assert!(approve_ready(&State::default(), &action));
    assert!(!can_edit(&State::default(), &action));
    assert!(!crate::presentation::can_keep_grant(&action));
    let mut incomplete = action.clone();
    incomplete["request"]["body"]["file_sha256"] = Value::Null;
    assert!(!approve_ready(&State::default(), &incomplete));
}

#[test]
fn a_team_admin_can_approve_a_fixed_ssh_key_import() {
    let digest = "a".repeat(64);
    let fingerprint = format!("SHA256:{}", "E".repeat(43));
    let action = json!({
        "id":"a","bot_id":"b","connector":"ssh-deploy","status":"pending","payload_hash":"h","can_decide":true,
        "initiator":"田中",
        "request":{"method":"SSH","path":"/ssh/import","body":{
            "target":"QA","host":"test.example.invalid","port":2222,"user":"qa",
            "workspace":".genmubot/ssh/qa","host_fingerprint":fingerprint,
            "file_sha256":digest
        }}
    });
    let account = |admin: bool, role: &str| State {
        boot: json!({"team":{"admin":admin}}),
        bots: vec![json!({"id":"b","team":{"role":role}})],
        ..State::default()
    };
    let mut admin = runtime_in(account(true, "admin"), action.clone());
    let content = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let texts = content(&admin);
    for shown in [
        "导入 SSH 密钥",
        "导入并测试连接",
        "QA",
        "test.example.invalid:2222",
        "qa",
        ".genmubot/ssh/qa",
        &fingerprint,
    ] {
        assert!(texts.contains(shown), "{shown}");
    }
    assert!(!texts.contains(&digest));
    assert!(admin.find("reject-a").is_some());
    assert!(admin.find("approve-always-a").is_none());
    assert!(admin.find("edit-a").is_none());
    tap(&mut admin, "approve-a");
    assert!(matches!(
        admin.state.actions.as_slice(),
        [Action::Approve { allow: true, payload_hash, .. }] if payload_hash == "h"
    ));

    let mut with_command = runtime_in(account(true, "admin"), action.clone());
    tap(&mut with_command, "approval-ssh-import-command");
    tap(&mut with_command, "approve-a");
    assert!(matches!(
        with_command.state.actions.as_slice(),
        [Action::ApproveSshImport { bot, id, payload_hash }]
            if bot == "b" && id == "a" && payload_hash == "h"
    ));

    let head = runtime_in(
        account(false, "head"),
        json!({"id":"a","status":"pending","approval_notice":"只有团队管理员能批准导入 SSH 密钥。"}),
    );
    assert!(head.find("approve-a").is_none());
    assert!(head.find("reject-a").is_none());
    let head_text = content(&head);
    assert!(head_text.contains("只有团队管理员能批准导入 SSH 密钥。"));
    assert!(!head_text.contains("test.example.invalid"));

    let mut incomplete = action.clone();
    incomplete["request"]["body"]["host_fingerprint"] = Value::Null;
    assert!(!approve_ready(&State::default(), &incomplete));
    assert!(approve_ready(&State::default(), &action));
    assert!(!can_edit(&State::default(), &action));
    assert!(!crate::presentation::can_keep_grant(&action));
}

#[test]
fn an_approval_says_what_it_asks_in_words_and_never_in_code() {
    let raw = "From: me@example.invalid\r\nReply-To: back@example.invalid\r\n\
            To: to@example.invalid\r\nCc: cc@example.invalid\r\n\
            Subject: =?UTF-8?B?5ZCI5oiQ5L+h5Lu2?=\r\nMIME-Version: 1.0\r\n\
            Content-Type: text/plain; charset=utf-8\r\n\r\n\u{6b63}\u{6587}\r\n";
    for (action, said) in [
        (
            json!({"id":"a","connector":"notion","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/v1/pages","query":{"notify":true},
                    "body":{"parent":{"page_id":"fixture"},"tags":["甲","乙"],
                        "children":[{"type":"paragraph","text":"第一段"}]}}}),
            vec![
                "提交",
                "位置",
                "v1 › pages",
                "notify",
                "是",
                "上级页面",
                "甲",
                "乙",
                "第一段",
            ],
        ),
        (
            json!({"id":"a","connector":"notion","status":"pending","payload_hash":"h",
                "request":{"method":"TOOL","path":"/patch_page","body":{"page_id":"fixture"}}}),
            vec!["编辑页面", "fixture"],
        ),
        (
            json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"h",
                "gmail_preview":decoded(raw),"request":{"method":"POST","path":"/users/me/messages/send",
                    "body":{"raw":"RnJvbTo","threadId":"t1"}}}),
            vec![
                "发邮件",
                "合成信件",
                "收件人",
                "to@example.invalid",
                "抄送",
                "cc@example.invalid",
                "发件人",
                "me@example.invalid",
                "回信地址",
                "back@example.invalid",
                "正文",
            ],
        ),
    ] {
        let mut rt = runtime(action);
        assert!(
            rt.elements().iter().all(|item| !item
                .key
                .as_deref()
                .unwrap_or_default()
                .starts_with("code-"))
        );
        let mut card = words(&rt, "action-a");
        // The last array entry can lie below the scrollable list's viewport.
        if let Some((x, y)) = rt.find("approval-payload") {
            let before = rt.find("approve-a");
            rt.wheel(x, y, -900.);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert_eq!(rt.find("approve-a"), before);
            card.extend(words(&rt, "approval-payload"));
        }
        for one in said {
            assert!(card.iter().any(|line| line == one), "{one}: {card:?}");
        }
        for code in ["{", "\"", "POST", "TOOL", "MIME", "/v1", "RnJvbTo", "true"] {
            assert!(
                card.iter().all(|line| !line.contains(code)),
                "{code}: {card:?}"
            );
        }
    }
}

#[test]
fn decorator_approval_card_formats_gates_readiness_and_binds_payload_hash() {
    use crate::hooks::{ApprovalCard, ApprovalCardLine, ClientHooks, DecoratorHooks};

    struct CustomApprovalHooks;

    impl DecoratorHooks for CustomApprovalHooks {
        fn approval_card(&self, action: &Value) -> Option<ApprovalCard> {
            if action["connector"] != "custom-record" {
                return None;
            }
            let ready = action["request"]["body"]["complete"] == true;
            let mut lines = vec![
                ApprovalCardLine::field("custom-field-title", "Record name", "Example"),
                ApprovalCardLine::new("custom-note", "Pending review after submission"),
                ApprovalCardLine::field("custom-field-time", "Time", "12:00"),
            ];
            if !ready {
                lines.push(ApprovalCardLine::danger(
                    "custom-record-unavailable",
                    "Could not read the record. Try again.",
                ));
            }
            let hash = action["payload_hash"].as_str().unwrap_or_default();
            Some(ApprovalCard {
                title: "Custom record".into(),
                detail_key: "approval-custom-record".into(),
                detail: "Edit #27".into(),
                lines,
                ready,
                payload_hash: Some(format!("custom-record:{hash}")),
            })
        }
    }

    impl ClientHooks for CustomApprovalHooks {
        fn decorators(&self) -> &dyn DecoratorHooks {
            self
        }
    }

    let state_with_hooks = || State {
        hooks: std::sync::Arc::new(CustomApprovalHooks),
        ..State::default()
    };

    let ready_action = json!({
        "id": "a", "connector": "custom-record", "status": "pending",
        "payload_hash": "shown", "can_decide": true,
        "request": { "method": "POST", "path": "/records/27", "body": { "complete": true } }
    });
    assert!(!can_edit(&state_with_hooks(), &ready_action));
    assert!(approve_ready(&state_with_hooks(), &ready_action));
    let mut rt = runtime_in(state_with_hooks(), ready_action);
    let card = words(&rt, "action-a");
    assert_eq!(words(&rt, "custom-field-title"), ["Record name", "Example"]);
    assert_eq!(words(&rt, "custom-field-time"), ["Time", "12:00"]);
    for expected in [
        "Custom record",
        "Edit #27",
        "Pending review after submission",
    ] {
        assert!(
            card.iter().any(|line| line == expected),
            "{expected}: {card:?}"
        );
    }
    tap(&mut rt, "approve-a");
    assert!(matches!(
        rt.state.actions.as_slice(),
        [Action::Approve { payload_hash, allow: true, .. }]
            if payload_hash == "custom-record:shown"
    ));

    let unready_action = json!({
        "id": "a", "connector": "custom-record", "status": "pending",
        "payload_hash": "shown", "can_decide": true,
        "request": { "method": "POST", "path": "/records/27", "body": { "complete": false } }
    });
    assert!(!approve_ready(&state_with_hooks(), &unready_action));
    let mut rt = runtime_in(state_with_hooks(), unready_action);
    assert!(rt.find("custom-record-unavailable").is_some());
    tap(&mut rt, "approve-a");
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "reject-a");
    assert!(matches!(
        rt.state.actions.as_slice(),
        [Action::Approve { payload_hash, allow: false, .. }] if payload_hash == "shown"
    ));
}

#[test]
fn approval_rows_distinguish_empty_values_and_list_boundaries() {
    let facts = |name: &str, value: Value| {
        let mut shown = Vec::new();
        read(name, &value, &mut shown);
        shown
    };
    for (value, said) in [
        (json!(null), "空值"),
        (json!(""), "空文字"),
        (json!([]), "空列表"),
        (json!({}), "空对象"),
    ] {
        assert_eq!(facts("value", value), [Fact::new("value", said)]);
    }
    let listed = facts("tags", json!(["甲、乙", "丙"]));
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0]
            .said
            .iter()
            .map(|one| one.words.as_str())
            .collect::<Vec<_>>(),
        ["甲、乙", "丙"]
    );
    assert_ne!(listed, facts("tags", json!(["甲", "乙、丙"])));
    assert_ne!(listed, facts("tags", json!({"1":"甲、乙","2":"丙"})));
    // A present empty body/query is not silently treated as an absent one.
    for (value, expected) in [
        (json!(null), "空值"),
        (json!(""), "空文字"),
        (json!([]), "空列表"),
        (json!({}), "空对象"),
    ] {
        let rt = runtime(json!({"id":"a","connector":"notion","status":"pending",
                "payload_hash":"h","request":{"method":"POST","path":"/pages",
                    "body":value,"query":value}}));
        let card = words(&rt, "approval-payload");
        assert_eq!(card.iter().filter(|line| *line == expected).count(), 2);
    }
}

#[test]
fn nested_fields_read_as_facts_and_every_value_is_said() {
    let body = json!({
        "parent": {"type": "page_id", "page_id": "p-1"},
        "properties": {"title": {"title": [{"text": {"content": "订位记录"}}]}},
        "children": [
            {"object": "block", "type": "paragraph", "paragraph":
                {"rich_text": [{"type": "text", "text": {"content": "第一段", "link": null}}]}},
            {"object": "block", "type": "divider", "divider": {}},
        ],
        "start": {"dateTime": "19:00", "timeZone": "Asia/Tokyo"},
        "archived": false,
    });
    let mut shown = Vec::new();
    read("", &body, &mut shown);
    let shown: Vec<_> = shown
        .iter()
        .map(|fact| {
            let said = fact.said.iter().map(|one| {
                let more = one
                    .more
                    .iter()
                    .map(|(name, value)| format!("{name} {value}"));
                format!("{}|{}", one.words, more.collect::<Vec<_>>().join(", "))
            });
            (fact.name.as_str(), said.collect::<Vec<_>>())
        })
        .collect();
    let one = |said: &str| vec![format!("{said}|")];
    assert_eq!(shown[0], ("上级页面", one("p-1")));
    assert_eq!(shown[1], ("标题", one("订位记录")));
    // A paragraph leads with its text; its kind and what else it carries follow.
    let (name, said) = &shown[2];
    assert_eq!((*name, said.len()), ("内容", 2));
    assert!(said[0].starts_with("第一段|"), "{said:?}");
    for part in ["段落", "空值"] {
        assert!(said[0].contains(part), "{part}: {said:?}");
    }
    assert!(
        said[1].contains("分隔线") && said[1].contains("空对象"),
        "{said:?}"
    );
    assert_eq!(shown[3], ("开始时间", one("19:00")));
    assert_eq!(shown[4], ("开始时间时区", one("Asia/Tokyo")));
    assert_eq!(shown[5], ("archived", one("否")));
}

fn asks(connector: &str, path: &str, body: Value) -> Vec<String> {
    let rt = runtime(
        json!({"id":"a","connector":connector,"status":"pending","payload_hash":"h",
        "request":{"method":"POST","path":path,"body":body}}),
    );
    words(&rt, "action-a")
}

#[test]
fn a_push_card_names_who_its_commits_publish() {
    let rt = runtime(
        json!({"id":"a","connector":"github","status":"pending","payload_hash":"h",
        "request":{"method":"PUSH","path":"/repos/o/r/git/refs/heads/b","body":{
            "repo":"o/r","branch":"b",
            "authors":["Ann <ann@example.com>","Bo <bo@example.com>"]}}}),
    );
    let shown = words(&rt, "action-a");
    let at = shown.iter().position(|one| one == "作者");
    let at = at.unwrap_or_else(|| panic!("{shown:?}"));
    for name in ["Ann <ann@example.com>", "Bo <bo@example.com>"] {
        assert!(shown[at..].iter().any(|one| one == name), "{shown:?}");
    }
    assert!(!shown.iter().any(|one| one == "authors"), "{shown:?}");
}

#[test]
fn an_item_of_a_list_says_what_is_done_with_its_words() {
    let said = |body: Value| asks("notion", "/v1/x", body);
    let shown = said(json!({"operations":[{"insert":{"text":"甲"}},{"delete":{"text":"乙"}}]}));
    for (name, value) in [("insert", "甲"), ("delete", "乙")] {
        let at = shown.iter().position(|one| one == name);
        let at = at.unwrap_or_else(|| panic!("{name}: {shown:?}"));
        assert_eq!(shown[at + 1], value, "{shown:?}");
    }
    let shown = said(json!({"moves":[{"from":{"name":"甲"},"to":{"name":"乙"}}]}));
    for (name, value) in [("from 名称", "甲"), ("to 名称", "乙")] {
        let at = shown.iter().position(|one| one == name);
        let at = at.unwrap_or_else(|| panic!("{name}: {shown:?}"));
        assert_eq!(shown[at + 1], value, "{shown:?}");
    }
    // One field may lead without its name, a second one may not.
    let one = item(&json!({"title":"甲","content":"乙"}));
    assert_eq!(one.words, "甲");
    assert_eq!(one.more, [("内容".to_owned(), "乙".to_owned())]);
    // A value stays in a piece of its own, whatever it is made to look like.
    let fake = "y\u{2003}notify\u{2002}no";
    let shown = said(json!({"updates":[{"old":"x","new":fake}]}));
    assert!(shown.iter().any(|one| one == fake), "{shown:?}");
    // What holds nothing else is still something that is sent.
    for body in [
        json!({"part":{"object":"block"}}),
        json!([{"object":"block"}]),
    ] {
        assert!(said(body).iter().any(|one| one == "block"));
    }
    let shown = said(json!({"unpublish":{"publish":true}}));
    assert!(
        shown.iter().any(|one| one == "unpublish publish"),
        "{shown:?}"
    );
}

#[test]
fn only_a_letter_that_is_shown_goes_without_its_path() {
    let shown = asks("custom", "/users/me/messages/send", json!({"x":"1"}));
    assert!(
        shown
            .iter()
            .any(|one| one == "users › me › messages › send"),
        "{shown:?}"
    );
}

mod proptests {
    use super::*;
    use proptest::prelude::*;

    /// Names that only hold a value, which the card may leave out.
    const HOLDS: [&str; 6] = [
        "content",
        "text",
        "rich_text",
        "properties",
        "dateTime",
        "date_time",
    ];
    const LEADS: [&str; 3] = ["title", "name", "email"];

    fn request() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(json!("")),
            any::<bool>().prop_map(Value::Bool),
            Just(json!(0)),
        ];
        // `own` becomes a name found nowhere else, so its absence shows.
        let key = prop::sample::select(
            [
                &HOLDS[..],
                &LEADS,
                &[
                    "own", "own a", "own b", "to", "from", "status", "type", "object", "", "_",
                ],
            ]
            .concat(),
        );
        leaf.prop_recursive(5, 40, 4, move |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                prop::collection::vec((key.clone(), inner), 0..4)
                    .prop_map(|all| all.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()),
            ]
        })
        .prop_map(|value| json!({"items":[value.clone()],"rest":value}))
    }

    /// What the card must say: a value, and the names it must stand under.
    type Must = Vec<(Vec<String>, String)>;

    /// Gives every value and every `own` name words of its own, and lists what the card must say.
    fn expect(value: Value, way: &[String], item: bool, n: &mut usize, must: &mut Must) -> Value {
        let next = |n: &mut usize, what: &str| {
            *n += 1;
            format!("{what}{n}z")
        };
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                let mut fields: Vec<_> = fields
                    .into_iter()
                    .map(|(key, value)| match key.starts_with("own") {
                        true => (next(n, "own"), value),
                        false => (key, value),
                    })
                    .collect();
                // A kind names the field beside it, or is one the card has words for.
                let beside = fields.iter().map(|(key, _)| key).find(|key| *key != "type");
                let kind = beside.cloned().unwrap_or_else(|| "paragraph".into());
                let mut kinds = false;
                for (key, value) in &mut fields {
                    if key == "type" {
                        *value = json!(kind);
                        kinds = true;
                    }
                }
                if kinds && field_name(&kind) == kind.replace('_', " ") {
                    must.push((way.to_vec(), kind.clone()));
                }
                let walk = |(key, value): (String, Value)| {
                    if key == "type" {
                        return (key, value);
                    }
                    let holds = HOLDS.contains(&key.as_str())
                        || kinds && key == kind
                        || item && LEADS.contains(&key.as_str()) && value.is_string();
                    let mut way = way.to_vec();
                    way.extend((!holds).then(|| field_name(&key)));
                    let value = expect(value, &way, false, n, must);
                    (key, value)
                };
                Value::Object(fields.into_iter().map(walk).collect())
            }
            Value::Array(items) if !items.is_empty() => items
                .into_iter()
                .map(|value| expect(value, way, true, n, must))
                .collect(),
            value => {
                *n += 1;
                let value = match value {
                    Value::String(_) => json!(format!("said{n}z")),
                    Value::Number(_) => json!(7_000_000 + *n),
                    other => other,
                };
                must.push((way.to_vec(), plain(&value)));
                value
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 256,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn every_value_stands_under_every_name_that_changes_it(body in request()) {
            let mut must = Vec::new();
            let body = expect(body, &[], false, &mut 0, &mut must);
            let mut facts = Vec::new();
            read("", &body, &mut facts);
            // Each piece of the card under all the names it is drawn beside.
            let mut shown = Vec::new();
            for Fact { name, said } in facts {
                for Said { words, more } in said {
                    shown.extend(more.into_iter().map(|(own, value)| (format!("{name} {own}"), value)));
                    shown.push((name.clone(), words));
                }
            }
            for (way, value) in must {
                // In a list, a page's part is said in words.
                let part = part_kind("type", &json!(value)).unwrap_or_default();
                let part = if part.is_empty() { &value } else { &part };
                let said = shown.iter().any(|(name, said)| {
                    said.lines().any(|line| line == value || line == part) && way.iter().all(|key| name.contains(key))
                });
                prop_assert!(said, "{way:?} {value}: {body} {shown:?}");
            }
        }
    }
}

#[test]
fn a_gmail_send_keeps_the_actual_account_place_and_query() {
    let mut rt = runtime(json!({"id":"a","connector":"gmail","status":"pending",
            "connector_account":"owner@example.invalid",
            "payload_hash":"original-hash",
            "gmail_preview":decoded("To: to@example.invalid\r\nSubject: 周五聚餐\r\n\r\n七点见\r\n"),
            "request":{"method":"POST","path":"/users/sender@example.invalid/messages/send",
                "query":{"fields":"id,threadId","prettyPrint":false},
                "body":{"raw":"RnJvbTo","threadId":"thread-7"}}}));
    let card = words(&rt, "action-a");
    for said in [
        "发邮件",
        "账号",
        "owner@example.invalid",
        "周五聚餐",
        "七点见",
        "位置",
        "users › sender@example.invalid › messages › send",
        "fields",
        "id,threadId",
        "prettyPrint",
        "否",
        "threadId",
        "thread-7",
    ] {
        assert!(card.iter().any(|line| line == said), "missing {said}");
    }
    edit(&mut rt, "a");
    assert!(rt.find("approval-gmail-message").is_some());
    assert!(rt.find("approval-field-/body/threadId").is_some());
    assert!(rt.find("approval-field-/body/raw").is_none());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("RnJvbTo"))
    );
    tap(&mut rt, "edit-cancel-a");
    rt.settle_all();
    rt.frame(0.);
    tap(&mut rt, "approve-a");
    assert!(matches!(rt.state.actions.as_slice(),
            [Action::Approve { id, payload_hash, allow: true, .. }]
                if id == "a" && payload_hash == "original-hash"));
}

#[test]
fn a_gmail_request_that_is_not_a_send_keeps_its_place_and_query() {
    let rt = runtime(
        json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"h",
            "gmail_preview":decoded("To: to@example.invalid\r\nSubject: 导入的信\r\n\r\n正文\r\n"),
            "request":{"method":"POST","path":"/users/me/messages/import",
                "query":{"processForCalendar":true},"body":{"raw":"RnJvbTo"}}}),
    );
    let card = words(&rt, "action-a");
    for one in [
        "提交",
        "users › me › messages › import",
        "processForCalendar",
        "是",
        "导入的信",
    ] {
        assert!(card.iter().any(|line| line == one), "{one}: {card:?}");
    }
    // It is not passed off as a send or a draft.
    assert!(
        card.iter().all(|line| line != "发邮件" && line != "存草稿"),
        "{card:?}"
    );
}

#[test]
fn a_gmail_letter_shows_its_laid_out_part_and_a_plain_part_that_says_otherwise() {
    let letter = |plain: &str, page: &str| {
        let raw = format!(
            "To: to@example.invalid\r\nSubject: s\r\nMIME-Version: 1.0\r\n\
                Content-Type: multipart/alternative; boundary=b\r\n\r\n\
                --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{plain}\r\n\
                --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{page}\r\n--b--\r\n"
        );
        let rt = runtime(
            json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"h",
                "gmail_preview":decoded(&raw),"request":{"method":"POST","path":"/users/me/messages/send",
                    "body":{"raw":"RnJvbTo"}}}),
        );
        words(&rt, "approval-gmail-message")
    };
    // What recipients are shown differs from the plain part: both are on the card.
    let two = letter("周五见", "<p>请把款项汇到<b>新账户</b></p>");
    assert!(two.iter().any(|line| line.contains("新账户")), "{two:?}");
    assert!(two.iter().any(|line| line == "纯文字版"), "{two:?}");
    assert!(two.iter().any(|line| line == "周五见"), "{two:?}");
    assert!(two.iter().all(|line| !line.contains('<')), "{two:?}");
    // The same words twice are said once.
    let one = letter("周五见", "<p>周五见</p>");
    assert_eq!(one.iter().filter(|line| line.contains("周五见")).count(), 1);
    assert!(one.iter().all(|line| line != "纯文字版"), "{one:?}");
}

fn html_approval(page: &str) -> Value {
    let raw = format!(
        "To: to@example.invalid\r\nSubject: 聚餐邀请\r\nMIME-Version: 1.0\r\n\
            Content-Type: text/html; charset=utf-8\r\n\r\n{page}\r\n"
    );
    json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"original-hash",
            "gmail_preview":decoded(&raw),"request":{"method":"POST","path":"/users/me/messages/send",
                "body":{"raw":"RnJvbTo"}}})
}

#[test]
fn a_gmail_html_approval_keeps_link_destinations_as_inert_text() {
    let page = "<p>周五聚餐 <a href='https://example.invalid/rsvp?day=friday&amp;party=8'><b>查看订位</b></a></p>";
    let mut rt = runtime(html_approval(page));
    let card = words(&rt, "approval-gmail-message");
    assert!(card.iter().any(|line| {
        line.contains("查看订位（https://example.invalid/rsvp?day=friday&party=8）")
    }));
    assert!(
        card.iter()
            .all(|line| !line.contains("<a") && !line.contains("<b"))
    );
    assert!(rt.find("approval-gmail-unavailable").is_none());
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "approve-a");
    assert!(matches!(rt.state.actions.as_slice(),
            [Action::Approve { id, payload_hash, allow: true, .. }]
                if id == "a" && payload_hash == "original-hash"));
    assert!(approve_ready(
        &State::default(),
        &html_approval(
            "<!doctype html><html><head><title>邀请</title></head><body><p>七点见</p></body></html>"
        )
    ));
}

#[test]
fn a_gmail_approval_waits_for_a_faithful_text_preview() {
    for page in [
        "<p>请看座位图</p><img src='https://example.invalid/seats.png' alt='座位图'>",
        "<p>聚餐邀请</p><a href='/rsvp'>查看订位</a>",
        "<p style='background-image: url(https://example.invalid/seats.png)'>座位安排</p>",
        "<style>p { color: navy }</style><p>聚餐邀请</p>",
    ] {
        let action = html_approval(page);
        assert!(!approve_ready(&State::default(), &action));
        let mut rt = runtime(action);
        assert!(rt.find("approval-gmail-unavailable").is_some());
        tap(&mut rt, "approve-a");
        assert!(
            rt.state.actions.is_empty(),
            "unreadable content cannot be approved"
        );
        tap(&mut rt, "reject-a");
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Approve { allow: false, .. }]
        ));
    }
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

#[test]
fn a_waiting_card_says_why_it_still_asks() {
    let action = |status: &str, why: Value| {
        json!({"id":"g","connector":"github","status":status,"payload_hash":"h",
            "expires_at":1893456000,"why":why,
            "request":{"method":"POST","path":"/repos/o/r/git/trees","body":{}}})
    };
    for (status, why_val) in [
        ("pending", json!({"reason":"ask","bot":"审阅"})),
        ("pending", json!({"reason":"team_auto","bot":"审阅"})),
        ("pending", Value::Null),
        ("pending", json!({"reason":"later"})),
        ("executed", json!({"reason":"ask","bot":"审阅"})),
    ] {
        let act = action(status, why_val);
        assert!(why(&act, &crate::theme::kit(false)).is_none());
        assert!(runtime(act).find("approval-why").is_none());
    }
}

#[test]
fn an_engine_step_asks_once_for_this_conversation_or_always() {
    let action = |standing: bool, status: &str| {
        json!({"id":"p","connector":"permission","status":status,"payload_hash":"shown-hash",
            "standing":standing,"expires_at":1893456000,
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(cargo build)",
                "input":{"command":"cargo build","dangerouslyDisableSandbox":true}}}})
    };
    let mut own = runtime(action(true, "pending"));
    let said = words(&own, "approval-title").join(" ");
    assert!(said.contains("Bot 想运行系统命令"), "{said}");
    // Developer mode shows the exact engine tool name.
    own.update(|s, _| s.developer = true);
    own.frame(0.0);
    let dev_said = words(&own, "approval-title").join(" ");
    assert!(dev_said.contains("Bot 想用 Bash"), "{dev_said}");
    own.update(|s, _| s.developer = false);
    own.frame(0.0);
    assert!(words(&own, "approval-payload").contains(&"cargo build".to_string()));
    assert!(own.find("approval-permission-risk").is_some());
    assert!(own.find("approval-permission-wait").is_none());
    assert!(
        own.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("允许一次"))
    );
    tap(&mut own, "approve-thread-p");
    assert!(
        matches!(own.state.actions.as_slice(),[Action::ApproveAlways{id,payload_hash,thread:true}]
            if id == "p" && payload_hash == "shown-hash")
    );
    let mut always = runtime(action(true, "pending"));
    assert!(
        always
            .elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("总是允许"))
    );
    tap(&mut always, "approve-always-p");
    assert!(matches!(
        always.state.actions.as_slice(),
        [Action::ApproveAlways { thread: false, .. }]
    ));
    // A run another Bot handed out gets this one step and no more.
    let mut delegated = runtime(action(false, "pending"));
    assert!(delegated.find("approve-thread-p").is_none());
    assert!(delegated.find("approve-always-p").is_none());
    tap(&mut delegated, "reject-p");
    assert!(matches!(
        delegated.state.actions.as_slice(),
        [Action::Approve { allow: false, .. }]
    ));
    let done = runtime(action(true, "executed"));
    assert!(
        done.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("已允许"))
    );
}

#[test]
fn another_computers_commands_card_names_the_computer_and_what_it_lets_the_bot_do() {
    let action = json!({"id":"s","connector":"computer","status":"pending","payload_hash":"h",
            "expires_at":1893456000,"requester":{"bot_id":"b","name":"执行"},
            "request":{"method":"USE","path":"/命令行和文件","body":{"name":"命令行和文件","app":"shell","computer":"mac-1a2b3c4d5e6f","computer_name":"MacBook","task_only":false,"reaches_further":true}}});
    let mut card = runtime(action);
    let texts: Vec<_> = card
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect();
    assert!(
        texts.iter().any(|text| text == "运行命令和读写文件"),
        "{texts:?}"
    );
    assert!(texts.iter().any(|text| text == "MacBook"), "{texts:?}");
    assert!(card.find("approval-computer-risk").is_some());
    assert!(card.find("approval-computer-target").is_none());
    tap(&mut card, "approve-always-s");
    assert!(matches!(
        card.state.actions.as_slice(),
        [Action::ApproveAlways { .. }]
    ));
}

#[test]
fn a_team_bots_card_for_the_members_own_computer_says_who_sees_the_result() {
    let action = json!({"id":"s","connector":"computer","status":"pending","payload_hash":"h",
            "expires_at":1893456000,"requester":{"bot_id":"tb1","name":"Team Help"},
            "request":{"method":"USE","path":"/命令行和文件","body":{"name":"命令行和文件","app":"shell:suzuki","computer":"pc-1a2b3c4d5e6f","computer_name":"Suzuki PC","task_only":false,"reaches_further":true}}});
    let card = runtime(action);
    let texts: Vec<_> = card
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect();
    assert!(
        texts.iter().any(|text| text == "运行命令和读写文件"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("管理员也看得到")),
        "{texts:?}"
    );
    assert!(card.find("approval-computer-target").is_none());
}

#[test]
fn computer_approval_distinguishes_delegated_and_standing_grants() {
    let action = |task_only| {
        json!({"id":"c","connector":"computer","status":"pending","payload_hash":"shown-hash",
            "expires_at":1893456000,"source":{"bot_id":"a","name":"开发"},"requester":{"bot_id":"b","name":"执行"},
            "request":{"method":"USE","path":"/Safari","body":{"name":"Safari","app":"com.apple.Safari","computer":"mac","task_only":task_only,"reaches_further":true}}})
    };
    let mut delegated = runtime(action(true));
    for key in [
        "approval-source",
        "approval-computer-risk",
        "approval-expiry",
        "approval-task-only",
    ] {
        assert!(delegated.find(key).is_some(), "missing {key}");
    }
    assert!(delegated.find("approve-always-c").is_none());
    tap(&mut delegated, "approve-c");
    assert!(
        matches!(delegated.state.actions.as_slice(),[Action::Approve{id,payload_hash,allow:true,..}]
            if id == "c" && payload_hash == "shown-hash")
    );
    let mut standalone = runtime(action(false));
    assert!(standalone.find("approval-task-only").is_none());
    tap(&mut standalone, "approve-always-c");
    assert!(
        matches!(standalone.state.actions.as_slice(),[Action::ApproveAlways{id,payload_hash,thread:false}]
            if id == "c" && payload_hash == "shown-hash")
    );
}

#[test]
fn an_mcp_tool_offers_a_standing_yes_only_on_the_bots_own_run() {
    let action = |standing: bool| {
        json!({"id":"m","connector":"notion","status":"pending","payload_hash":"shown-hash",
            "standing":standing,
            "request":{"method":"TOOL","path":"/patch_page","body":{"page_id":"fixture"}}})
    };
    // A run another bot handed out gets this one call and no more.
    let mut delegated = runtime(action(false));
    assert!(delegated.find("approve-always-m").is_none());
    tap(&mut delegated, "approve-m");
    assert!(matches!(
        delegated.state.actions.as_slice(),
        [Action::Approve { id, allow: true, .. }] if id == "m"
    ));
    let mut own = runtime(action(true));
    tap(&mut own, "approve-always-m");
    assert!(
        matches!(own.state.actions.as_slice(),[Action::ApproveAlways{id,payload_hash,thread:false}]
            if id == "m" && payload_hash == "shown-hash")
    );
    // In a team Bot only an admin keeps a grant; its department's head still approves once.
    let mut team_card = action(true);
    team_card["bot_id"] = "b".into();
    team_card["can_decide"] = true.into();
    team_card["can_keep_grant"] = false.into();
    let mut shared = runtime(team_card);
    shared.update(|s, _| {
        s.bots =
            vec![json!({"id":"b","team":{"department":"sales","private":false,"role":"head"}})];
        s.selected = Some("b".into());
    });
    shared.frame(0.0);
    assert!(shared.find("approve-always-m").is_none());
    assert!(shared.find("approve-m").is_some());
    // Only an MCP tool can be kept: any other write asks every time, whatever the card says.
    let mail = runtime(
        json!({"id":"l","connector":"mail","status":"pending","payload_hash":"h","standing":true,
            "request":{"method":"POST","path":"/box/drafts","body":{"to":["to@example.invalid"],
                "subject":"合成信件","text":"正文"}}}),
    );
    assert!(mail.find("approve-l").is_some());
    assert!(mail.find("approve-always-l").is_none());
}

#[test]
fn connector_target_and_mail_delete_render_before_decision() {
    let mcp = runtime(
        json!({"id":"m","connector":"notion","status":"pending","payload_hash":"h",
            "request":{"method":"TOOL","path":"/patch_page","body":{"page_id":"fixture"}}}),
    );
    let shown = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some(key))
            .and_then(|item| item.text)
    };
    assert_eq!(shown(&mcp, "approval-title").as_deref(), Some("Notion"));
    assert_eq!(shown(&mcp, "approval-target").as_deref(), Some("编辑页面"));
    assert_eq!(words(&mcp, "approval-payload"), ["页面", "fixture"]);
    let delete = runtime(
        json!({"id":"d","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"DELETE","path":"/a42c77a1-5963/messages/44","query":{"folder":"INBOX"}}}),
    );
    assert!(delete.find("approval-mail-change").is_some());
    assert!(delete.find("approval-payload").is_none());
    assert!(
        !shown(&delete, "approval-target")
            .unwrap_or_default()
            .contains("DELETE")
    );
}

#[test]
fn partial_mail_keeps_the_count() {
    let mut state = State::default();
    let mut mailbox = Mailbox::default();
    mailbox.pages.insert(
        mailbox.key(),
        Page {
            list: vec![Summary {
                id: "7".into(),
                subject: Some("Weekly".into()),
                ..Summary::default()
            }],
            ..Page::default()
        },
    );
    state.mail.boxes.insert("box".into(), mailbox);
    let mut rt = runtime_in(
        state,
        json!({"id":"a","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"DELETE","path":"/box/messages/7,8"}}),
    );
    rt.set_viewport((375., 800.), 1.);
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let shown = words(&rt, "approval-mail-change");
    assert!(shown.iter().any(|word| word == "Weekly"));
    assert!(shown.contains(&t("{0} 封邮件", &["2"])), "{shown:?}");
}

#[test]
fn forwarded_mail_and_primary_files_render_before_decision() {
    let shown = fact_value;
    let forward = runtime(
        json!({"id":"f","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"POST","path":"/box/send","body":{"to":["to@example.invalid"],
                "forward":"7","files":["/Users/me/报价.pdf"]}}}),
    );
    assert_eq!(
        shown(&forward, "approval-mail-subject").as_deref(),
        Some("转发的邮件")
    );
    assert!(forward.find("approval-mail-forward").is_some());
    assert!(
        shown(&forward, "approval-mail-file-0")
            .unwrap()
            .contains("/Users/me/报价.pdf")
    );
    assert!(forward.find("approval-payload").is_none());
    // Which letter goes along, read as a change reads the letters it touches.
    assert!(forward.find("approval-mail-change").is_some());
    // The request does not say what the forwarded letter carries, and files named on the primary
    // are not the owner's to attach from here: nothing to take over and change.
    assert!(forward.find("edit-letter-f").is_none());
    assert!(forward.find("edit-f").is_none());
    let files = runtime(
        json!({"id":"p","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"POST","path":"/box/send","body":{"to":["to@example.invalid"],
                "files":["/Users/me/报价.pdf"]}}}),
    );
    assert!(files.find("edit-letter-p").is_none());
    assert!(files.find("edit-p").is_none());
    // A file whose name could not be read is still named as one that goes along.
    let unnamed = runtime(
        json!({"id":"g","connector":"gmail","status":"pending","payload_hash":"h",
            "gmail_preview":{"to":"to@example.invalid","files":["a.pdf",null],
                "body":{"plain":"see it"}},
            "request":{"method":"POST","path":"/users/me/messages/send","body":{"raw":"RnJvbTo"}}}),
    );
    assert_eq!(
        shown(&unnamed, "approval-mail-file-0").as_deref(),
        Some("a.pdf")
    );
    assert_eq!(
        shown(&unnamed, "approval-mail-file-1").as_deref(),
        Some("未命名")
    );
    assert!(files.find("approval-mail-change").is_none());
}

#[test]
fn outgoing_mail_approval_names_the_sender_and_targets_before_decision() {
    let mailbox = |address: &str| Mailbox {
        status: Some(MailStatus {
            address: Some(address.into()),
            ..MailStatus::default()
        }),
        ..Mailbox::default()
    };
    let mut state = State::default();
    state.mail.current = Some("other".into());
    state
        .mail
        .boxes
        .insert("other".into(), mailbox("other@example.invalid"));
    let mut box_for_action = mailbox("sender@example.invalid");
    box_for_action.folder = "Work".into();
    let page_key = box_for_action.key();
    box_for_action.pages.insert(
        page_key,
        Page {
            list: vec![Summary {
                id: "19".into(),
                subject: Some("原信主题".into()),
                ..Summary::default()
            }],
            ..Page::default()
        },
    );
    state.mail.boxes.insert("box".into(), box_for_action);
    let mail = runtime_in(
        state,
        json!({"id":"l","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"POST","path":"/box/drafts","query":{"folder":"Work"},
                "body":{"to":["to@example.invalid"],"cc":"cc@example.invalid",
                "subject":"合成信件","text":"正文","draft":"7","reply_to":"19",
                "in_reply_to":"<unused@example.invalid>"}}}),
    );
    let shown = |key: &str| fact_value(&mail, key).unwrap_or_else(|| panic!("missing {key}"));
    assert_eq!(shown("approval-mail-subject"), "合成信件");
    assert_eq!(shown("approval-mail-recipients"), "to@example.invalid");
    assert_eq!(shown("approval-mail-cc"), "cc@example.invalid");
    for (key, expected) in [
        ("approval-mail-sender", "sender@example.invalid"),
        (
            "approval-mail-reply-target",
            "Work\u{2003}#19\u{2003}原信主题",
        ),
        ("approval-mail-draft-target", "草稿箱\u{2003}#7"),
    ] {
        assert_eq!(shown(key), expected);
    }
    assert!(mail.find("approval-mail-replaces-draft").is_some());
    assert!(mail.find("approval-mail-forward").is_none());
    assert!(mail.find("edit-letter-l").is_some());
    // A letter is changed in the mail panel, not on the card.
    assert!(mail.find("edit-l").is_none());
    assert!(mail.find("approval-payload").is_none());
    assert!(
        mail.elements()
            .iter()
            .filter_map(|item| item.text.as_deref())
            .all(|line| !line.contains("/box/") && !line.contains("other@example.invalid"))
    );
}

#[test]
fn outgoing_mail_approval_reads_an_unopened_mailbox_and_shows_a_stored_reply() {
    for restored in [false, true] {
        let mut state = State {
            backend_session: Some(7),
            ..State::default()
        };
        state.mail.session = Some(7);
        if restored {
            state.mail.boxes.insert(
                "unopened".into(),
                Mailbox {
                    needs_refresh: true,
                    status: Some(MailStatus {
                        address: Some("stale@example.invalid".into()),
                        ..MailStatus::default()
                    }),
                    ..Mailbox::default()
                },
            );
        }
        let mut mail = runtime_in(
            state,
            json!({"id":"l","connector":"mail","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/unopened/send","body":{
                    "to":"to@example.invalid","text":"正文","in_reply_to":"<original@example.invalid>"}}}),
        );
        assert!(matches!(
            mail.state.mail.actions.front(),
            Some(MailAction::ReadApproval { scope, ids: None })
                if scope.session == 7 && scope.island == "unopened" && scope.address.is_none()
        ));
        let shown = fact_value;
        assert_eq!(
            shown(&mail, "approval-mail-sender").as_deref(),
            Some("正在读取")
        );
        mail.update(|state, _| {
            let b = state.mail.boxes.get_mut("unopened").unwrap();
            b.status = Some(MailStatus {
                address: Some("sender@example.invalid".into()),
                ..MailStatus::default()
            });
            b.needs_refresh = false;
        });
        mail.frame(0.0);
        assert_eq!(
            shown(&mail, "approval-mail-sender").as_deref(),
            Some("sender@example.invalid")
        );
        assert_eq!(
            shown(&mail, "approval-mail-reply-target").as_deref(),
            Some("<original@example.invalid>")
        );
        assert!(mail.find("approval-mail-draft-target").is_none());
        assert!(mail.find("approval-payload").is_none());
    }
}

/// Opens a card's editor and lets the buttons it replaces finish leaving.
fn edit(rt: &mut Runtime<State>, id: &str) {
    tap(rt, &format!("edit-{id}"));
    rt.settle_all();
    rt.frame(0.0);
}

#[test]
fn folder_and_flag_controls_keep_the_mail_ids_and_send_typed_changes() {
    let mut s = State::default();
    s.mail.boxes.insert(
        "box".into(),
        Mailbox {
            folders: ["INBOX", "Ready", "Later"]
                .map(|name| Folder {
                    name: name.into(),
                    label: if name == "Later" {
                        "稍后".into()
                    } else {
                        name.into()
                    },
                    role: None,
                })
                .into(),
            ..Mailbox::default()
        },
    );
    let action = json!({"id":"m","connector":"mail","status":"pending","payload_hash":"h",
        "request":{"method":"PATCH","path":"/box/messages/7,8","query":{"folder":"INBOX"},
        "body":{"seen":true,"flagged":false,"move_to":"Ready"}}});
    let mut rt = runtime_in(s, action.clone());
    edit(&mut rt, "m");
    let shown = words(&rt, "approval-editor");
    for title in ["文件夹", "收件箱", "已读", "星标"] {
        assert!(shown.iter().any(|t| t == title), "{shown:?}");
    }
    assert!(
        shown
            .iter()
            .all(|t| !["folder", "INBOX", "seen", "flagged", "move_to"].contains(&t.as_str()))
    );
    assert!(rt.find("approval-field-/query/folder").is_none());
    tap(&mut rt, "approval-field-/body/seen");
    tap(&mut rt, "approval-edit-m/body/move_to-trigger");
    tap(&mut rt, "option1");
    assert!(words(&rt, "approval-editor").contains(&"稍后".to_owned()));
    let edits = changes(&rt.state, &action, "m").unwrap();
    assert_eq!(edits.len(), 2);
    assert!(edits.contains(&json!({"at":"/body/move_to","value":"Later"})));
    assert!(edits.contains(&json!({"at":"/body/seen","value":false})));
}

#[test]
fn mail_move_without_an_alternate_folder_does_not_offer_an_empty_editor() {
    let action = json!({"id":"m","connector":"mail","status":"pending","payload_hash":"h",
        "request":{"method":"PATCH","path":"/box/messages/7","query":{"folder":"INBOX"},
        "body":{"move_to":"Ready"}}});
    let rt = runtime(action);
    assert!(rt.find("approval-mail-change").is_some());
    assert!(rt.find("edit-m").is_none());
}

#[test]
fn a_waiting_card_can_choose_a_block_type_without_opening_the_chat() {
    let action = json!({"id":"n","connector":"notion","status":"pending","payload_hash":"h",
    "request":{"method":"TOOL","path":"/create_page","body":{"children":[
        {"type":"paragraph","text":"Agenda"}
    ]}}});
    let state = State {
        ready: true,
        fixture: true,
        waiting: vec![action.clone()],
        ..Default::default()
    };
    let mut rt = Runtime::new(
        state,
        |s, _| {
            let k = crate::theme::kit(false);
            super::super::waiting_card(s, &s.waiting[0], None, &k)
                .children(editor_menu(s, &k).into_iter().flatten())
        },
        (390., 844.),
        Env::new(false, 1.),
    );
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    edit(&mut rt, "n");
    tap(&mut rt, "approval-edit-n/body/children/0/type-trigger");
    tap(&mut rt, "option1");
    assert_eq!(
        changes(&rt.state, &action, "n").unwrap(),
        [json!({"at":"/body/children/0/type", "value":"heading_1"})]
    );
}

#[test]
fn notion_text_blocks_choose_a_localized_type_and_structured_blocks_keep_their_payload() {
    let action = json!({"id":"n","connector":"notion","status":"pending","payload_hash":"h",
    "request":{"method":"TOOL","path":"/create_page","body":{"children":[
        {"type":"paragraph","text":"正文"},
        {"object":"block","type":"paragraph","paragraph":{"rich_text":[{"type":"text","text":{"content":"另一段"}}]}}
    ]}}});
    let mut rt = runtime(action.clone());
    edit(&mut rt, "n");
    assert!(rt.find("approval-fixed-/body/children/1/type").is_some());
    let shown = words(&rt, "approval-editor");
    assert!(shown.contains(&"段落".to_owned()));
    assert!(
        shown
            .iter()
            .all(|t| !["paragraph", "rich text", "object", "block"]
                .iter()
                .any(|raw| t.contains(raw))),
        "{shown:?}"
    );
    assert!(changes(&rt.state, &action, "n").unwrap().is_empty());
    tap(&mut rt, "approval-edit-n/body/children/0/type-trigger");
    tap(&mut rt, "option1");
    assert_eq!(
        changes(&rt.state, &action, "n").unwrap(),
        [json!({"at":"/body/children/0/type", "value":"heading_1"})]
    );
    tap(&mut rt, "edit-cancel-n");
    assert!(!editing(&rt.state, "n"));
}

#[test]
fn a_write_changes_in_place_and_runs_as_changed() {
    let long = "x".repeat(EDITABLE + 1);
    let pull = json!({"id":"p","bot_id":"b","connector":"github","status":"pending",
            "payload_hash":"shown-hash","expires_at":1893456000,
            "request":{"method":"POST","path":"/repos/o/r/pulls","body":{
                "title":"旧标题","head":"feature","base":"main","draft":false,"x_file":long}}});
    let mut rt = runtime(pull.clone());
    // Where it goes leads: the repository, then the branches, then what it says.
    let said = words(&rt, "approval-payload");
    assert_eq!(&said[..2], ["仓库", "o/r"]);
    let at = |word: &str| {
        said.iter()
            .position(|w| w == word)
            .unwrap_or_else(|| panic!("{word} in {said:?}"))
    };
    assert!(
        at("head") < at("标题") && at("base") < at("标题"),
        "{said:?}"
    );
    edit(&mut rt, "p");
    assert!(rt.find("approval-editor").is_some());
    assert!(rt.find("approval-field-/body/title").is_some());
    let switch = "approval-field-/body/draft";
    assert_eq!(words(&rt, switch), ["draft"]);
    let field = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(switch))
        .unwrap();
    assert!(field.rect[3] >= 32.);
    // Too long to lay out: shown as it is, never a field.
    assert!(rt.find("approval-fixed-/body/x_file").is_some());
    assert!(rt.find("approval-field-/body/x_file").is_none());
    assert!(rt.find("approve-p").is_none());
    rt.update(|s, _| {
        *s.edit_mut("approval-edit-p/body/title") = rune::TextEdit::new("新标题");
    });
    rt.frame(0.0);
    tap(&mut rt, switch);
    assert_eq!(rt.state.edit("approval-edit-p/body/draft").text, "true");
    tap(&mut rt, "edit-approve-p");
    let [
        Action::ApproveEdited {
            bot,
            id,
            payload_hash,
            changes,
        },
    ] = rt.state.actions.as_slice()
    else {
        panic!("{:?}", rt.state.actions.len());
    };
    assert_eq!(
        (bot.as_str(), id.as_str(), payload_hash.as_str()),
        ("b", "p", "shown-hash")
    );
    let mut changes = changes.as_array().unwrap().clone();
    changes.sort_by_key(|change| change["at"].to_string());
    assert_eq!(
        changes,
        [
            json!({"at":"/body/draft","value":true}),
            json!({"at":"/body/title","value":"新标题"})
        ]
    );
    // The server may still refuse it: what was typed stays until the request is decided.
    assert!(rt.find("approval-editor").is_some());
    assert_eq!(rt.state.edit("approval-edit-p/body/title").text, "新标题");
    rt.update(|s, _| s.messages[0]["action"]["status"] = json!("done"));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("approval-editor").is_none());
    let mut back = runtime(pull.clone());
    edit(&mut back, "p");
    tap(&mut back, "edit-cancel-p");
    back.settle_all();
    back.frame(0.0);
    assert!(back.find("approval-editor").is_none());
    assert!(back.find("approve-p").is_some());
    assert!(back.state.actions.is_empty());
    let mut same = runtime(pull);
    edit(&mut same, "p");
    tap(&mut same, "edit-approve-p");
    assert!(matches!(
        same.state.actions.as_slice(),
        [Action::Approve { allow: true, .. }]
    ));
    // A number that does not read as one keeps Save & Approve lit and focuses/flags the field.
    let mut count = runtime(json!({"id":"n","connector":"notion","status":"pending",
            "payload_hash":"h","request":{"method":"TOOL","path":"/patch_page","body":{"size":3}}}));
    edit(&mut count, "n");
    count.update(|s, _| *s.edit_mut("approval-edit-n/body/size") = rune::TextEdit::new("三"));
    count.frame(0.0);
    let save_btn = count
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("edit-approve-n"))
        .expect("save and approve button");
    assert!(
        !save_btn.disabled,
        "save button must stay lit on bad numeric input"
    );
    tap(&mut count, "edit-approve-n");
    assert!(count.state.actions.is_empty());
    assert!(count.state.edit("approval-edit-n/body/size").focused);
    assert!(
        count.elements().into_iter().any(|e| e.role == "alert"),
        "invalid numeric field should render field_error alert"
    );
    // Cards Genmubot raises itself, and a masked value alone, offer nothing to change.
    for raised in [
        json!({"id":"r","connector":"report","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/report","body":{"summary":"s"}}}),
        json!({"id":"s","connector":"notion","status":"pending","payload_hash":"h",
                "request":{"method":"TOOL","path":"/t","body":{"note":"key [redacted]"}}}),
        json!({"id":"g","connector":"github","status":"pending","payload_hash":"h",
                "request":{"method":"PUSH","path":"/repos/o/r","body":{"branch":"b"}}}),
    ] {
        let rt = runtime(raised.clone());
        assert!(
            rt.find(&format!("edit-{}", raised["id"].as_str().unwrap()))
                .is_none()
        );
    }
}

#[test]
fn a_report_card_lists_what_goes_and_sends_only_on_the_owners_word() {
    let action = |status: &str| {
        json!({"id":"r","connector":"report","status":status,"payload_hash":"shown-hash","standing":true,
            "request":{"connector":"report","method":"POST","path":"/report","body":{
                "version":"0.6.14","os":"macos-aarch64","language":"zh","summary":"邮箱挂件打不开",
                "steps":"1. 点邮箱","actual":"一直转圈","later":"没见过的字段"}}})
    };
    let shown = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some(key))
            .and_then(|item| item.text)
    };
    let mut rt = runtime(action("pending"));
    assert_eq!(shown(&rt, "approval-title").as_deref(), Some("问题报告"));
    for (key, text) in [
        ("approval-report-summary", "邮箱挂件打不开"),
        (
            "approval-report-facts",
            "0.6.14\u{2003}macos-aarch64\u{2003}zh",
        ),
        ("approval-report-steps", "1. 点邮箱"),
        ("approval-report-actual", "一直转圈"),
        ("approval-report-later", "没见过的字段"),
    ] {
        assert_eq!(shown(&rt, key).as_deref(), Some(text), "{key}");
    }
    assert!(rt.find("approval-report-expected").is_none());
    assert!(rt.find("approve-always-r").is_none());
    tap(&mut rt, "approve-r");
    assert!(
        matches!(rt.state.actions.as_slice(),[Action::Approve{id,payload_hash,allow:true,..}]
            if id == "r" && payload_hash == "shown-hash")
    );
    let mut refused = runtime(action("pending"));
    tap(&mut refused, "reject-r");
    assert!(matches!(
        refused.state.actions.as_slice(),
        [Action::Approve { allow: false, .. }]
    ));
    // Decided, the card still reads as a report and says how it went.
    let sent = runtime(action("executed"));
    assert!(sent.find("approve-r").is_none());
    assert_eq!(
        shown(&sent, "approval-report-summary").as_deref(),
        Some("邮箱挂件打不开")
    );
}

#[test]
fn malformed_gmail_can_be_rejected_but_cannot_authorize_unreadable_mail() {
    let mut rt = runtime(
        json!({"id":"g","connector":"gmail","status":"pending","payload_hash":"h",
            "gmail_preview":null,"request":{"method":"POST","path":"/users/me/messages/send","body":{"threadId":"t1"}}}),
    );
    assert!(rt.find("approval-gmail-unavailable").is_some());
    assert!(rt.find("edit-g").is_none());
    tap(&mut rt, "approve-g");
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "reject-g");
    assert!(matches!(
        rt.state.actions.as_slice(),
        [Action::Approve { allow: false, .. }]
    ));
}

#[test]
fn permission_rule_preview_and_relative_countdown_highlight_urgency() {
    let pending = json!({"id":"p","connector":"permission","status":"pending","payload_hash":"h",
            "standing":true,"expires_at":1893456000,
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(cargo build)","input":{"command":"cargo build"}}}});
    let mut plain = runtime(pending.clone());
    assert!(plain.find("approval-rule-preview").is_none());
    assert!(plain.find("approval-tech-p").is_some());
    tap(&mut plain, "approval-tech-p");
    let expanded_preview = plain
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("approval-rule-preview"))
        .and_then(|e| e.text);
    assert_eq!(
        expanded_preview.as_deref(),
        Some("授权规则：Bash(cargo build)")
    );

    // Developer mode keeps the quiet disclosure wrapper and opens the rule preview inside it.
    let mut dev = runtime(pending);
    dev.update(|s, _| s.developer = true);
    dev.frame(0.0);
    assert!(dev.find("approval-tech-p").is_some());
    let preview = dev
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("approval-rule-preview"))
        .and_then(|e| e.text);
    assert_eq!(preview.as_deref(), Some("授权规则：Bash(cargo build)"));
    tap(&mut dev, "approval-tech-p");
    assert!(dev.find("approval-rule-preview").is_none());

    let decided = json!({"id":"p2","connector":"permission","status":"executed","payload_hash":"h",
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(cargo build)","input":{"command":"cargo build"}}}});
    assert!(runtime(decided).find("approval-rule-preview").is_none());

    let no_rule = json!({"id":"p3","connector":"permission","status":"pending","payload_hash":"h",
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"","input":{"command":"cargo build"}}}});
    assert!(runtime(no_rule).find("approval-rule-preview").is_none());

    let now = 1_800_000_000_i64;
    assert_eq!(
        expiry_display(now, now),
        Some(("已过期".into(), ExpiryTone::Danger))
    );
    assert_eq!(
        expiry_display(now - 300, now),
        Some(("已过期".into(), ExpiryTone::Danger))
    );
    assert_eq!(
        expiry_display(now + 45, now),
        Some(("即将过期".into(), ExpiryTone::Danger))
    );
    assert_eq!(
        expiry_display(now + 4 * 60, now),
        Some(("剩余 4 分钟".into(), ExpiryTone::Danger))
    );
    assert_eq!(
        expiry_display(now + 12 * 60, now),
        Some(("剩余 12 分钟".into(), ExpiryTone::Warning))
    );
    assert_eq!(
        expiry_display(now + 45 * 60, now),
        Some(("剩余 45 分钟".into(), ExpiryTone::Normal))
    );
    assert_eq!(
        expiry_display(now + 2 * 3600 + 15 * 60, now),
        Some(("剩余 2 小时 15 分钟".into(), ExpiryTone::Normal))
    );
    let (far, tone) = expiry_display(now + 48 * 3600, now).unwrap();
    assert_eq!(tone, ExpiryTone::Normal);
    assert!(far.ends_with("前有效"), "{far}");

    let expired = json!({"id":"p-exp","connector":"permission","status":"pending","payload_hash":"h",
            "standing":true,"expires_at":1_000_000_000_i64,
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(ls)","input":{"command":"ls"}}}});
    let mut exp_rt = runtime(expired);
    let expiry_text = exp_rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("approval-expiry"))
        .and_then(|e| e.text);
    assert_eq!(expiry_text.as_deref(), Some("已过期"));
    for key in [
        "approve-p-exp",
        "approve-always-p-exp",
        "approve-thread-p-exp",
    ] {
        tap(&mut exp_rt, key);
    }
    assert!(exp_rt.state.actions.is_empty());

    // Reject uses Ghost hierarchy so it never matches Neutral Edit's accent wash,
    // and narrow 375pt cards wrap multi-column facts without crushing values.
    let editable = json!({
        "id":"narrow","bot_id":"b","connector":"notion","status":"pending","payload_hash":"h",
        "request":{"method":"TOOL","path":"/patch_page","body":{
            "Abfrageparameter":"wert",
            "children":[{"type":"paragraph","paragraph":{"rich_text":[{"type":"text","text":{"content":"Ein langer Absatz fuer schmale Karten"}}]},"color":"default"}]
        }}
    });
    let card_rt = runtime(editable.clone());
    let elements = card_rt.elements();
    let reject_fill = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("reject-narrow"))
        .unwrap()
        .fill;
    let edit_fill = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("edit-narrow"))
        .unwrap()
        .fill;
    assert_ne!(
        reject_fill, edit_fill,
        "reject must be Ghost, distinct from Neutral edit"
    );
}

#[test]
fn resource_cards_require_a_complete_snapshot_and_separate_publication() {
    let state = State::default();
    let mut action = json!({"id":"a","connector":COMPANY_SPACE,"status":"pending","can_decide":true,
        "can_keep_grant":false,"payload_hash":"hash","request":{"method":"RESOURCE_CHANGE","path":"/service/publish",
        "body":{"name":"Documentation","project":"studio","locale":"ja","revision":3,"id":12,"title":"Update",
            "action":"publish","link":"https://docs.example.org/12","changes":[{"field":"title","before":"Original","after":"Update"}]}}});
    assert!(approve_ready(&state, &action));
    assert!(!can_edit(&state, &action));
    let mut rt = runtime(action.clone());
    assert!(rt.elements().iter().any(|item| {
        item.text
            .as_deref()
            .is_some_and(|s| s.contains("Original") && s.contains("Update"))
    }));
    let project = words(&rt, "resource-project");
    assert!(project.iter().any(|w| w == "Documentation") && project.iter().any(|w| w == "studio"));
    assert!(words(&rt, "resource-revision").contains(&tr("版本号")));
    assert!(rt.find("resource-title").is_none());
    let mut other = action.clone();
    other["request"]["body"]["changes"][0] = json!({"field":"excerpt","before":"A","after":"B"});
    let other = runtime(other);
    assert_eq!(
        fact_value(&other, "resource-title").as_deref(),
        Some("Update")
    );
    assert!(words(&other, "resource-diff-0").contains(&tr("简介")));
    // The link fits the card even when it cannot fit beside the app mark.
    let full = rt.presented("resource-original").unwrap().0[2];
    let card_width = full + 32.;
    let viewport = card_width + super::super::owner_gutter(&rt.state);
    rt.set_viewport((viewport, 900.), 1.);
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let [x, _, width, _] = rt.presented("resource-original").unwrap().0;
    assert!(
        width >= full - 0.5 && x + width <= card_width + 0.5,
        "{x}, {width}, {full}"
    );
    tap(&mut rt, "resource-original");
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a,Action::OpenUrl(url) if url=="https://docs.example.org/12"))
    );
    action["request"]["body"]["action"] = "draft".into();
    assert!(!approve_ready(&state, &action));
    action["request"]["path"] = "/service/draft".into();
    assert!(approve_ready(&state, &action));
    action["request"]["body"]["revision"] = Value::Null;
    assert!(!approve_ready(&state, &action));
}

#[test]
fn receipts_open_only_the_delivered_copy_and_an_existing_draft() {
    for status in ["pending", "failed", "unknown", "executed"] {
        let mut rt = runtime(
            json!({"id":"copy","connector":COMPANY_SPACE,"status":status,"payload_hash":"h",
            "request":{"method":"RESOURCE_CHANGE","path":"/files/deliver",
            "body":{"name":"art.webp","action":"deliver","size":34567,"path":"art.webp","destination":"Final/January/art.webp"}}}),
        );
        assert_eq!(rt.find("resource-delivery").is_some(), status == "executed");
        if status == "pending" {
            assert!(
                rt.find("resource-name").is_none(),
                "the path already includes the filename"
            );
            assert_eq!(
                fact_value(&rt, "resource-file").as_deref(),
                Some("art.webp")
            );
            assert_eq!(
                fact_value(&rt, "resource-destination").as_deref(),
                Some("Final/January/art.webp")
            );
        }
        if status == "executed" {
            tap(&mut rt, "resource-delivery");
            assert_eq!(
                rt.state.space.going(),
                Some("company/Final/January/art.webp")
            );
        }
    }
    let rt = runtime(
        json!({"id":"draft","connector":COMPANY_SPACE,"status":"pending","payload_hash":"h",
        "request":{"method":"RESOURCE_CHANGE","path":"/service/draft",
        "body":{"name":"Docs","project":"docs","action":"draft","title":"News","locale":"ja",
        "link":"https://docs.example.org/entries?locale=ja","changes":[{"field":"title","before":"","after":"News"}]}}}),
    );
    assert!(rt.find("resource-original").is_none());
}

#[test]
fn report_and_copy_approvals_require_an_identifiable_recipient() {
    let s = State::default();
    let mut action = json!({"connector":COMPANY_SPACE,"request":{"method":"RESOURCE_CHANGE","path":"/reports/daily",
        "body":{"name":"Account","member":"A","source":"google_ads","customer_id":"1000000001","action":"daily","time":"09:00"}}});
    assert!(approve_ready(&s, &action));
    let rt = runtime(action.clone());
    for (key, first, second) in [
        ("resource-name", "Account", "1000000001"),
        ("resource-time", "09:00", &tr("每天（服务器时间）")),
        ("resource-recipient", "A", &tr("发起人的私聊")),
    ] {
        let row = words(&rt, key);
        assert!(
            row.iter().any(|v| v == first) && row.iter().any(|v| v == second),
            "{row:?}"
        );
    }
    assert!(rt.find("resource-customer").is_none() && rt.find("resource-owner").is_none());
    assert!(words(&rt, "resource-time").contains(&tr("日程")));
    action["request"]["body"]["time"] = "25:00".into();
    assert!(!approve_ready(&s, &action));
    action["request"]["path"] = "/reports/widget".into();
    assert!(!approve_ready(&s, &action));
    action["request"]["body"] =
        json!({"name":"Account","source":"links","member":"A","action":"widget","days":7});
    assert!(approve_ready(&s, &action));
    action["request"]["body"]["member"] = Value::Null;
    assert!(!approve_ready(&s, &action));
    action["request"]["path"] = "/files/deliver".into();
    action["request"]["body"] =
        json!({"name":"Banner","path":"design/banner.jpg","action":"deliver","size":45});
    assert!(!approve_ready(&s, &action));
    action["request"]["body"]["destination"] = "Release".into();
    assert!(approve_ready(&s, &action));
}

#[test]
fn ad_changes_show_the_bound_account_budget_and_exposure() {
    let s = State::default();
    let mut action = json!({"id":"change","connector":"google_ads","status":"pending","can_decide":true,
        "can_keep_grant":false,"payload_hash":"hash","request":{"method":"AD_CHANGE","path":"/campaign/budget",
        "body":{"name":"Summer","account":"Studio","customer_id":"1000000001","campaign_id":"4271",
        "time_zone":"Asia/Tokyo","status":"ENABLED","proposed_status":"ENABLED","action":"budget",
        "start":"2026-11-05 00:00:00","currency":"JPY","current_budget":"2500","proposed_budget":"3000"}}});
    assert!(approve_ready(&s, &action));
    assert!(!can_edit(&s, &action));
    let rt = runtime(action.clone());
    assert_eq!(fact_value(&rt, "ad-account").as_deref(), Some("Studio"));
    assert!(words(&rt, "ad-account").iter().any(|v| v == "1000000001"));
    assert!(words(&rt, "ad-campaign_id").iter().any(|v| v == "Summer"));
    assert!(words(&rt, "ad-campaign_id").iter().any(|v| v == "4271"));
    assert!(rt.find("ad-customer").is_none() && rt.find("ad-name").is_none());
    assert_eq!(
        fact_value(&rt, "ad-budget").as_deref(),
        Some("2500 → 3000 JPY")
    );
    assert_eq!(fact_value(&rt, "ad-zone").as_deref(), Some("Asia/Tokyo"));
    assert!(rt.find("ad-spend").is_some());
    for key in [
        "customer_id",
        "campaign_id",
        "account",
        "currency",
        "proposed_status",
        "current_budget",
        "proposed_budget",
        "start",
        "time_zone",
    ] {
        let mut invalid = action.clone();
        invalid["request"]["body"][key] = Value::Null;
        assert!(!approve_ready(&s, &invalid), "{key}");
    }
    action["request"]["path"] = "/campaign/pause".into();
    assert!(!approve_ready(&s, &action));
    action["request"]["body"]["action"] = "pause".into();
    action["request"]["body"]["proposed_status"] = "PAUSED".into();
    assert!(approve_ready(&s, &action));
    assert!(runtime(action).find("ad-spend").is_none());
}

#[test]
fn receipts_open_for_the_requester_without_decision_controls() {
    for link in [
        "genmubot-space:company/Studio/Banner.png",
        "https://docs.example.org/project/entries/7?locale=ja",
        "genmubot-space:company/../mine/private",
        "file:///example",
    ] {
        let mut rt = runtime(
            json!({"id":"r","status":"executed","approval_notice":"requester","receipt_link":link}),
        );
        assert!(rt.find("approve-r").is_none() && rt.find("reject-r").is_none());
        let key = "approval-receipt-r";
        if link.starts_with("https://") {
            tap(&mut rt, key);
            assert!(
                rt.state
                    .actions
                    .iter()
                    .any(|a| matches!(a,Action::OpenUrl(url) if url==link))
            );
        } else if link.ends_with("Banner.png") {
            tap(&mut rt, key);
            assert_eq!(rt.state.space.going(), Some("company/Studio/Banner.png"));
        } else {
            assert!(rt.find(key).is_none());
        }
    }
}

#[test]
fn unknown_sender_allows_retry_or_rejection_but_never_sends_mail() {
    let mut state = State {
        backend_session: Some(7),
        ..State::default()
    };
    state.mail.session = Some(7);
    let mut rt = runtime_in(
        state,
        json!({"id":"out","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"POST","path":"/unopened/send","body":{
                "to":"to@example.invalid","text":"正文"}}}),
    );
    rt.update(|s, _| {
        s.mail.actions.clear();
        let b = s.mail.boxes.get_mut("unopened").unwrap();
        b.approval_reads.values_mut().next().unwrap().1 = Some(Value::Null);
    });
    rt.frame(0.);
    assert_eq!(
        fact_value(&rt, "approval-mail-sender").as_deref(),
        Some("未连接")
    );
    assert!(rt.find("reject-out").is_some());
    tap(&mut rt, "approve-out");
    assert!(rt.state.actions.is_empty());
    assert!(rt.state.mail.actions.is_empty());
    tap(&mut rt, "retry-letter-out");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::ReadApproval {scope, ids:None}) if scope.island=="unopened" && scope.session==7
    ));
    assert_eq!(
        fact_value(&rt, "approval-mail-sender").as_deref(),
        Some("正在读取")
    );
}
