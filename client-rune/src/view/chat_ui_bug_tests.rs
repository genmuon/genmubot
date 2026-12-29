//! Regression tests for client chat UI, composer, mention search, capability gating,
//! approval editor IME handling, search-jump state, room context-menu reply attribution,
//! and read-only attachment drop/paste guards.

use super::*;
use crate::capabilities::{plan_mode, plan_mode_for_bot};
use crate::composition::{Scope, WorkspaceListing, trigger};
use crate::model::{Action, QueueEditor, SearchLocation, State};
use rune::{ClipboardContent, Env, Ime, Key, KeyEvent, Runtime, TextEdit};
use serde_json::json;
use std::path::PathBuf;

fn base_state() -> State {
    let mut s = State {
        ready: true,
        developer: true,
        backend_session: Some(1),
        boot: json!({
            "platform": "macos",
            "providers": [
                {"id": "codex", "installed": true, "signed_in": true, "models": [{"id": "gpt-5"}]}
            ]
        }),
        bots: vec![json!({
            "id": "b1",
            "name": "Alpha",
            "provider": "codex",
            "project": "/workspace/alpha",
            "access": "workspace"
        })],
        selected: Some("b1".into()),
        ..State::default()
    };
    s.attachment_ready.insert("b1".into());
    s
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("expected element key `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

#[test]
fn u1_queue_editor_trailing_events_after_dismissal_do_not_panic() {
    let mut s = base_state();
    s.running = true;
    s.messages = vec![json!({
        "role": "user",
        "task_id": "q-1",
        "text": "queued text",
        "queued": true,
        "entry_id": 10
    })];
    let mut edit_text = TextEdit::new("queued text");
    edit_text.focused = true;
    edit_text.set_caret("queued text".len());
    s.queue_editor = Some(QueueEditor {
        task: "q-1".into(),
        expected: "queued text".into(),
        text: edit_text,
    });

    let mut rt = Runtime::new(s, view, (1180.0, 800.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(rt.find("queued-input").is_some());
    rt.state.actions.clear();

    // Simulate background ChatPrepared calling close_queue_editor before the next frame commits.
    rt.state.queue_editor = None;
    rt.key(KeyEvent::from(Key::Text("!".into())));
    rt.key(KeyEvent::from(Key::Backspace));
    rt.key(KeyEvent::from(Key::Enter));
    rt.paste("more");
    rt.ime(Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
    rt.ime(Ime::Commit("ni".into()));
    rt.pointer_down(10.0, 10.0);
    rt.pointer_up(10.0, 10.0);
    rt.frame(0.0);

    assert!(rt.state.queue_editor.is_none());
    assert!(rt.state.actions.iter().all(|a| !a.is_mutation()));
}

#[test]
fn u2_fuzzy_mention_search_rejects_stale_prefix_supersedes_inflight_and_clears_on_dismiss() {
    let mut s = base_state();
    let scope = s.composition_scope().expect("scope");

    // 1. Stale `?search=c` listing must not show under `@composer`.
    s.mention_listing = Some(WorkspaceListing {
        scope: scope.clone(),
        path: format!("{}c", crate::composition::SEARCH_PREFIX),
        entries: vec![json!({
            "name": "cat.rs",
            "path": "src/cat.rs",
            "directory": false,
            "size_bytes": 120
        })],
        error: None,
    });
    let trig_c = trigger("@c", None, &scope).expect("@c");
    assert!(
        conversation::mentions::choices(&s, &trig_c)
            .iter()
            .any(|row| row.id == "file:src/cat.rs")
    );
    let trig_composer = trigger("@composer", None, &scope).expect("@composer");
    assert!(
        !conversation::mentions::choices(&s, &trig_composer)
            .iter()
            .any(|row| row.id == "file:src/cat.rs")
    );

    // 2. Typing `@c` then `@composer` while `@c` is in flight supersedes the in-flight request.
    fn mention_loads(actions: &[Action]) -> Vec<(&str, u64)> {
        actions
            .iter()
            .filter_map(|a| {
                let inner = match a {
                    Action::Scoped { action, .. } => action.as_ref(),
                    other => other,
                };
                match inner {
                    Action::LoadMentionFiles { path, read, .. } => Some((path.as_str(), *read)),
                    _ => None,
                }
            })
            .collect()
    }
    s.mention_listing = None;
    s.mention_loading = false;
    s.actions.clear();
    s.composer = TextEdit::new("@c");
    s.composer.set_caret(2);
    s.composer.focused = true;
    conversation::mentions::sync(&mut s);
    assert!(s.mention_loading);
    assert_eq!(
        mention_loads(&s.actions),
        vec![("?search=c", s.mention_read)]
    );

    // Same query while loading does not dispatch a duplicate request.
    conversation::mentions::sync(&mut s);
    assert_eq!(mention_loads(&s.actions).len(), 1);

    // Extending to `@composer` while `?search=c` is still in flight supersedes it.
    let first_read = s.mention_read;
    s.composer = TextEdit::new("@composer");
    s.composer.set_caret(9);
    s.composer.focused = true;
    conversation::mentions::sync(&mut s);
    assert!(s.mention_loading);
    assert_ne!(s.mention_read, first_read);
    assert_eq!(
        mention_loads(&s.actions),
        vec![
            ("?search=c", first_read),
            ("?search=composer", s.mention_read)
        ]
    );

    // 3. Dismissing `@` mid-load clears mention_loading and bumps mention_read so `@foo` is not wedged.
    let loading_read = s.mention_read;
    s.composer = TextEdit::new("");
    s.composer.set_caret(0);
    s.composer.focused = true;
    conversation::mentions::sync(&mut s);
    assert!(!s.mention_loading);
    assert_ne!(s.mention_read, loading_read);

    s.composer = TextEdit::new("@foo");
    s.composer.set_caret(4);
    s.composer.focused = true;
    conversation::mentions::sync(&mut s);
    assert!(s.mention_loading);
    let loads = mention_loads(&s.actions);
    assert_eq!(loads.len(), 3);
    assert_eq!(loads[2].0, "?search=foo");

    // Escape dismiss also clears mention_loading immediately.
    let mut rt = Runtime::new(s, |_, _| rune::el(), (640.0, 480.0), Env::default());
    rt.update(|s, tx| {
        assert!(conversation::mentions::key(
            s,
            &KeyEvent::from(Key::Escape),
            tx
        ));
    });
    assert!(!rt.state.mention_loading);
}

#[test]
fn u3_plan_mode_and_slash_commands_gate_unsupported_bots_and_platforms() {
    let mut s = base_state();
    let codex = json!({"id": "codex", "provider": "codex"});
    let codex_vendor = json!({"id": "codex-v", "provider": "codex", "vendor": "openai-custom"});
    let claude = json!({"id": "claude", "provider": "claude"});
    let cursor = json!({"id": "cursor", "provider": "cursor"});
    let cursor_remote = json!({"id": "cursor-r", "provider": "cursor", "computer": "mac-2"});
    let agy_local = json!({"id": "agy", "provider": "antigravity"});
    let agy_remote = json!({"id": "agy-r", "provider": "antigravity", "computer": "mac-2"});
    let agy_team = json!({"id": "agy-t", "provider": "antigravity", "team": {"role": "member"}});
    let claude_team = json!({"id": "claude-t", "provider": "claude", "team": {"role": "member"}});
    let claude_remote = json!({"id": "claude-r", "provider": "claude", "computer": "mac-2"});
    let cat = json!({"id": "cat", "provider": "codex", "special": "cat"});
    let room = json!({"id": "room", "members": ["codex", "claude"], "room_mode": "commander"});

    // macOS primary server.
    s.boot["platform"] = json!("macos");
    assert!(plan_mode_for_bot(&s, &codex));
    assert!(plan_mode_for_bot(&s, &codex_vendor));
    assert!(plan_mode_for_bot(&s, &claude));
    assert!(!plan_mode_for_bot(&s, &cursor));
    assert!(!plan_mode_for_bot(&s, &cursor_remote));
    assert!(plan_mode_for_bot(&s, &agy_local));
    assert!(!plan_mode_for_bot(&s, &agy_team));
    assert!(plan_mode_for_bot(&s, &claude_team));
    assert!(!plan_mode_for_bot(&s, &cat));
    assert!(!plan_mode_for_bot(&s, &room));

    // Linux primary server: local Antigravity fails closed, remote Antigravity is allowed.
    s.boot["platform"] = json!("linux");
    assert!(plan_mode_for_bot(&s, &codex));
    assert!(plan_mode_for_bot(&s, &claude));
    assert!(!plan_mode_for_bot(&s, &cursor));
    assert!(!plan_mode_for_bot(&s, &agy_local));
    assert!(plan_mode_for_bot(&s, &agy_remote));

    // Windows primary server: only personal native Codex CLI (no vendor) passes locally;
    // remote-computer bots and team non-Antigravity bots still pass.
    s.boot["platform"] = json!("windows");
    assert!(plan_mode_for_bot(&s, &codex));
    assert!(!plan_mode_for_bot(&s, &codex_vendor));
    assert!(!plan_mode_for_bot(&s, &claude));
    assert!(!plan_mode_for_bot(&s, &cursor));
    assert!(!plan_mode_for_bot(&s, &agy_local));
    assert!(plan_mode_for_bot(&s, &agy_remote));
    assert!(plan_mode_for_bot(&s, &claude_remote));
    assert!(plan_mode_for_bot(&s, &claude_team));
    assert!(!plan_mode_for_bot(&s, &agy_team));

    // Slash commands and composer plan button hide on unsupported bots and show on supported ones.
    s.boot["platform"] = json!("macos");
    s.bots = vec![
        codex.clone(),
        cursor.clone(),
        agy_team.clone(),
        cat.clone(),
        room.clone(),
    ];
    for (id, expected) in [
        ("codex", true),
        ("cursor", false),
        ("agy-t", false),
        ("cat", false),
        ("room", false),
    ] {
        s.selected = Some(id.into());
        assert_eq!(plan_mode(&s), expected, "plan_mode({id})");
        s.set_plan_mode(true);
        assert_eq!(s.is_plan_mode(), expected, "is_plan_mode({id})");
        let scope = s.composition_scope().expect("scope");
        let slash = crate::composition::slash_trigger("/", None, &scope).expect("/");
        let cmds = conversation::mentions::slash_choices(&s, &slash);
        assert_eq!(
            cmds.iter().any(|c| c.id == "cmd:plan"),
            expected,
            "/plan visibility for {id}"
        );
        assert_eq!(
            cmds.iter().any(|c| c.id == "cmd:review"),
            expected,
            "/review visibility for {id}"
        );
    }

    // Composer UI renders plan button for Codex and omits it for Cursor.
    let mut rt = Runtime::new(s, view, (1180.0, 800.0), Env::new(true, 1.0));
    rt.state.selected = Some("codex".into());
    rt.frame(0.0);
    assert!(rt.find("composer-plan-mode").is_some());
    rt.state.selected = Some("cursor".into());
    rt.frame(0.0);
    assert!(rt.find("composer-plan-mode").is_none());
}

#[test]
fn u4_provider_recovery_opens_for_non_commander_and_legacy_room_members() {
    let mut s = base_state();
    s.bots = vec![
        json!({"id": "lead", "name": "Lead", "provider": "codex"}),
        json!({"id": "worker", "name": "Worker", "provider": "claude", "computer": "node-2"}),
        json!({
            "id": "room-cmd",
            "name": "Team Room",
            "members": ["lead", "worker"],
            "room_mode": "commander",
            "coordination": {"commander": "lead"}
        }),
        json!({
            "id": "room-legacy",
            "name": "Legacy Room",
            "members": ["lead", "worker"]
        }),
        json!({
            "id": "readonly-member",
            "name": "Readonly",
            "provider": "claude",
            "team": {"role": "member"}
        }),
    ];

    // 1. Non-commander member in a commander room.
    s.selected = Some("room-cmd".into());
    let run = json!({"provider": "claude", "execution_node": "node-2"});
    notice::open_bot_providers(&mut s, Some(("worker", &run)));
    assert_eq!(s.panel.as_deref(), Some("providers"));
    assert_eq!(s.providers_computer.as_deref(), Some("node-2"));

    // 2. Member in a legacy room (no commander).
    s.panel = None;
    s.providers_computer = None;
    s.selected = Some("room-legacy".into());
    let legacy_run = json!({"provider": "codex"});
    notice::open_bot_providers(&mut s, Some(("lead", &legacy_run)));
    assert_eq!(s.panel.as_deref(), Some("providers"));
    assert_eq!(s.providers_computer, None);

    // 3. Chat-only bot is still rejected.
    s.panel = None;
    notice::open_bot_providers(&mut s, Some(("readonly-member", &json!({}))));
    assert!(s.panel.is_none());
}

#[test]
fn u6_approval_editor_enter_does_not_insert_newline_during_ime_preedit() {
    let mut s = base_state();
    s.messages = vec![json!({
        "role": "approval",
        "id": 5,
        "action": {
            "id": "p",
            "bot_id": "b1",
            "connector": "github",
            "status": "pending",
            "payload_hash": "hash-1",
            "expires_at": 1_893_456_000,
            "request": {
                "method": "POST",
                "path": "/repos/o/r/pulls",
                "body": {
                    "title": "Initial",
                    "head": "feat",
                    "base": "main"
                }
            }
        }
    })];
    let mut rt = Runtime::new(s, view, (1180.0, 800.0), Env::new(true, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "edit-p");
    assert!(rt.find("approval-field-/body/title").is_some());

    let field_key = "approval-edit-p/body/title";
    let (fx, fy) = rt.find("approval-field-/body/title").expect("title field");
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.0);

    // Start IME preedit on the inline editor, then press Enter.
    rt.ime(Ime::Preedit("zhongwen".into(), Some((0, 8)), Vec::new()));
    rt.frame(0.0);
    assert!(rt.state.edit(field_key).preedit().is_some());
    let before = rt.state.edit(field_key).text.clone();
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(0.0);
    assert_eq!(
        rt.state.edit(field_key).text,
        before,
        "Enter during IME preedit must not insert a newline"
    );

    // After committing IME, plain Enter inserts a newline as expected.
    rt.ime(Ime::Commit("OK".into()));
    rt.frame(0.0);
    assert!(rt.state.edit(field_key).preedit().is_none());
    let after_commit = rt.state.edit(field_key).text.clone();
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(0.0);
    assert_eq!(rt.state.edit(field_key).text, format!("{after_commit}\n"));
}

#[test]
fn u7_jump_to_waiting_clears_search_location_when_loaded_and_arms_when_missing() {
    let mut s = base_state();
    s.messages = vec![json!({
        "role": "assistant",
        "task_id": "t-1",
        "id": 42,
        "text": "Waiting for approval"
    })];
    // Pre-arm a stale search location to verify it gets cleared when the card is already loaded.
    s.search.location = Some(SearchLocation {
        scope: Scope::new(1, "b1", None),
        entry_id: 999,
        assistant: true,
        card: None,
    });

    let mut rt = Runtime::new(s, |_, _| rune::el(), (640.0, 480.0), Env::default());
    rt.update(|s, tx| {
        chat_side::jump_to_waiting(s, tx, "b1", 42);
    });
    assert!(
        rt.state.search.location.is_none(),
        "already-loaded waiting card must clear search.location"
    );
    assert!(rt.state.search.highlight.is_some());

    // When the target entry is not loaded yet, jump_to_waiting arms search.location.
    rt.update(|s, tx| {
        chat_side::jump_to_waiting(s, tx, "b1", 77);
    });
    let armed = rt
        .state
        .search
        .location
        .as_ref()
        .expect("missing entry should arm search.location");
    assert_eq!(armed.entry_id, 77);
}

#[test]
fn u8_room_context_menu_reply_attributes_quote_to_speaking_member() {
    let mut s = base_state();
    s.bots = vec![
        json!({"id": "alice", "name": "Alice", "provider": "codex"}),
        json!({"id": "bob", "name": "Bob", "provider": "claude"}),
        json!({
            "id": "room-1",
            "name": "Design Room",
            "members": ["alice", "bob"],
            "room_mode": "commander",
            "coordination": {"commander": "alice"}
        }),
    ];
    s.selected = Some("room-1".into());
    s.messages = vec![json!({
        "role": "assistant",
        "task_id": "t-room",
        "id": 7,
        "entry": 7,
        "speaker": "bob",
        "text": "Ship the fix"
    })];
    coordination::open_records(&mut s);

    let mut rt = Runtime::new(s, view, (1180.0, 800.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (mx, my) = rt.find("message-bubble").expect("message bubble");
    rt.secondary_down(mx, my);
    rt.secondary_up(mx, my);
    rt.frame(0.0);
    tap(&mut rt, "message-reply");

    let reply = rt
        .state
        .selected_references()
        .reply
        .expect("queued reply reference");
    assert_eq!(reply.name.as_deref(), Some("Bob"));
}

#[test]
fn u9_archived_thread_and_legacy_room_ignore_file_drops_pastes_and_drop_veil() {
    let png_clip = ClipboardContent::new("").with_files(vec![PathBuf::from("/tmp/example.txt")]);

    // 1. Archived thread: no drop-veil, paste returns false, drop/paste dispatch nothing.
    let mut s = base_state();
    s.threads = vec![json!({"id": "t-arch", "title": "Old", "archived": true})];
    s.thread = Some("t-arch".into());
    s.files_over = true;
    assert!(!composer_attachments::paste(&mut s, &png_clip));
    assert!(s.actions.is_empty());

    let mut rt = Runtime::new(s, view, (1180.0, 800.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(rt.find("drop-veil").is_none());
    rt.state.actions.clear();
    let (cx, cy) = rt.find("chat-surface").expect("chat-surface");
    rt.drop_files(vec![PathBuf::from("/tmp/example.txt")], Some((cx, cy)));
    rt.paste_content(png_clip.clone());
    rt.frame(0.0);
    assert!(rt.state.actions.iter().all(|a| !a.is_mutation()));
    assert!(rt.state.pending_uploads().is_empty());

    // 2. Legacy room (no commander): no drop-veil, paste returns false, drop/paste dispatch nothing.
    let mut s = base_state();
    s.bots = vec![
        json!({"id": "a", "name": "A", "provider": "codex"}),
        json!({"id": "b", "name": "B", "provider": "claude"}),
        json!({"id": "legacy", "name": "Legacy Room", "members": ["a", "b"]}),
    ];
    s.selected = Some("legacy".into());
    s.attachment_ready.insert("legacy".into());
    s.files_over = true;
    assert!(!composer_attachments::paste(&mut s, &png_clip));
    assert!(s.actions.is_empty());

    let mut rt = Runtime::new(s, view, (1180.0, 800.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(rt.find("drop-veil").is_none());
    rt.state.actions.clear();
    let (cx, cy) = rt.find("chat-surface").expect("chat-surface");
    rt.drop_files(vec![PathBuf::from("/tmp/example.txt")], Some((cx, cy)));
    rt.paste_content(png_clip.clone());
    rt.frame(0.0);
    assert!(rt.state.actions.iter().all(|a| !a.is_mutation()));
    assert!(rt.state.pending_uploads().is_empty());

    // 3. Control check: writable normal bot accepts paste.
    let mut writable = base_state();
    assert!(composer_attachments::paste(&mut writable, &png_clip));
}
