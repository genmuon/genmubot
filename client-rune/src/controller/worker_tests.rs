use super::*;

#[test]
fn parse_search_results_supports_legacy_and_unified_responses() {
    let legacy = json!({
        "hits": [{"entry_id": 9, "bot_id": "alpha", "text": "hello", "from": "user", "thread": null}]
    });
    let parsed = parse_search_results(legacy).expect("legacy payload");
    assert_eq!(parsed.chat.len(), 1);
    assert!(parsed.space.is_empty());
    assert!(parsed.memory.is_empty());

    let unified = json!({
        "hits": [{"entry_id": 1, "bot_id": "alpha", "bot": "A", "from": "bot", "text": "hi", "created_at": "2026-01-01", "thread": "t1"}],
        "space": [{"path": "mine/notes.md", "name": "notes.md", "kind": "file", "scope": "mine", "snippet": "hello"}],
        "memory": [{"kind": "shared_memory", "bot_id": null, "bot": null, "name": "共享记忆", "path": "shared", "snippet": "shared"}],
        "widgets": [{"id": "w1", "name": "行情", "emoji": "📈", "kind": null, "bot_id": "alpha"}]
    });
    let parsed = parse_search_results(unified).expect("unified payload");
    assert_eq!(parsed.chat.len(), 1);
    assert_eq!(parsed.space.len(), 1);
    assert_eq!(parsed.space[0].path, "mine/notes.md");
    assert_eq!(parsed.memory.len(), 1);
    assert_eq!(parsed.memory[0].kind, "shared_memory");
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[test]
fn cli_confirmation_change_refreshes_the_provider_panel_without_changing_the_stage() {
    let setup = json!({"cli_jobs":[{"id":"job","stage":"signing_in"}]});
    let mut confirming = setup.clone();
    confirming["cli_jobs"][0]["confirming"] = true.into();
    assert_ne!(cli_stages(&setup), cli_stages(&confirming));
    confirming["cli_jobs"][0]["confirming"] = false.into();
    assert_eq!(cli_stages(&setup), cli_stages(&confirming));
}

/// The window tells a late answer from a current one only by the session it was asked in.
#[test]
fn every_page_read_is_answered_for_the_session_that_asked() {
    let (mut worker, events) = etag_tests::test_worker();
    for path in [
        "/genmu",
        "/settings",
        "/connectors",
        "/connectors?bot=bot-1",
        "/computers",
        "/computers?bot=bot-1",
        "/usage/limits?computer=studio",
        "/mail/accounts/1/folders",
        "/memory/history?scope=shared",
        "/memory/history?scope=bot%3Amain%3AMEMORY.md",
        "/routines/r-1/runs",
        "/routines/r-1/runs?bot=team-bot",
        "/bots/bot-1/routines",
        "/bots/bot-1/bookmarks",
        "/bots/bot-1/recent-cards",
        "/skills?bot=bot-1",
        crate::model::WAITING,
        crate::model::USAGE_BUDGET,
        crate::model::USAGE_TODAY,
        crate::view::panels::connections::TEAM,
        crate::view::panels::providers::TEAM_SYNC_NODES,
        crate::view::panels::routines::PATH,
        crate::view::panels::storage::PATH,
        crate::view::panels::storage::BACKUPS,
        crate::view::vault::PATH,
        "/nobody-reads-this",
    ] {
        worker.handle_read_panel(7, path.into());
        let deadline = Instant::now() + Duration::from_secs(3);
        let answer = loop {
            worker.drain_uploads();
            if let Ok(answer) = events.try_recv() {
                break answer;
            }
            assert!(Instant::now() < deadline, "no answer for {path}");
            std::thread::yield_now();
        };
        assert!(
            matches!(&answer, Event::PanelFor { session: 7, path: page, .. } if path.starts_with(page.as_str())),
            "{path}: {answer:?}"
        );
    }
}

#[test]
fn every_team_change_is_answered_for_the_session_that_sent_it() {
    for (reply, page) in [
        (TeamReply::Page("/team/saved"), "/team/saved"),
        (TeamReply::WithTeamStatus("/team/saved"), "/team/saved"),
        (TeamReply::ReloadOnError("/team/list".into()), "/team/list"),
        (TeamReply::Inline("bot-page-saved".into()), "bot-page-saved"),
    ] {
        let (mut worker, events) = etag_tests::test_worker();
        let action = Action::Team {
            path: "/team/list/1".into(),
            change: TeamChange::Delete,
            reply,
        };
        worker.run_mutation_job(1, 7, MutationJob::from_action(None, 7, action));
        let answer = events.try_recv().unwrap();
        assert!(
            matches!(&answer, Event::PanelFor { session: 7, path, .. } if path == page),
            "{answer:?}"
        );
    }
}

#[test]
fn nothing_is_swapped_or_installed_under_a_payment() {
    let control = super::super::lifecycle::Control::default();
    control.offer_backend("next".into());
    control.hold_for_payment(true);
    assert!(Retirement::offered(&control).is_none());
    control.hold_for_payment(false);
    assert!(matches!(
        Retirement::offered(&control),
        Some(Retirement::HotBackend(_))
    ));
}

#[test]
fn an_entry_refusal_is_known_by_its_code_and_an_older_entry_by_its_words() {
    let out = ("team_signed_out", "请先登录团队账号");
    // Whatever the words became after a rewording or in another language.
    assert!(refused("Sign in again", Some(out.0), out.0, out.1));
    assert!(!refused("x", Some("workbench_refused"), out.0, out.1));
    let old = genmubot_client_core::i18n::t_server(out.1);
    assert!(refused(&old, None, out.0, out.1));
    assert!(!refused("连不上 Genmubot", None, out.0, out.1));
    let no_seat = genmubot_client_core::i18n::t_server("这个团队子账号没有有效席位");
    assert!(team_out(&no_seat, None, true) && !team_out(&no_seat, None, false));
    assert!(team_out(&old, None, false));
}

#[test]
fn provider_status_retries_one_glitch_and_reports_real_refusals() {
    let now = Instant::now();
    let mut watch = CliStatusWatch::default();
    let error = |status, code: Option<&str>| {
        Err(Refusal {
            said: "fixture".into(),
            status,
            code: code.map(str::to_owned),
        })
    };
    for path in ["/providers", "/providers?computer=studio"] {
        watch.select(path);
        for status in [0, 502, 503, 504] {
            assert!(!watch.observed(&error(status, None), now));
            assert!(!watch.due(now));
            let next = now + TRANSIENT_BLIP_RETRY;
            assert!(watch.due(next));
            assert!(watch.observed(&error(status, None), next));
            assert!(watch.next(next).is_none());
        }
        for (status, code) in [(403, None), (413, None), (503, Some("forbidden"))] {
            watch.started(path, &json!({"job":"fixture"}), now);
            assert!(watch.observed(&error(status, code), now));
            assert!(watch.next(now).is_none());
        }
        assert!(!watch.observed(&error(502, None), now));
        assert!(watch.observed(&Ok(json!({"providers":[]})), now + TRANSIENT_BLIP_RETRY));
        assert!(watch.next(now).is_none());
        assert!(watch.loaded, "the next poll must retain complete rows");
        watch.select(path);
        assert!(
            !watch.loaded,
            "manual refresh should show each completed row"
        );
        assert!(watch.observed(&Ok(json!({"providers":[]})), now));
        assert!(watch.loaded);
        watch.started(path, &json!({"job":"fixture"}), now);
        assert!(!watch.loaded, "a mutation invalidates the previous rows");
    }
}

#[test]
fn remote_codex_setup_follows_initial_and_mid_login_read_errors_until_done() {
    let now = Instant::now();
    let mut watch = CliStatusWatch::default();
    let node = "/providers?computer=demo";
    let offline = Err("temporary tunnel timeout".to_owned().into());
    watch.select(node);
    watch.started(node, &json!({"job":"fixture"}), now);
    assert!(watch.due(now));

    // An explicit providers read can fail before any busy response was received.
    watch.observed(&offline, now);
    assert!(!watch.due(now));
    let later = now + CliStatusWatch::RETRY;
    assert!(watch.due(later));
    watch.observed(
        &Ok(json!({"cli_jobs":[{"provider":"codex","id":"fixture","stage":"signing_in"}]})),
        later,
    );
    assert!(!watch.due(later));
    assert!(watch.due(later + Duration::from_secs(2)));

    // The background refresh uses the same observer, not "no response means done".
    watch.observed(&offline, later);
    let done = later + CliStatusWatch::RETRY;
    assert!(watch.due(done));
    watch.observed(
        &Ok(json!({
            "cli_jobs":[{"provider":"codex","id":"fixture","stage":"done"}],
            "providers":[{"id":"codex","signed_in":true}],
        })),
        done,
    );
    assert!(!watch.due(done));
}

#[test]
fn quiet_desktop_checks_remote_login_independently_without_spinning() {
    let now = Instant::now();
    for provider in ["claude", "antigravity", "codex", "cursor", "opencode"] {
        for stage in ["installing", "upgrading", "signing_in"] {
            let mut watch = CliStatusWatch::default();
            let node = "/providers?computer=demo";
            watch.select(node);
            watch.started(node, &json!({"job":"fixture"}), now);
            let accepting = stage == "signing_in";
            watch.observed(
                &Ok(json!({"cli_jobs":[{"provider":provider,"id":"fixture","stage":stage,"confirming":accepting}]})),
                now,
            );
            assert!(!watch.due(now), "repeated request without a delay");
            let bound = if accepting { 500 } else { 3000 };
            assert!(watch.due(now + Duration::from_millis(bound)));
            watch.observed(&Ok(json!({"cli_jobs":[]})), now);
            assert!(!watch.due(now + SYNC_FALLBACK_RESYNC));
        }
    }
}

#[test]
fn remote_cli_watch_is_bounded_and_does_not_follow_another_computer() {
    let now = Instant::now();
    let mut watch = CliStatusWatch::default();
    let node = "/providers?computer=demo";
    let other = "/providers?computer=other";
    watch.select(node);
    watch.started("/providers", &json!({"job":"local"}), now);
    assert!(!watch.due(now));
    watch.started(node, &json!({"job":"remote"}), now);
    assert!(watch.due(now));
    watch.select(other);
    watch.started(node, &json!({"job":"old node"}), now);
    assert!(!watch.due(now));

    watch.started(other, &json!({"job":"new node"}), now);
    let expired = now + CliStatusWatch::REMOTE_LIMIT;
    let still_busy = Ok(json!({"cli_jobs":[{"stage":"signing_in"}]}));
    watch.observed(&still_busy, expired - Duration::from_secs(1));
    assert!(!watch.due(expired));
    watch.observed(&Err("offline".to_owned().into()), expired);
    assert!(!watch.due(expired));
}

#[test]
fn local_cli_terminal_stage_retries_a_failed_provider_read_without_a_second_stage_change() {
    let now = Instant::now();
    let mut watch = CliStatusWatch::default();
    watch.bootstrap_changed(now);
    watch.observed(&Err("temporary local timeout".to_owned().into()), now);
    assert!(!watch.due(now));
    let later = now + CliStatusWatch::RETRY;
    assert!(watch.due(later));
    watch.observed(
        &Ok(json!({"providers":[{"id":"codex","signed_in":true}]})),
        later,
    );
    assert!(!watch.due(later));
    watch.bootstrap_changed(later);
    let expired = later + CliStatusWatch::LOCAL_LIMIT;
    watch.observed(&Err("still unavailable".to_owned().into()), expired);
    assert!(!watch.due(expired));
}

/// Across the whole client: every page any view reads by a constant or a literal reaches the
/// backend through one of the worker's arms, not the "page not connected yet" fallback.
/// A constant resolves in its own file, else in the files named like the module it is read
/// through, else under every value a constant of that name holds.
#[test]
fn every_constant_page_read_anywhere_is_wired_up() {
    fn sources(dir: &std::path::Path, all: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, all);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.to_string_lossy().contains("tests")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                all.push((path.to_string_lossy().into_owned(), text));
            }
        }
    }
    let wired = |path: &str| {
        crate::view::connector_widget::reads(path)
            || async_panel_read(path)
            || usage_read(path)
            || plain_read(path)
    };
    let mut all = vec![];
    sources(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut all,
    );
    let values = |text: &str, name: &str| -> Vec<String> {
        text.split(&format!("const {name}: &str = \""))
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .filter(|value| value.starts_with('/'))
            .map(str::to_owned)
            .collect()
    };
    let (mut constants, mut literals) = (0, 0);
    for (file, text) in &all {
        for read in text.split("Action::ReadPanel(").skip(1) {
            let read = read.trim_start();
            if let Some(literal) = read.strip_prefix('"').filter(|l| l.starts_with('/')) {
                let path = literal.split('"').next().unwrap();
                literals += 1;
                assert!(wired(path), "{file}: {path}");
                continue;
            }
            let Some(named) = read
                .split(".into()")
                .next()
                .filter(|named| named.len() < 80 && !named.contains(['(', ' ', '\n']))
            else {
                continue;
            };
            let mut parts = named.rsplit("::");
            let name = parts.next().unwrap();
            if !name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
            {
                continue;
            }
            // Read through its module, or imported by `use …::NAME;`, or this file's own.
            let imported = || {
                text.lines().find_map(|line| {
                    line.trim()
                        .strip_prefix("use ")?
                        .strip_suffix(&format!("::{name};"))?
                        .rsplit("::")
                        .next()
                })
            };
            let module = parts
                .next()
                .or_else(imported)
                .and_then(|module| match module {
                    // The file's folder is the module above it.
                    "super" => std::path::Path::new(file).parent()?.file_name()?.to_str(),
                    "self" | "crate" => None,
                    module => Some(module),
                });
            let mut found = match module {
                None => values(text, name),
                Some(module) => all
                    .iter()
                    .filter(|(other, _)| {
                        other.ends_with(&format!("/{module}.rs"))
                            || other.ends_with(&format!("/{module}/mod.rs"))
                    })
                    .flat_map(|(_, other)| values(other, name))
                    .collect(),
            };
            if found.is_empty() {
                found = all
                    .iter()
                    .flat_map(|(_, other)| values(other, name))
                    .collect();
            }
            for path in found {
                constants += 1;
                assert!(wired(&path), "{file}: {named} = {path}");
            }
        }
    }
    assert!(
        constants >= 20 && literals >= 3,
        "{constants} constants, {literals} literals"
    );
}

fn page(entries: Value, tasks: Value, cursor: i64) -> Value {
    json!({"entries":entries,"tasks":tasks,"next_cursor":cursor,"has_more":false,"actions":[],"threads":[],"reactions":[]})
}

fn merge_page(chat: &mut Chat, entries: Value, tasks: Value, cursor: i64) {
    chat.merge(page(entries, tasks, cursor), false).unwrap();
}

fn chat_with(entries: Value, tasks: Value, cursor: i64) -> Chat {
    let mut chat = Chat::default();
    merge_page(&mut chat, entries, tasks, cursor);
    chat
}
#[test]
fn a_chat_switched_back_to_shows_at_once_and_reads_on_from_where_it_was() {
    let mut cache = ChatCache::default();
    cache.update(
        Some(1),
        &json!({"owner":"account","primary":"workbench"}),
        &[json!({"id":"alpha"}), json!({"id":"beta"})],
        Some("alpha"),
    );
    let mut chat = chat_with(json!([{"id":7,"task_id":"t"}]), json!([]), 7);
    cache.park(1, &mut chat, Some("alpha"), &None);
    assert!(chat.body.is_null(), "the next Bot starts from nothing");
    // A chat never read is not kept.
    cache.park(1, &mut chat, Some("beta"), &None);
    assert_eq!(cache.parked.len(), 1);
    let shown = std::cell::RefCell::new(Vec::new());
    let emit = |event| shown.borrow_mut().push(event);
    let other = cache.unpark(1, "alpha", &Some("tab".into()), 3, &emit);
    assert!(other.body.is_null() && shown.borrow().is_empty());
    let back = cache.unpark(1, "alpha", &None, 4, &emit);
    assert_eq!(back.cursor, 7);
    assert!(cache.parked.is_empty());
    let shown = shown.into_inner();
    let [
        Event::ChatPrepared {
            view,
            bot,
            prepared,
            ..
        },
    ] = shown.as_slice()
    else {
        panic!("one chat shown");
    };
    assert_eq!((*view, bot.as_str()), (4, "alpha"));
    assert_eq!(prepared.entries[0]["id"], 7);
}

#[test]
fn parked_chats_are_discarded_when_the_session_account_or_workbench_changes() {
    let bots = [json!({"id":"alpha"})];
    let original = json!({"owner":"account","primary":"workbench"});
    for (session, boot) in [
        (2, original.clone()),
        (1, json!({"owner":"other","primary":"workbench"})),
        (1, json!({"owner":"account","primary":"other"})),
        (
            1,
            json!({"owner":"account","primary":"workbench","team":{"admin":false}}),
        ),
    ] {
        let mut cache = ChatCache::default();
        cache.update(Some(1), &original, &bots, Some("alpha"));
        let mut chat = chat_with(json!([{"id":7}]), json!([]), 7);
        cache.park(1, &mut chat, Some("alpha"), &None);
        assert_eq!(cache.parked.len(), 1);
        let emit = |_| panic!("another authorization scope cannot see the parked chat");
        assert_eq!(cache.unpark(2, "alpha", &None, 1, &emit).cursor, 0);
        assert!(cache.update(Some(session), &boot, &bots, Some("alpha")));
        assert!(cache.parked.is_empty());
        let chat = cache.unpark(session, "alpha", &None, 2, &emit);
        assert!(chat.body.is_null() && chat.cursor == 0);
    }
}

#[test]
fn team_chats_cache_within_exact_scope_and_invalidate_across_tenants_or_unknown_bots() {
    // Malformed/incomplete team scopes and unknown bots are never parked.
    for (boot, bot) in [
        (
            json!({"owner":"account","primary":"workbench","team":{"admin":false}}),
            json!({"id":"alpha"}),
        ),
        (
            json!({"owner":"team:company/user","primary":"workbench"}),
            json!({"id":"alpha"}),
        ),
        (
            json!({"owner":"account","primary":"workbench"}),
            json!({"id":"different-bot"}),
        ),
    ] {
        let mut cache = ChatCache::default();
        cache.update(Some(1), &boot, &[bot], Some("alpha"));
        let mut chat = chat_with(json!([{"id":7}]), json!([]), 7);
        cache.park(1, &mut chat, Some("alpha"), &None);
        assert!(cache.parked.is_empty());
        let back = cache.unpark(1, "alpha", &None, 2, &|_| panic!("not a verified chat"));
        assert!(back.body.is_null() && back.cursor == 0);
    }

    // Valid team bots park and unpark cleanly within the exact (session, owner, primary, team, bot, thread).
    let team_a_boot = json!({
        "owner": "alice@example.test",
        "primary": "workbench",
        "team": {"company": "gen10000001", "user": "alice", "role": "member", "admin": false}
    });
    let team_a_bots = [
        json!({"id": "alpha", "team": {"private": false, "role": "member"}}),
        json!({"id": "beta", "team": {"private": true, "role": "member"}}),
    ];
    let mut cache = ChatCache::default();
    cache.update(Some(1), &team_a_boot, &team_a_bots, Some("alpha"));
    let mut alpha_main = chat_with(json!([{"id": 11, "task_id": "t1"}]), json!([]), 11);
    cache.park(1, &mut alpha_main, Some("alpha"), &None);
    let mut alpha_tab = chat_with(json!([{"id": 12, "task_id": "t2"}]), json!([]), 12);
    cache.park(1, &mut alpha_tab, Some("alpha"), &Some("thr-1".into()));
    assert_eq!(cache.parked.len(), 2);

    // Same scope + thread unparks immediately.
    let shown = std::cell::RefCell::new(Vec::new());
    let emit = |event| shown.borrow_mut().push(event);
    let restored = cache.unpark(1, "alpha", &Some("thr-1".into()), 9, &emit);
    assert_eq!(restored.cursor, 12);
    assert_eq!(shown.borrow().len(), 1);
    cache.park(
        1,
        &mut chat_with(json!([{"id": 12}]), json!([]), 12),
        Some("alpha"),
        &Some("thr-1".into()),
    );

    // Cross-tenant / cross-account / cross-session / role-change switches strictly clear parked team chats.
    for (next_session, next_boot, next_bots) in [
        (2, team_a_boot.clone(), team_a_bots.to_vec()),
        (
            1,
            json!({
                "owner": "bob@example.test",
                "primary": "workbench",
                "team": {"company": "gen10000001", "user": "alice", "role": "member", "admin": false}
            }),
            team_a_bots.to_vec(),
        ),
        (
            1,
            json!({
                "owner": "alice@example.test",
                "primary": "workbench",
                "team": {"company": "gen20000002", "user": "alice", "role": "member", "admin": false}
            }),
            team_a_bots.to_vec(),
        ),
        (
            1,
            json!({
                "owner": "alice@example.test",
                "primary": "workbench",
                "team": {"company": "gen10000001", "user": "bob", "role": "member", "admin": false}
            }),
            team_a_bots.to_vec(),
        ),
        (
            1,
            json!({
                "owner": "alice@example.test",
                "primary": "workbench",
                "team": {"company": "gen10000001", "user": "alice", "role": "admin", "admin": true}
            }),
            team_a_bots.to_vec(),
        ),
        (
            1,
            team_a_boot.clone(),
            vec![
                json!({"id": "alpha", "team": {"private": true, "role": "member"}}),
                json!({"id": "beta", "team": {"private": true, "role": "member"}}),
            ],
        ),
    ] {
        let mut isolated = ChatCache::default();
        isolated.update(Some(1), &team_a_boot, &team_a_bots, Some("alpha"));
        let mut c = chat_with(json!([{"id": 21}]), json!([]), 21);
        isolated.park(1, &mut c, Some("alpha"), &None);
        assert_eq!(isolated.parked.len(), 1);
        isolated.update(Some(next_session), &next_boot, &next_bots, Some("alpha"));
        assert!(
            isolated.parked.is_empty(),
            "scope or bot permission change must evict parked team chat"
        );
        let back = isolated.unpark(next_session, "alpha", &None, 3, &|_| {
            panic!("cross-scope unpark must never emit ChatPrepared")
        });
        assert!(back.body.is_null() && back.cursor == 0);
    }
}

#[test]
fn changed_team_role_or_privacy_invalidates_the_open_chat() {
    let boot = json!({"owner":"account","primary":"workbench","team":{"admin":false}});
    let mut cache = ChatCache::default();
    let mut bots = [json!({"id":"alpha","team":{"private":false,"role":"head"}})];
    cache.update(Some(1), &boot, &bots, Some("alpha"));
    assert!(!cache.update(Some(1), &boot, &bots, Some("alpha")));
    bots[0]["team"]["private"] = json!(true);
    assert!(cache.update(Some(1), &boot, &bots, Some("alpha")));
    bots[0]["team"]["role"] = json!("member");
    assert!(cache.update(Some(1), &boot, &bots, Some("alpha")));
    assert!(cache.update(Some(1), &boot, &[], Some("alpha")));
}

#[test]
fn incremental_task_snapshots_update_existing_rows_without_duplicates() {
    let mut chat = chat_with(
        json!([{"id":10,"task_id":"t"}]),
        json!([{"id":"t","status":"running"}]),
        10,
    );
    merge_page(
        &mut chat,
        json!([{"id":10,"task_id":"t"},{"id":11,"task_id":"t"}]),
        json!([{"id":"t","status":"completed"}]),
        11,
    );
    let prepared = chat.prepare("b", None, false);
    assert_eq!(prepared.entries.len(), 2);
    assert_eq!(chat.tasks["t"]["status"], "completed");
    assert_eq!(chat.tasks.len(), 1);
    assert_eq!(prepared.next_cursor, 11);
    assert_eq!(chat.cursor, 11);
    // Underlying `Chat.entries` never duplicates `task` payloads onto each entry.
    assert!(chat.entries.iter().all(|entry| entry.get("task").is_none()));
}

#[test]
fn deduplicated_chat_prepare_matches_embedded_task_output_and_parks_bounded_entries() {
    let mut chat = Chat::default();
    let entries: Vec<Value> = (1..=260)
        .map(|i| {
            json!({
                "id": i,
                "task_id": format!("t-{}", i / 20),
                "kind": if i % 2 == 1 { "user_message" } else { "assistant_message" },
                "content": format!("msg-{i}"),
            })
        })
        .collect();
    let tasks: Vec<Value> = (0..=13)
        .map(|t| {
            json!({
                "id": format!("t-{t}"),
                "bot_id": "alpha",
                "status": if t == 13 { "running" } else { "completed" },
            })
        })
        .collect();
    chat.merge(page(json!(entries), json!(tasks), 260), false)
        .unwrap();
    assert!(chat.entries.iter().all(|entry| entry.get("task").is_none()));

    let prepared = chat.prepare("alpha", None, false);
    assert!(prepared.running);
    assert_eq!(prepared.next_cursor, 260);
    assert!(!prepared.messages.is_empty());

    // ChatCache caps parked chats at MAX_PARKED and trims parked entries to MAX_PARKED_ENTRIES (200).
    let mut cache = ChatCache::default();
    let boot = json!({"owner": "u1", "primary": "p1"});
    let total_bots = MAX_PARKED + 2;
    let bots: Vec<Value> = (0..total_bots)
        .map(|i| json!({"id": format!("bot-{i}")}))
        .collect();
    cache.update(Some(1), &boot, &bots, Some("bot-0"));

    cache.park(1, &mut chat, Some("bot-0"), &None);
    let parked_zero = cache.parked_for("bot-0", None).unwrap();
    assert_eq!(parked_zero.entries.len(), MAX_PARKED_ENTRIES);
    assert!(parked_zero.older);
    assert_eq!(parked_zero.entries[0]["id"], 61);
    assert_eq!(parked_zero.entries.last().unwrap()["id"], 260);
    // Stale completed tasks only referenced by trimmed entries are pruned.
    assert!(!parked_zero.tasks.contains_key("t-0"));
    assert!(parked_zero.tasks.contains_key("t-13"));

    for i in 1..total_bots {
        let mut c = chat_with(json!([{"id": i, "task_id": "t"}]), json!([]), i as i64);
        cache.park(1, &mut c, Some(&format!("bot-{i}")), &None);
    }
    assert_eq!(cache.parked.len(), MAX_PARKED);
    assert!(cache.parked_for("bot-0", None).is_none());
    assert!(cache.parked_for("bot-1", None).is_none());
    assert!(cache.parked_for("bot-2", None).is_some());
    assert!(
        cache
            .parked_for(&format!("bot-{}", total_bots - 1), None)
            .is_some()
    );
}

/// Entry `id` was written `id` seconds into the day, so a later entry is newer.
fn written_at(id: i64) -> String {
    format!(
        "2026-12-18T{:02}:{:02}:{:02}Z",
        10 + id / 3600,
        id / 60 % 60,
        id % 60
    )
}

/// The prompt that starts `task`, as the server sends it.
fn asked(id: i64, task: &str) -> Value {
    json!({"id":id,"task_id":task,"kind":"user_message","origin":"user",
        "content":format!("Question for {task}"),"created_at":written_at(id),"event":null})
}

/// A slimmed engine output of `task`, as the server sends it.
fn engine_output(id: i64, task: &str, data: Value) -> Value {
    json!({"id":id,"task_id":task,"kind":"task_event","origin":"user","created_at":written_at(id),
        "event":{"id":id,"task_id":task,"kind":"output","created_at":written_at(id),"data":data}})
}

fn streamed(id: i64, task: &str, frame: Value) -> Value {
    engine_output(id, task, json!({"type":"stream_event","event":frame}))
}

/// `turns` finished turns, a prompt and a final reply each, then the prompt of `current`.
fn history_then_prompt(turns: usize) -> Vec<Value> {
    let mut entries: Vec<Value> = (0..turns as i64)
        .flat_map(|turn| {
            let task = format!("done-{turn}");
            let reply = json!({"type":"assistant","message":{"id":format!("reply-{turn}"),
                "content":[{"type":"text","text":format!("Answer {turn}")}]}});
            [
                asked(2 * turn + 1, &task),
                engine_output(2 * turn + 2, &task, reply),
            ]
        })
        .collect();
    entries.push(asked(entries.len() as i64 + 1, "current"));
    entries
}

fn turn_tasks(turns: usize, status: &str) -> Value {
    (0..turns)
        .map(|turn| json!({"id":format!("done-{turn}"),"bot_id":"b","status":"completed"}))
        .chain([json!({"id":"current","bot_id":"b","status":status})])
        .collect()
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    /// Parking keeps a running turn whole from its prompt on, however long its reply, so it
    /// comes back as it was. Otherwise the newest MAX_PARKED_ENTRIES entries stay, as before.
    #[test]
    fn a_parked_running_reply_keeps_its_prompt_and_partial_text(
        turns in 0usize..150,
        frames in 0usize..1000,
        running in proptest::prelude::any::<bool>(),
    ) {
        let mut entries = history_then_prompt(turns);
        let start = entries.len() - 1;
        let words = (0..frames).map(|word| {
            json!({"type":"content_block_delta","index":0,
                "delta":{"type":"text_delta","text":format!("w{word} ")}})
        });
        let block = json!({"type":"text","text":""});
        for frame in [
            json!({"type":"message_start","message":{"id":"live"}}),
            json!({"type":"content_block_start","index":0,"content_block":block}),
        ]
        .into_iter()
        .chain(words)
        {
            entries.push(streamed(entries.len() as i64 + 1, "current", frame));
        }
        let total = entries.len();
        let status = if running { "running" } else { "completed" };
        let mut chat = chat_with(json!([]), turn_tasks(turns, status), total as i64);
        // One entry per frame, as older pages and long tool runs still leave them.
        chat.entries = entries;
        let current = |messages: Vec<Value>| {
            messages
                .into_iter()
                .filter(|message| message["task_id"] == "current")
                .collect::<Vec<_>>()
        };
        let before = current(chat.prepare("b", None, false).messages);
        let spoken = before.iter().any(|message| {
            message["role"] == "assistant"
                && message["text"].as_str().is_some_and(|text| text.starts_with("w0"))
        });
        proptest::prop_assert_eq!(spoken, frames > 0);
        chat.trim_for_park();
        let kept = chat.entries.len();
        if running {
            proptest::prop_assert_eq!(kept, (total - start).max(total.min(MAX_PARKED_ENTRIES)));
            let after = current(chat.prepare("b", None, false).messages);
            proptest::prop_assert!(after.iter().any(|message| message["role"] == "user"));
            proptest::prop_assert_eq!(after, before);
        } else {
            proptest::prop_assert_eq!(kept, total.min(MAX_PARKED_ENTRIES));
        }
    }
}

#[test]
fn evict_thread_drops_closed_parked_chat_and_prunes_sibling_thread_lists() {
    let mut cache = ChatCache::default();
    let boot = json!({"owner": "u1", "primary": "p1"});
    let bots = vec![json!({"id": "alpha"}), json!({"id": "beta"})];
    cache.update(Some(1), &boot, &bots, Some("alpha"));

    let mut alpha_main = chat_with(json!([]), json!([]), 1);
    alpha_main.body["threads"] = json!([{"id": "t1"}, {"id": "t2"}]);
    let mut alpha_t1 = chat_with(json!([{"id": 2, "task_id": "a"}]), json!([]), 2);
    alpha_t1.body["threads"] = json!([{"id": "t1"}, {"id": "t2"}]);
    let mut beta_t1 = chat_with(json!([{"id": 3, "task_id": "b"}]), json!([]), 3);
    beta_t1.body["threads"] = json!([{"id": "t1"}]);

    cache.park(1, &mut alpha_main, Some("alpha"), &None);
    cache.park(1, &mut alpha_t1, Some("alpha"), &Some("t1".into()));
    cache.park(1, &mut beta_t1, Some("beta"), &Some("t1".into()));

    cache.evict_thread("alpha", "t1");

    assert!(cache.parked_for("alpha", Some("t1")).is_none());
    assert!(cache.parked_for("beta", Some("t1")).is_some());
    let main_threads = cache.parked_for("alpha", None).unwrap().body["threads"]
        .as_array()
        .unwrap();
    assert_eq!(main_threads, &vec![json!({"id": "t2"})]);
    let beta_threads = cache.parked_for("beta", Some("t1")).unwrap().body["threads"]
        .as_array()
        .unwrap();
    assert_eq!(beta_threads, &vec![json!({"id": "t1"})]);
}
#[test]
fn older_pages_preserve_live_cards_tabs_reactions_and_forward_cursor() {
    let mut chat = Chat::default();
    let mut latest = page(json!([{"id":30,"task_id":"current"}]), json!([]), 30);
    latest["older"] = true.into();
    latest["actions"] = json!([{"id":"live","payload_hash":"latest"}]);
    latest["threads"] = json!([{"id":"live-tab"}]);
    latest["reactions"] = json!([{"entry":30,"who":"user","emoji":"👍"}]);
    chat.merge(latest, false).unwrap();
    chat.merge(page(json!([{"id":2,"task_id":"old"}]), json!([]), 2), true)
        .unwrap();
    let prepared = chat.prepare("b", None, false);
    assert_eq!(prepared.entries[0]["id"], 2);
    assert_eq!(prepared.entries[1]["id"], 30);
    assert_eq!(prepared.next_cursor, 30);
    assert_eq!(prepared.actions[0]["payload_hash"], "latest");
    assert_eq!(prepared.threads[0]["id"], "live-tab");
    assert_eq!(prepared.reactions[0]["emoji"], "👍");
    assert!(!chat.older);
}
#[test]
fn history_and_replayed_entries_preserve_the_live_deletion_cursor() {
    let mut chat = Chat::default();
    let mut page1 = page(json!([{"id":20},{"id":30}]), json!([]), 30);
    page1["older"] = true.into();
    page1["forgotten"] = json!(["first", "last"]);
    chat.merge(page1, false).unwrap();
    assert_eq!(
        chat.path("b", None, true).unwrap(),
        "/bots/b/chat?before=20&history_only=true"
    );
    let old = json!({"entries":[{"id":10},{"id":20}],"forgotten":["stale"]});
    chat.merge(old, true).unwrap();
    chat.merge(
        page(json!([{"id":30},{"id":40},{"id":40}]), json!([]), 40),
        false,
    )
    .unwrap();
    assert_eq!(chat.entries.len(), 4);
    assert_eq!(
        chat.path("b", None, false).unwrap(),
        "/bots/b/chat?after=40&forgotten_after=last"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    /// A block's adjacent deltas fold into one entry as forward pages arrive, however the frames
    /// are split into pages, replayed or read back from a chat opened mid-reply, and the chat
    /// renders exactly as with one entry per frame.
    #[test]
    fn folded_deltas_render_the_same_chat_as_one_frame_per_page(
        turns in 0usize..4,
        messages in proptest::collection::vec(
            proptest::collection::vec(
                (
                    0usize..3,
                    proptest::collection::vec(
                        proptest::sample::select(
                            vec!["Hello", " ", "world", "\n", "café", "😀"],
                        ),
                        0..30,
                    ),
                ),
                1..4,
            ),
            1..4,
        ),
        opened in proptest::prelude::any::<proptest::sample::Index>(),
        latest in 1usize..40,
        pages in proptest::collection::vec(
            (0usize..8, 1usize..40, proptest::prelude::any::<bool>()),
            1..30,
        ),
        receipt in proptest::option::of(proptest::prelude::any::<proptest::sample::Index>()),
        running in proptest::prelude::any::<bool>(),
    ) {
        let mut all = history_then_prompt(turns);
        // The block each entry is a delta of, if any.
        let mut deltas = vec![None; all.len()];
        for (message, blocks) in messages.iter().enumerate() {
            // A running reply is still writing the last block of its last message.
            let live = running && message + 1 == messages.len();
            let start = json!({"type":"message_start","message":{"id":format!("m{message}")}});
            let mut frames = vec![start];
            for (index, (kind, words)) in blocks.iter().enumerate() {
                let tool = format!("tool-{message}-{index}");
                let (block, delta) = match kind {
                    0 => (json!({"type":"text","text":""}), "text_delta"),
                    1 => (json!({"type":"thinking"}), "thinking_delta"),
                    _ => (json!({"type":"tool_use","id":tool,"name":"Read"}), "input_json_delta"),
                };
                frames.push(
                    json!({"type":"content_block_start","index":index,"content_block":block}),
                );
                for word in words {
                    let mut delta = json!({"type":delta});
                    if *kind == 0 {
                        delta["text"] = json!(word);
                    }
                    frames.push(json!({"type":"content_block_delta","index":index,"delta":delta}));
                }
                if !live || index + 1 < blocks.len() {
                    frames.push(json!({"type":"content_block_stop","index":index}));
                }
            }
            if !live {
                frames.extend([json!({"type":"message_delta"}), json!({"type":"message_stop"})]);
            }
            for frame in frames {
                let delta = frame["type"] == "content_block_delta";
                deltas.push(delta.then(|| (message, frame["index"].clone())));
                all.push(streamed(all.len() as i64 + 1, "current", frame));
            }
        }
        // The server may attach the turn's memory receipt to any entry of a page.
        if let Some(at) = receipt.map(|at| at.index(all.len())) {
            all[at]["memory_receipt"] = json!({"memory_updated":true});
            deltas[at] = None;
        }
        let tasks = turn_tasks(turns, if running { "running" } else { "completed" });
        let last = all.len() as i64;
        let mut reference = chat_with(json!([]), tasks.clone(), last);
        reference.entries = all.clone();
        let id = |at: usize| all[at]["id"].as_i64().unwrap();
        let read = |from: usize, to: usize| {
            let mut answer = page(json!(all[from..to]), tasks.clone(), id(to - 1));
            answer["older"] = (from > 0).into();
            answer
        };
        // The chat opens on the newest entries so far, then reads older pages back and newer
        // ones forward. A forward page may reach back over entries already merged, as a
        // replayed read does.
        let open = opened.index(all.len()) + 1;
        let start = open.saturating_sub(latest);
        let (mut first, mut merged) = (start, open);
        let mut chat = Chat::default();
        chat.merge(read(start, open), false).unwrap();
        let mut steps = pages.into_iter();
        while chat.older || merged < all.len() {
            // Once the random pages run out, whole pages read the rest, older ones first.
            let (back, len, older) = steps.next().unwrap_or((0, all.len(), true));
            if older && chat.older {
                // A folded delta keeps its first frame's ID, so no older page repeats a frame.
                let before = format!("/bots/b/chat?before={}&history_only=true", id(first));
                proptest::prop_assert_eq!(chat.path("b", None, true), Some(before));
                proptest::prop_assert_eq!(chat.prepare("b", None, false).older, Some(id(first)));
                let to = first;
                first = first.saturating_sub(len);
                chat.merge(read(first, to), true).unwrap();
            } else {
                let from = merged.saturating_sub(back);
                let to = (from + len).min(all.len());
                if from < to {
                    chat.merge(read(from, to), false).unwrap();
                    merged = merged.max(to);
                }
            }
        }
        let (want, got) = (reference.prepare("b", None, false), chat.prepare("b", None, false));
        let said = |messages: &[Value]| {
            messages
                .iter()
                .filter(|message| message["role"] == "assistant" && message["task_id"] == "current")
                .filter_map(|message| message["text"].as_str())
                .collect::<String>()
        };
        let hello = messages
            .iter()
            .flatten()
            .any(|(kind, words)| *kind == 0 && words.contains(&"Hello"));
        proptest::prop_assert_eq!(said(&want.messages).contains("Hello"), hello);
        proptest::prop_assert_eq!(&got.messages, &want.messages);
        proptest::prop_assert_eq!(&got.heard, &want.heard);
        proptest::prop_assert_eq!(&got.thinking, &want.thinking);
        proptest::prop_assert_eq!((got.running, got.older), (want.running, want.older));
        proptest::prop_assert_eq!(got.ui_fingerprint, want.ui_fingerprint);
        // Older pages keep one entry per frame. Read forward, a run of a block's deltas is one.
        let mut runs = deltas[start..].to_vec();
        runs.dedup_by(|delta, kept| delta.is_some() && delta == kept);
        proptest::prop_assert_eq!(chat.entries.len(), start + runs.len());
        proptest::prop_assert_eq!(chat.cursor, last);
    }
}

#[test]
fn forgetting_the_last_loaded_turn_resets_to_latest_surviving_history() {
    let mut chat = chat_with(json!([{"id":90,"task_id":"deleted"}]), json!([]), 90);
    let mut deleted = page(json!([]), json!([]), 90);
    deleted["forgotten"] = json!(["deleted"]);
    chat.merge(deleted, false).unwrap();
    assert_eq!(chat.cursor, 0);
    assert!(chat.entries.is_empty());
    merge_page(
        &mut chat,
        json!([{"id":40,"task_id":"survives"}]),
        json!([]),
        40,
    );
    assert_eq!(chat.entries[0]["task_id"], "survives");
    assert_eq!(chat.cursor, 40);
}
#[test]
fn stalled_catchup_does_not_change_the_cache() {
    let mut chat = chat_with(json!([{"id":8,"task_id":"t"}]), json!([]), 8);
    let prior = chat.body.clone();
    let mut stalled = page(json!([{"id":9,"task_id":"t"}]), json!([]), 8);
    stalled["has_more"] = true.into();
    assert!(chat.merge(stalled, false).is_err());
    assert_eq!(chat.body, prior);
    assert_eq!(chat.entries.len(), 1);
}
#[test]
fn unchanged_deltas_skip_history_but_every_live_surface_invalidates_them() {
    let running = json!([{"id":"t","status":"running","output":"old"}]);
    let chat = chat_with(json!([{"id":8,"task_id":"t"}]), running.clone(), 8);
    let unchanged = page(json!([]), running, 8);
    assert!(chat.unchanged(&unchanged, false));
    assert!(!chat.unchanged(&unchanged, true));
    for (key, value) in [
        (
            "actions",
            json!([{"id":"approval","status":"pending","payload_hash":"new"}]),
        ),
        ("reactions", json!([{"entry":8,"who":"user","emoji":"👍"}])),
        ("threads", json!([{"id":"new-tab"}])),
        ("private_thread", json!("u-tanaka-b")),
        ("bot", json!({"id":"b","model":"changed"})),
        ("forgotten", json!(["t"])),
        (
            "entries",
            json!([{"id":9,"task_id":"t","content":"stream delta"}]),
        ),
        (
            "tasks",
            json!([{"id":"t","status":"completed","output":"old"}]),
        ),
        (
            "tasks",
            json!([{"id":"t","status":"running","output":"new words"}]),
        ),
        ("tasks", json!([{"id":"new","status":"running"}])),
        ("next_cursor", json!(9)),
        ("has_more", json!(true)),
    ] {
        let mut changed = unchanged.clone();
        changed[key] = value;
        assert!(!chat.unchanged(&changed, false), "must refresh {key}");
    }
}
#[test]
fn an_empty_chat_can_skip_identical_latest_polls_without_missing_its_first_message() {
    let mut chat = Chat::default();
    let empty = page(json!([]), json!([]), 0);
    assert!(!chat.unchanged(&empty, false));
    chat.merge(empty.clone(), false).unwrap();
    assert!(chat.unchanged(&empty, false));
    let first = page(
        json!([{"id":1,"task_id":"first"}]),
        json!([{"id":"first","status":"queued"}]),
        1,
    );
    assert!(!chat.unchanged(&first, false));
}
#[test]
fn descendants_and_group_queue_are_scoped_to_the_selected_conversation() {
    let chat = chat_with(
        json!([]),
        json!([
            {"id":"other-tab","bot_id":"b","thread":"elsewhere","status":"running"},
            {"id":"descendants","bot_id":"b","status":"waiting_action","active_descendants":2},
            {"id":"group-queued","bot_id":"member","room":"r","status":"queued"}
        ]),
        0,
    );
    assert_eq!(
        chat.replying_task("b", None, false).unwrap()["id"],
        "descendants"
    );
    assert_eq!(
        chat.replying_task("b", Some("elsewhere"), false).unwrap()["id"],
        "other-tab"
    );
    assert!(chat.replying_task("b", Some("empty"), false).is_none());
    assert_eq!(
        chat.replying_task("r", None, true).unwrap()["id"],
        "group-queued"
    );
    assert!(chat.replying_task("r", None, false).is_none());
    assert!(chat.prepare("b", None, false).running);
    // One thinking row per replying task, named by the member that runs it.
    assert_eq!(
        chat.thinking_entries("r", None, true),
        vec![json!({"id":"group-queued","bot_id":"member","step":null,"plan":[]})]
    );
    assert!(chat.prepare("b", Some("empty"), false).thinking.is_empty());
}
#[test]
fn a_turn_waiting_for_a_sandbox_shows_how_many_are_ahead_until_it_starts() {
    let queued = |id, ahead: u64| json!({"id":id,"task_id":"t","kind":"task_event","event":{"kind":"queued","data":{"ahead":ahead}}});
    let tasks = json!([{"id":"t","bot_id":"b","status":"queued"}]);
    // A message waiting behind the running turn has no place in the sandbox line yet.
    let saved = json!({"id":1,"task_id":"t","kind":"task_event","event":{"kind":"queued","data":{"message":"Bot message saved"}}});
    let mut chat = chat_with(json!([saved]), tasks.clone(), 1);
    assert!(chat.replying_task("b", None, false).is_none());
    merge_page(&mut chat, json!([queued(2, 3), queued(3, 1)]), tasks, 3);
    assert_eq!(chat.prepare("b", None, false).thinking[0].2, "queued:1");
    let running =
        json!({"id":4,"task_id":"t","kind":"task_event","event":{"kind":"running","data":{}}});
    merge_page(
        &mut chat,
        json!([running]),
        json!([{"id":"t","bot_id":"b","status":"running"}]),
        4,
    );
    assert_eq!(chat.prepare("b", None, false).thinking[0].2, "");
}
#[test]
fn the_running_checklist_redacts_titles_in_the_chat_snapshot() {
    let mut chat = Chat::default();
    let mut initial = page(
        json!([
            {"id":1,"task_id":"t","kind":"user_message","content":"Check the connection"},
            {"id":2,"task_id":"t","kind":"task_event","event":{"kind":"output","data":{"type":"item.updated","item":{"type":"todo_list","items":[
                {"text":"Check synthetic-action-value and token=synthetic-inline-value","status":"in_progress"},
                {"text":"Summarize","completed":false}
            ]}}}}
        ]),
        json!([{"id":"t","bot_id":"b","status":"running"}]),
        2,
    );
    initial["actions"] = json!([{"id":"fixture","request":{"api_key":"synthetic-action-value"}}]);
    chat.merge(initial, false).unwrap();
    assert_eq!(
        chat.thinking_entries("b", None, false)[0]["plan"],
        json!([
            [
                "Check [redacted] and token=[redacted]",
                "in_progress",
                0,
                []
            ],
            ["Summarize", "pending", 0, []]
        ])
    );
}
#[test]
fn navigation_never_restores_another_primary_or_shared_appearance() {
    let mut prefs = Preferences::default();
    let scope = genmubot_client_core::PreferenceScope {
        owner: "me".into(),
        primary: "mac".into(),
    };
    prefs
        .save_snapshot(
            &scope,
            &json!({"selected":"bot","drafts":{"bot":"unsent"},"glassMode":"clay"}),
        )
        .unwrap();
    let restored = prefs.navigation(&scope);
    assert_eq!(restored["selected"], "bot");
    assert_eq!(restored["drafts"]["bot"], "unsent");
    assert!(restored["glassMode"].is_null());
    assert_eq!(
        prefs.navigation(&genmubot_client_core::PreferenceScope {
            owner: "me".into(),
            primary: "other".into()
        }),
        json!({})
    );
}
#[test]
fn restored_navigation_keeps_valid_tabs_and_explicit_clear_but_trial_uses_the_test_bot() {
    let bots = json!({"bots":[{"id":"main"},{"id":"other"}]});
    let nav = json!({"selected":"other","threadOf":{"other":"thread-1"}});
    assert_eq!(
        restored_navigation(&nav, &bots, "main", true),
        (Some("other".into()), Some("thread-1".into()))
    );
    assert_eq!(
        restored_navigation(&json!({"selectionCleared":true}), &bots, "main", true),
        (None, None)
    );
    assert_eq!(
        restored_navigation(&nav, &bots, "main", false),
        (Some("main".into()), None)
    );
    assert_eq!(
        restored_navigation(&json!({"selected":"deleted"}), &bots, "main", true),
        (Some("main".into()), None)
    );
}
#[test]
fn restored_navigation_skips_help_even_when_it_was_the_only_bot() {
    let saved = json!({"selected":"helper","threadOf":{"helper":"old","main":"work"}});
    let mut bots = json!({"bots":[{"id":"helper","special":"cat"}]});
    for main in ["", "helper"] {
        assert_eq!(restored_navigation(&saved, &bots, main, true), (None, None));
    }
    bots["bots"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"main"}));
    assert_eq!(
        restored_navigation(&saved, &bots, "", true),
        (Some("main".into()), Some("work".into()))
    );
}

#[test]
fn read_backoff_is_bounded_and_running_polls_stay_fast() {
    assert_eq!(backoff(350, 0), Duration::from_millis(350));
    assert_eq!(backoff(1300, 1), Duration::from_millis(2600));
    assert_eq!(backoff(2500, 100), Duration::from_secs(30));
}

#[test]
fn provider_loading_does_not_wait_for_computers_or_sync_nodes() {
    for path in [
        "/computers",
        crate::view::panels::providers::TEAM_SYNC_NODES,
    ] {
        assert!(async_panel_read(path), "{path}");
        assert!(!plain_read(path), "{path}");
    }
}

#[test]
fn bot_catalogues_use_the_session_bound_background_reader() {
    for path in ["/skills", "/skills?bot=bot-1", "/team/templates"] {
        assert!(async_panel_read(path));
        assert!(!plain_read(path));
    }
}

#[test]
fn a_bots_own_pages_are_plain_reads() {
    assert!(plain_read("/memory/history?scope=shared"));
    assert!(plain_read("/bots/bot-1/bookmarks"));
    assert!(plain_read("/bots/bot-1/recent-cards"));
    assert!(!plain_read("/bots/bot-1/other/recent-cards"));
}
