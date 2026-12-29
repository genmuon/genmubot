use super::*;
const DAY: &str = "2026-11-01T08:00:00.000Z";
fn fixture() -> (tempfile::TempDir, Usage) {
    let dir = tempfile::tempdir().unwrap();
    let sources = vec![
        ("claude", dir.path().join("claude")),
        ("codex", dir.path().join("codex")),
    ];
    std::fs::create_dir_all(dir.path().join("claude/project/agents")).unwrap();
    std::fs::create_dir_all(dir.path().join("codex/2026/moved")).unwrap();
    let usage = Usage::new(
        dir.path().join("usage.sqlite3"),
        sources,
        Default::default(),
    );
    (dir, usage)
}
fn calls(usage: &Usage) -> (i64, i64) {
    usage
        .open()
        .unwrap()
        .query_row(
            "SELECT COUNT(*),COALESCE(SUM(output),0) FROM calls",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}
fn assistant(id: &str, model: &str, output: i64) -> String {
    let usage = json!({"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":30,"output_tokens":output});
    json!({"type":"assistant","timestamp":DAY,"requestId":"r","message":{"id":id,"model":model,"usage":usage}})
        .to_string()
        + "\n"
}
fn count(at: &str, last: (i64, i64, i64), total: (i64, i64, i64)) -> String {
    let usage = |(input, cached, output): (i64, i64, i64)| json!({"input_tokens":input,"cached_input_tokens":cached,"output_tokens":output,"reasoning_output_tokens":0,"total_tokens":input+output});
    json!({"timestamp":at,"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":usage(last),"total_token_usage":usage(total)}}}).to_string() + "\n"
}
fn line(value: Value) -> String {
    value.to_string() + "\n"
}

#[cfg(target_os = "linux")]
#[test]
fn member_usage_counts_worker_and_old_transcripts_and_ignores_linked_paths() {
    use std::{fs, os::unix::fs::symlink};

    let (dir, usage) = fixture();
    let root = dir.path().canonicalize().unwrap();
    let worker = root.join("worker");
    let project = worker.join(".claude/projects/team");
    let sessions = worker.join(".codex/sessions/2026");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        root.join("claude/project/old.jsonl"),
        assistant("old-member", "claude", 5),
    )
    .unwrap();
    fs::write(
        project.join("new.jsonl"),
        assistant("worker-member", "claude", 7),
    )
    .unwrap();
    let codex = line(json!({"timestamp":DAY,"type":"session_meta","payload":{"id":"worker"}}))
        + &line(json!({"timestamp":DAY,"type":"turn_context","payload":{"model":"codex"}}))
        + &count(DAY, (10, 0, 8), (10, 0, 8));
    fs::write(sessions.join("new.jsonl"), codex).unwrap();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(
        outside.join("ignored.jsonl"),
        assistant("outside", "claude", 99),
    )
    .unwrap();
    symlink(&outside, project.join("linked-dir")).unwrap();
    symlink(outside.join("ignored.jsonl"), project.join("linked.jsonl")).unwrap();

    let usage = usage.with_worker_home(&worker, None);
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (3, 20));
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (3, 20));
}

#[cfg(target_os = "linux")]
#[test]
fn member_opencode_read_preserves_current_wal_tokens_and_deduplicates() {
    let (dir, usage) = fixture();
    let worker = dir.path().join("worker");
    let path = worker_opencode_path(&worker);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source = Connection::open(&path).unwrap();
    source.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE session_message(id TEXT PRIMARY KEY,type TEXT,time_updated INTEGER,data TEXT);"
    ).unwrap();
    let data = json!({"time":{"created":1_793_458_583_806_i64},"model":{"id":"open-code"},"tokens":{"input":2,"output":9,"reasoning":3}});
    source
        .execute(
            "INSERT INTO session_message VALUES('run','assistant',7,?1)",
            [data.to_string()],
        )
        .unwrap();
    assert!(path.with_file_name("opencode.db-wal").is_file());

    let mut bytes = Vec::new();
    write_worker_opencode(&path, 0, &mut bytes).unwrap();
    let mut tracked = usage.open().unwrap();
    store_worker_opencode(&mut tracked, &path, 0, &bytes).unwrap();
    assert_eq!(calls(&usage), (1, 12));
    store_worker_opencode(&mut tracked, &path, 7, &bytes).unwrap();
    assert_eq!(calls(&usage), (1, 12));
}

#[test]
fn a_members_opencode_replies_are_paid_by_the_company_key() {
    let (dir, usage) = fixture();
    let path = dir.path().join("opencode.db");
    let data = json!({"time":{"created":1_793_458_583_806_i64},"model":{"id":"m"},"tokens":{"input":2,"output":9}});
    let row = json!(["run", 7, data.to_string()]).to_string();
    store_worker_opencode(&mut usage.open().unwrap(), &path, 0, row.as_bytes()).unwrap();
    let report = usage.report(0, 0).unwrap();
    assert_eq!(report["api"]["tokens"], 11);
    assert_eq!(report["vendors"][0]["vendor"], providers::OPENCODE_CONSOLE);
}

#[test]
fn a_line_too_long_to_read_hides_no_other_call() {
    let (dir, usage) = fixture();
    let path = dir.path().join("claude/project/member.jsonl");
    let long = |n: usize| line(json!({"type":"user","text":"x".repeat(n)}));
    let edge = assistant("edge", "m", 4);
    let limit = edge.len() as u64 - 1;
    let read = |text: &str| {
        std::fs::write(&path, text).unwrap();
        let file = File::open(&path).unwrap();
        read_transcript(
            &mut usage.open().unwrap(),
            "claude",
            &path,
            file,
            Some(limit),
        )
        .unwrap();
        calls(&usage)
    };
    let mut text = assistant("a", "m", 1) + &long(5000) + &edge + &assistant("b", "m", 2);
    assert_eq!(read(&text), (2, 3));
    // Met halfway through being written, it still hides only itself.
    let half = long(5000);
    text += &half[..3000];
    assert_eq!(read(&text), (2, 3));
    text += &half[3000..];
    text += &assistant("c", "m", 8);
    assert_eq!(read(&text), (3, 11));
}

#[tokio::test]
async fn reading_the_price_list_leaves_the_runtime_free() {
    let (_dir, usage) = fixture();
    let usage = Arc::new(usage);
    usage
        .open()
        .unwrap()
        .execute(
            "INSERT INTO meta VALUES('prices',?1,'{}')",
            [crate::time_util::now()],
        )
        .unwrap();
    let (held, wait) = std::sync::mpsc::channel();
    let (let_go, asked) = std::sync::mpsc::channel::<()>();
    let owner = usage.clone();
    let holder = std::thread::spawn(move || {
        let _pause = owner.try_pause_for_restore().unwrap();
        held.send(()).unwrap();
        asked.recv_timeout(Duration::from_secs(5)).is_ok()
    });
    wait.recv().unwrap();
    let (prices, ()) = tokio::join!(usage.update_prices(), async {
        let _ = let_go.send(());
    });
    prices.unwrap();
    assert!(holder.join().unwrap(), "the database wait held the runtime");
}

#[test]
fn a_new_database_opens_from_many_threads_at_once() {
    let (_dir, usage) = fixture();
    let usage = Arc::new(usage);
    let opens: Vec<_> = (0..8)
        .map(|_| {
            let usage = usage.clone();
            std::thread::spawn(move || usage.open().is_ok())
        })
        .collect();
    assert!(opens.into_iter().all(|open| open.join().unwrap()));
}

#[test]
fn the_desktop_counts_this_computers_history_and_its_own_runs_once_each() {
    let profile = FsPath::new("/Users/me/.genmubot-rune");
    let account = FsPath::new("/Users/me");
    let own = || (profile.join(".claude"), profile.join(".codex"));
    let both = sources(own().0, own().1, Some(account));
    assert_eq!(both.len(), 6);
    assert!(both.contains(&("claude", account.join(".claude/projects"))));
    assert!(both.contains(&("codex", account.join(".codex/archived_sessions"))));
    assert!(both.contains(&("codex", profile.join(".codex/sessions"))));
    // A server whose HOME is the account's reads each folder once.
    assert_eq!(
        sources(
            account.join(".claude"),
            account.join(".codex"),
            Some(account)
        )
        .len(),
        3
    );
    assert_eq!(sources(own().0, own().1, None).len(), 3);
}

#[test]
fn times_match_sqlite() {
    let c = Connection::open_in_memory().unwrap();
    for text in [
        "2026-11-01T08:45:38Z",
        "2024-02-29T23:59:59Z",
        "1999-03-01T00:00:00Z",
    ] {
        let seconds: i64 = c
            .query_row("SELECT CAST(strftime('%s',?1) AS INTEGER)", [text], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(millis(text), Some(seconds * 1000));
    }
    assert_eq!(millis("1970-01-02T00:00:01.250Z"), Some(86_401_250));
    assert_eq!(millis("1970-01-02T00:00:01.2Z"), Some(86_401_200));
    assert_eq!(millis("1970-01-02T00:00:01.25+00:00"), Some(86_401_250));
    assert_eq!(millis("2026-11-01T08:45:38+08:00"), None);
}

#[test]
fn claude_counts_each_request_once_and_resumes_after_the_last_full_line() {
    let (dir, usage) = fixture();
    let file = dir.path().join("claude/project/a.jsonl");
    let first = assistant("m1", "claude-opus-5-5", 7);
    let synthetic = assistant("m2", SYNTHETIC, 9);
    let advisor = line(
        json!({"type":"assistant","timestamp":DAY,"requestId":"r2","message":{"id":"m3","model":"claude-opus-5-5","usage":{"input_tokens":1,"output_tokens":1,"speed":"fast","iterations":[{"type":"message","model":"x"},{"type":"advisor_message","model":"claude-fable-5-1","input_tokens":5,"output_tokens":3}]}}}),
    );
    let partial = assistant("m4", "claude-opus-5-5", 100);
    let (head, tail) = partial.split_at(40);
    std::fs::write(
        &file,
        format!("{first}{first}{synthetic}{advisor}not json\n{head}"),
    )
    .unwrap();
    // The same request copied into a subagent file stays one request.
    std::fs::write(dir.path().join("claude/project/agents/b.jsonl"), &first).unwrap();
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (3, 11));
    let c = usage.open().unwrap();
    let speed: String = c
        .query_row(
            "SELECT speed FROM calls WHERE model='claude-fable-5-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(speed, "fast");
    let mut more = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    std::io::Write::write_all(&mut more, tail.as_bytes()).unwrap();
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (4, 111));
    // Nothing new: the file is skipped without reading it again.
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (4, 111));
}

#[test]
fn codex_bills_requests_once_across_replays_forks_and_moved_files() {
    let (dir, usage) = fixture();
    let session = [
        line(json!({"timestamp":DAY,"type":"session_meta","payload":{"id":"s1"}})),
        line(json!({"timestamp":DAY,"type":"turn_context","payload":{"model":"gpt-6.1-sol"}})),
        line(json!({"timestamp":DAY,"type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":"priority"}}})),
        count("2026-11-01T08:00:01.000Z", (100, 40, 10), (100, 40, 10)),
        // The same counters again, as Codex re-emits them.
        count("2026-11-01T08:00:02.000Z", (100, 40, 10), (100, 40, 10)),
        // Context-size marker, not a request.
        count("2026-11-01T08:00:03.000Z", (0, 0, 0), (100, 40, 10)),
        count("2026-11-01T08:00:04.000Z", (50, 0, 5), (150, 40, 15)),
        // A counter jump that does not match the request is not billed.
        count("2026-11-01T08:00:05.000Z", (1, 0, 1), (900, 40, 90)),
        line(json!({"timestamp":"2026-11-01T08:00:06.000Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex","primary":{"used_percent":44.0,"window_minutes":10080,"resets_at":4_000_000_000_i64}}}})),
        line(json!({"timestamp":"2026-09-01T08:00:06.000Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"old","primary":{"used_percent":1.0,"window_minutes":300,"resets_at":1_000_000_000}}}})),
    ]
    .concat();
    std::fs::write(dir.path().join("codex/2026/rollout-a.jsonl"), &session).unwrap();
    std::fs::write(
        dir.path().join("codex/2026/moved/rollout-a.jsonl"),
        &session,
    )
    .unwrap();
    let fork = [
        line(json!({"timestamp":DAY,"type":"session_meta","payload":{"id":"s2","forked_from_id":"s1"}})),
        line(json!({"timestamp":DAY,"type":"turn_context","payload":{"model":"gpt-6.1-sol"}})),
        count("2026-11-01T08:00:00.010Z", (100, 40, 10), (100, 40, 10)),
        count("2026-11-01T08:00:09.000Z", (30, 0, 2), (130, 40, 12)),
    ]
    .concat();
    std::fs::write(dir.path().join("codex/2026/rollout-b.jsonl"), fork).unwrap();
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (3, 17));
    let report = usage.report(0, 0).unwrap();
    // Uncached input: the cached share of a Codex request is not counted twice.
    assert_eq!(report["totals"]["input"], 60 + 50 + 30);
    assert_eq!(report["totals"]["cached"], 40);
    // Asked by a primary that took the earlier calls over: none of them.
    let later = usage.report(0, i64::MAX).unwrap();
    assert!(
        later["totals"]["input"].as_i64().unwrap_or(0) == 0,
        "{later}"
    );
}

#[test]
fn catalog_skips_non_numeric_and_non_object_metadata() {
    let raw = br#"{
        "metadata":[{},true],"version":2,
        "a":{"max_input_tokens":1.5,"max_tokens":42,"input_cost_per_token":{}},
        "b":{"max_input_tokens":-1,"max_tokens":"12","provider_specific_entry":true,
            "input_cost_per_token":0.1,"output_cost_per_token":0.2},
        "c":{"provider_specific_entry":{"fast":[1]},"input_cost_per_token":0,"output_cost_per_token":0},
        "d":{"provider_specific_entry":{"fast":2,"fast":null},"input_cost_per_token":1,"output_cost_per_token":1}
    }"#;
    let (prices, windows) = parse_price_catalog(raw).unwrap();
    assert_eq!(windows, HashMap::from([("a".into(), 42)]));
    assert_eq!(prices.len(), 3);
    assert!(prices["d"].fast.is_none());
    assert!(prices["b"].fast.is_none() && prices["c"].fast.is_none());
}

#[test]
fn costs_use_each_models_tier_and_unknown_models_stay_unpriced() {
    let (dir, usage) = fixture();
    std::fs::write(
        dir.path().join("codex/2026/rollout.jsonl"),
        [
            line(json!({"timestamp":DAY,"type":"session_meta","payload":{"id":"s"}})),
            line(json!({"timestamp":DAY,"type":"turn_context","payload":{"model":"gpt-x"}})),
            line(json!({"timestamp":DAY,"type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"service_tier":"priority"}}})),
            count(DAY, (1000, 400, 100), (1000, 400, 100)),
        ]
        .concat(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("claude/project/a.jsonl"),
        assistant("m1", "claude-opus-5-5[1m]", 100) + &assistant("m2", "mystery", 100),
    )
    .unwrap();
    let table = parse_prices(&json!({
        "gpt-x": {"input_cost_per_token":0.001,"output_cost_per_token":0.01,"cache_read_input_token_cost":0.0001,"input_cost_per_token_priority":0.002,"output_cost_per_token_priority":0.02},
        "claude-opus-5-5": {"input_cost_per_token":0.001,"output_cost_per_token":0.01,"cache_read_input_token_cost":0.0001,"cache_creation_input_token_cost":0.002,"provider_specific_entry":{"fast":2}},
        "image-only": {"output_cost_per_token":1.0},
    }));
    assert_eq!(table.len(), 2);
    usage.scan().unwrap();
    usage
        .open()
        .unwrap()
        .execute(
            "INSERT INTO meta VALUES('prices',1,?1)",
            [json!(table).to_string()],
        )
        .unwrap();
    let report = usage.report(0, 0).unwrap();
    let cost_of = |model: &str| {
        report["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["model"] == model)
            .unwrap()["cost"]
            .clone()
    };
    // 600 uncached + 400 cached + 100 output at the priority tier, whose cache rate doubles too.
    let codex = cost_of("gpt-x").as_f64().unwrap();
    assert!((codex - (600.0 * 0.002 + 400.0 * 0.0002 + 100.0 * 0.02)).abs() < 1e-9);
    let claude = cost_of("claude-opus-5-5[1m]").as_f64().unwrap();
    assert!((claude - (10.0 * 0.001 + 20.0 * 0.0001 + 30.0 * 0.002 + 100.0 * 0.01)).abs() < 1e-9);
    assert_eq!(cost_of("mystery"), Value::Null);
    assert_eq!(report["priced"], true);
    assert!((report["totals"]["cost"].as_f64().unwrap() - codex - claude).abs() < 1e-9);
    // The totals split the cost by kind of token, and the cache saved its reads' input price.
    let costs = &report["totals"]["costs"];
    let by_kind: f64 = ["input", "cache_read", "cache_write", "output"]
        .iter()
        .map(|kind| costs[kind].as_f64().unwrap())
        .sum();
    assert!((by_kind - codex - claude).abs() < 1e-9);
    assert!((costs["output"].as_f64().unwrap() - (100.0 * 0.02 + 100.0 * 0.01)).abs() < 1e-9);
    let saved = 400.0 * (0.002 - 0.0002) + 20.0 * (0.001 - 0.0001);
    assert!((report["totals"]["saved"].as_f64().unwrap() - saved).abs() < 1e-9);
    assert_eq!(report["totals"]["requests"], 3);
    assert_eq!(report["daily"].as_array().unwrap().len(), 2);
}

#[test]
fn vendor_models_priced_only_under_a_provider_prefix_get_a_price() {
    // The prefix the retry tries: the preset's own id, except for these two.
    fn provider(vendor: &str) -> &str {
        match vendor {
            "zhipu" => "zai",
            "ark" => "volcengine",
            vendor => vendor,
        }
    }
    let presets: Vec<&str> = providers::presets()
        .map(|(id, _)| id)
        .chain([providers::OLLAMA, providers::LMSTUDIO])
        .collect();
    let tally = Tally {
        requests: 1,
        input: 1,
        cached: 0,
        write: 0,
        output: 0,
        cost: None,
    };
    let usd = |prices: &Value, model: &str, vendor: Option<&str>| {
        cost_for_vendor(&parse_prices(prices), &tally, model, "", vendor).map(|c| c.total())
    };
    let rate = |usd: f64| json!({"input_cost_per_token": usd, "output_cost_per_token": usd});
    // GLM on Z.ai's key, which LiteLLM lists only as `zai/glm-5.1`.
    let zai = json!({"zai/glm-5.1": rate(2.0)});
    assert_eq!(usd(&zai, "glm-5.1", Some("zhipu")), Some(2.0));
    assert_eq!(usd(&zai, "glm-5.1", None), None);
    // Every preset and no vendor, against each provider's key alone and beside the bare name.
    for (model, listed) in [
        ("glm-5.1", "glm-5.1"),
        (" GLM-5.1[1m]", "glm-5.1"),
        ("moonshotai/kimi-k2", "moonshotai/kimi-k2"),
    ] {
        for vendor in presets.iter().copied().map(Some).chain([None]) {
            let local = vendor.is_some_and(providers::is_local_vendor);
            for prefix in presets.iter().copied().map(provider) {
                let case = format!("{model} on {vendor:?} listed under {prefix}/");
                let mut prices = json!({});
                prices[format!("{prefix}/{listed}")] = rate(2.0);
                let own = vendor.is_some_and(|vendor| provider(vendor) == prefix);
                let only_prefixed = if local { Some(0.0) } else { own.then_some(2.0) };
                assert_eq!(usd(&prices, model, vendor), only_prefixed, "{case}");
                prices[listed] = rate(3.0);
                let bare = Some(if local { 0.0 } else { 3.0 });
                assert_eq!(usd(&prices, model, vendor), bare, "{case} and bare");
            }
        }
    }
}

#[test]
fn opencode_replies_count_once_and_take_their_finished_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("opencode/opencode.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let source = Connection::open(&db).unwrap();
    source
        .execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,seq INTEGER,time_created INTEGER,time_updated INTEGER,data TEXT);",
        )
        .unwrap();
    let reply = |id: &str, updated: i64, output: i64| {
        let data = json!({"time":{"created":1_793_458_583_806_i64},"model":{"id":"flint-40b-free","providerID":"opencode"},
            "tokens":{"input":100,"output":output,"reasoning":5,"cache":{"read":1000,"write":0}}});
        source
            .execute(
                "INSERT OR REPLACE INTO session_message VALUES(?1,'s','assistant',0,1,?2,?3)",
                params![id, updated, data.to_string()],
            )
            .unwrap();
    };
    reply("a", 10, 0);
    source
        .execute(
            "INSERT INTO session_message VALUES('u','s','user',0,1,11,'{}')",
            [],
        )
        .unwrap();
    let usage = Usage::new(
        dir.path().join("usage.sqlite3"),
        vec![("opencode", db.clone())],
        Default::default(),
    );
    usage.scan().unwrap();
    // Still running: reasoning so far is all it has, and the user's message is no call.
    assert_eq!(calls(&usage), (1, 5));
    reply("a", 20, 40);
    reply("b", 21, 2);
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (2, 45 + 7));
    // Nothing new: nothing changes.
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (2, 52));
    // A reply written in the same millisecond as the last one read still counts.
    reply("c", 21, 3);
    usage.scan().unwrap();
    assert_eq!(calls(&usage), (3, 60));
    let report = usage.report(0, 0).unwrap();
    assert_eq!(report["models"][0]["provider"], "opencode");
    assert_eq!(report["totals"]["cached"], 3000);
}

#[test]
fn opencode_is_read_from_this_account_and_the_computers_home() {
    let profile = FsPath::new("/Users/me/.genmubot-rune");
    let account = FsPath::new("/Users/me");
    if std::env::var_os("XDG_DATA_HOME").is_some() {
        return;
    }
    let found = opencode_sources(profile, Some(account));
    assert!(found.contains(&(
        "opencode",
        profile.join(".local/share/opencode/opencode.db")
    )));
    assert!(found.contains(&(
        "opencode",
        account.join(".local/share/opencode/opencode.db")
    )));
}

#[test]
fn calls_on_a_vendors_key_are_counted_and_reported_apart() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("claude/p")).unwrap();
    std::fs::create_dir_all(dir.path().join("codex")).unwrap();
    let usage = Usage::new(
        dir.path().join("usage.sqlite3"),
        vec![
            ("claude", dir.path().join("claude")),
            // As `Usage::local` and a member's sandbox name them.
            (CLAUDE_API, dir.path().join("vendor-claude")),
            (CLAUDE_API, dir.path().join("home/.vendor-claude")),
            ("codex", dir.path().join("codex")),
        ],
        Default::default(),
    );
    std::fs::write(
        dir.path().join("claude/p/a.jsonl"),
        assistant("plan", "claude", 5),
    )
    .unwrap();
    // Each vendor's Claude runs keep their own profile: its folder says whose key it was, on any
    // computer and for calls no task records.
    let write = |path: &str, lines: String| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, lines).unwrap();
    };
    let early = assistant("m-early", "deepseek-v4", 7);
    write(
        "vendor-claude/deepseek/projects/p/b.jsonl",
        early.clone() + &assistant("m-second", "deepseek-v4", 6),
    );
    // A subagent's copy of a request stays one request.
    write("vendor-claude/deepseek/projects/p/s/agents/x.jsonl", early);
    write(
        "vendor-claude/relay-1/projects/p/c.jsonl",
        assistant("m-late", "kimi-k3", 2),
    );
    write(
        "home/.vendor-claude/v1/projects/p/d.jsonl",
        assistant("paid-win", "kimi-k3", 11),
    );
    // The folder every vendor once shared does not say whose.
    write(
        "vendor-claude/projects/p/old.jsonl",
        assistant("m-old", "glm-9", 4),
    );
    let session = |id: &str, provider: &str| {
        line(
            json!({"timestamp":DAY,"type":"session_meta","payload":{"id":id,"model_provider":provider}}),
        ) + &line(json!({"timestamp":DAY,"type":"turn_context","payload":{"model":"gpt"}}))
            + &count(DAY, (10, 0, 3), (10, 0, 3))
    };
    std::fs::write(dir.path().join("codex/own.jsonl"), session("own", "openai")).unwrap();
    // Genmubot's name for a vendor in Codex's settings, and one the owner's own settings name.
    std::fs::write(
        dir.path().join("codex/key.jsonl"),
        session("key", "genmu_own_proxy"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("codex/other.jsonl"),
        session("other", "vendor-x"),
    )
    .unwrap();
    usage.scan().unwrap();
    let table = parse_prices(&json!({
        "deepseek-v4": {"input_cost_per_token":0.001,"output_cost_per_token":0.01},
        "gpt": {"input_cost_per_token":0.001,"output_cost_per_token":0.01},
    }));
    usage
        .open()
        .unwrap()
        .execute(
            "INSERT INTO meta VALUES('prices',1,?1)",
            [json!(table).to_string()],
        )
        .unwrap();
    let mut report = usage.report(0, 0).unwrap();
    assert_eq!(report["totals"]["requests"], 9);
    assert_eq!(report["api"]["requests"], 7);
    assert_eq!(report["api"]["output"], 7 + 6 + 2 + 11 + 4 + 3 + 3);
    let vendors = report["vendors"].as_array().unwrap().clone();
    let of = |id: &str| vendors.iter().find(|row| row["vendor"] == id).unwrap();
    assert_eq!(of("deepseek")["requests"], 2);
    assert_eq!(of("deepseek")["output"], 7 + 6);
    assert_eq!(of("deepseek")["unpriced"], 0);
    // A model the price list does not have is still counted, with no cost made up for it.
    assert_eq!(
        (&of("relay-1")["tokens"], &of("relay-1")["cost"]),
        (&json!(62), &Value::Null)
    );
    assert_eq!(of("relay-1")["unpriced"], 62);
    assert_eq!(of("v1")["output"], 11);
    assert_eq!(of("own-proxy")["requests"], 1);
    // Nothing says whose: counted under no vendor, and its priced part says what it leaves out.
    assert_eq!(of("")["requests"], 2);
    assert_eq!(of("")["unpriced"], 64);
    assert!(of("")["cost"].as_f64().unwrap() > 0.0);
    let tokens: i64 = vendors
        .iter()
        .map(|row| row["tokens"].as_i64().unwrap())
        .sum();
    assert_eq!(report["api"]["tokens"].as_i64(), Some(tokens));
    assert_eq!(vendors.len(), 5);
    let models = report["models"].as_array().unwrap().clone();
    let late = models
        .iter()
        .find(|row| row["vendor"] == "relay-1")
        .unwrap();
    assert_eq!(
        (&late["model"], &late["api"], &late["cost"]),
        (&json!("kimi-k3"), &json!(true), &Value::Null)
    );
    assert_eq!(
        models.iter().filter(|row| row["vendor"].is_null()).count(),
        2
    );
    // Named as this workbench's settings name them, or as the preset is called; a vendor it no
    // longer has is left without a name.
    let settings = Connection::open_in_memory().unwrap();
    settings
        .execute_batch(
            "CREATE TABLE model_vendors(id TEXT PRIMARY KEY,name TEXT NOT NULL);
             INSERT INTO model_vendors VALUES('relay-1','My relay');",
        )
        .unwrap();
    name_vendors(&settings, &mut report);
    let name = |id: &str| {
        let rows = report["vendors"].as_array().unwrap();
        rows.iter().find(|row| row["vendor"] == id).unwrap()["name"].clone()
    };
    assert_eq!(name("relay-1"), "My relay");
    assert_eq!(name("deepseek"), "DeepSeek");
    assert_eq!((name("v1"), name("")), (Value::Null, Value::Null));
    // Another computer's report adds into the same vendors.
    let there = report.clone();
    merge(&mut report, &there);
    let rows = report["vendors"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    let relay = rows.iter().find(|row| row["vendor"] == "relay-1").unwrap();
    assert_eq!(
        (&relay["requests"], &relay["unpriced"], &relay["name"]),
        (&json!(2), &json!(124), &json!("My relay"))
    );
    assert_eq!(report["models"].as_array().unwrap().len(), models.len());
}

#[test]
fn merge_multi_year_daily_usage() {
    let mut daily = Vec::new();
    for day in 0..1095 {
        let date = format!(
            "{:04}-{:02}-{:02}",
            2023 + day / 336,
            1 + day / 28 % 12,
            1 + day % 28
        );
        for provider in ["claude", "codex", "gemini", "opencode"] {
            daily.push(
                json!({"day": date,"provider":provider,"tokens":30,"input":10,"output":20,
                "cached":0,"cache_write":0,"requests":1,"cost":0.25}),
            );
        }
    }
    let remote =
        json!({"daily": daily, "models":[], "vendors":[], "per_bot":[], "totals":{}, "api":{}});
    let mut local = remote.clone();
    let start = std::time::Instant::now();
    merge(&mut local, &remote);
    eprintln!("merge 4380 matching daily rows: {:?}", start.elapsed());
    let rows = local["daily"].as_array().unwrap();
    assert_eq!(rows.len(), 4380);
    assert!(rows
        .iter()
        .all(|row| row["requests"] == 2 && row["tokens"] == 60 && row["cost"] == 0.5));
    assert_eq!(rows[0]["provider"], "claude");
    assert_eq!(rows[3]["provider"], "opencode");
}

#[test]
fn another_computers_usage_adds_into_the_same_days_and_models() {
    let mut here = json!({
        "scanning": false,
        "totals": {"requests":1,"input":10,"cached":0,"cache_write":0,"output":5,"tokens":15,"cost":0.5,"costs":{"input":0.25,"output":0.25},"saved":0.0},
        "api": {"requests":0,"input":0,"cached":0,"cache_write":0,"output":0,"tokens":0,"cost":null},
        "daily": [{"day":"2026-11-26","provider":"claude","tokens":15,"cost":0.5}],
        "models": [{"provider":"claude","model":"opus","api":false,"tokens":15,"cost":0.5}],
    });
    let there = json!({
        "scanning": true,
        "totals": {"requests":2,"input":20,"cached":0,"cache_write":0,"output":10,"tokens":30,"cost":1.0,"costs":{"input":0.5,"output":0.5}},
        "api": {"requests":0,"input":0,"cached":0,"cache_write":0,"output":0,"tokens":0,"cost":null},
        "daily": [
            {"day":"2026-11-26","provider":"claude","tokens":20,"cost":0.75},
            {"day":"2026-11-25","provider":"codex","tokens":10,"cost":0.25},
        ],
        "models": [
            {"provider":"claude","model":"opus","api":false,"tokens":20,"cost":0.75},
            {"provider":"codex","model":"gpt","api":false,"tokens":10,"cost":0.25},
        ],
    });
    merge(&mut here, &there);
    assert_eq!(here["totals"]["tokens"], 45);
    assert_eq!(here["totals"]["cost"], 1.5);
    assert_eq!(here["totals"]["costs"]["input"], 0.75);
    assert_eq!(here["api"]["cost"], Value::Null);
    // Its scan is its own: a kept report that says so would keep this page reading for a minute.
    assert_eq!(here["scanning"], false);
    let days = here["daily"].as_array().unwrap();
    assert_eq!(days.len(), 2);
    assert_eq!(days[0]["day"], "2026-11-25");
    assert_eq!(days[1]["tokens"], 35);
    let models = here["models"].as_array().unwrap();
    assert_eq!(
        (models[0]["model"].as_str(), models[0]["cost"].as_f64()),
        (Some("opus"), Some(1.25))
    );
    assert_eq!(models[1]["model"], "gpt");
}

#[test]
fn only_the_earlier_primaries_calls_are_left_out() {
    let data = tempfile::tempdir().unwrap();
    assert!(cut_off(data.path()).is_empty());
    std::fs::write(data.path().join(PRIMARY_SINCE), r#"{"mac-a":5}"#).unwrap();
    assert_eq!(cut_off(data.path()), HashMap::from([("mac-a".into(), 5)]));
}

#[tokio::test]
async fn report_budget_and_export_share_the_same_pricing_and_keep_the_month() {
    let (dir, usage) = fixture();
    *usage.scanned.lock().unwrap() = Some(Instant::now());
    seed_run_prices(&usage);
    let now = crate::time_util::now() * 1000;
    // An engine without a price can still report a model that has a catalog entry.
    usage
        .open()
        .unwrap()
        .execute(
            "INSERT INTO calls VALUES
            ('a','antigravity','claude-opus-5-5','',?1,5000,0,0,0,0,''),
            ('b','claude','claude-opus-5-5','',?1,1000,0,0,0,0,'')",
            [now],
        )
        .unwrap();
    let c = Connection::open(dir.path().join("reports.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    let mut a = crate::app(c);
    a.usage = Arc::new(usage);
    for after in [None, Some(now + 1)] {
        let Json(report) = route(
            State(a.clone()),
            Query(Range {
                days: Some(0),
                after,
            }),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            report["totals"]["tokens"],
            if after.is_some() { 0 } else { 6000 }
        );
        if after.is_none() {
            assert_eq!(report["totals"]["cost"], 0.005);
        }
        assert_eq!(report["budget"]["monthly_spent_usd"], 0.005);
    }
    let (rows, _, _) = a.usage.csv_rows(0).unwrap();
    assert!(rows
        .iter()
        .all(|((_, provider, _), tally)| tally.cost.is_some() == (provider == "claude")));
}

#[tokio::test]
async fn antigravity_usage_joins_the_normal_personal_report_alongside_transcript_counts() {
    let (dir, usage) = fixture();
    std::fs::write(
        dir.path().join("claude/project/alpha.jsonl"),
        assistant("alpha", "claude-fixture", 3),
    )
    .unwrap();
    usage.scan().unwrap();
    *usage.scanned.lock().unwrap() = Some(Instant::now());
    let c = Connection::open(dir.path().join("usage-bots.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('a','Synthetic','antigravity','/synthetic');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('agy','a','fixture','completed','a');",
    ).unwrap();
    crate::event(
        &c,
        "agy",
        "running",
        json!({"provider":"antigravity","model":"gemini-fixture"}),
    )
    .unwrap();
    crate::event(&c, "agy", "output", json!({"type":"result","usage":{
        "input_tokens":278,"output_tokens":4,"reported_cache_read_tokens":30214,"thinking_tokens":0
    }})).unwrap();
    assert_eq!(crate::fleet::tokens_today(&c, "a"), 282);
    let mut a = crate::app(c);
    a.usage = Arc::new(usage);
    let Json(report) = route(
        State(a),
        Query(Range {
            days: Some(0),
            after: None,
        }),
        None,
    )
    .await
    .unwrap();
    assert_eq!(report["totals"]["tokens"], 63 + 282);
    assert_eq!(report["totals"]["requests"], 1);
    assert_eq!(report["totals"]["runs"], 1);
    assert!(report["source"].is_null());
    let google = report["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["provider"] == "antigravity")
        .unwrap();
    assert_eq!(google["tokens"], 282);
    assert!(google["cost"].is_null());
    assert_eq!(report["totals"]["unpriced_tokens"], 63 + 282);
}

fn seed_prices(usage: &Usage, doc: &Value) {
    let table = parse_prices(doc);
    let c = usage.open().unwrap();
    c.execute(
        "INSERT OR REPLACE INTO meta VALUES('prices',?1,?2)",
        params![crate::time_util::now(), json!(table).to_string()],
    )
    .unwrap();
}

#[tokio::test]
async fn per_bot_attribution_prices_runs_tracks_unpriced_and_merges() {
    let (dir, usage) = fixture();
    *usage.scanned.lock().unwrap() = Some(Instant::now());
    seed_prices(
        &usage,
        &json!({
            "claude-priced": {
                "input_cost_per_token": 0.001,
                "output_cost_per_token": 0.002,
                "cache_read_input_token_cost": 0.0001,
                "cache_creation_input_token_cost": 0.0015
            },
            "gemini-fixture": {
                "input_cost_per_token": 0.005,
                "output_cost_per_token": 0.005
            }
        }),
    );
    let c = Connection::open(dir.path().join("bots-usage.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES
            ('bot-priced','Priced Bot','claude','/p1'),
            ('bot-agy','Antigravity Bot','antigravity','/p2'),
            ('bot-unpriced','Custom Bot','codex','/p3');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
            ('t1','bot-priced','p','completed','k1'),
            ('t2','bot-agy','p','completed','k2'),
            ('t3','bot-unpriced','p','completed','k3');",
    )
    .unwrap();
    crate::event(
        &c,
        "t1",
        "running",
        json!({"provider":"claude","model":"claude-priced"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t1",
        "output",
        json!({"type":"result","usage":{
            "input_tokens":100,"cache_read_input_tokens":50,"cache_creation_input_tokens":20,"output_tokens":30
        }}),
    )
    .unwrap();
    // Antigravity must remain unpriced even if model appears in LiteLLM table.
    crate::event(
        &c,
        "t2",
        "running",
        json!({"provider":"antigravity","model":"gemini-fixture"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t2",
        "output",
        json!({"type":"result","usage":{
            "input_tokens":500,"output_tokens":100,"reported_cache_read_tokens":1000
        }}),
    )
    .unwrap();
    // Codex turn.completed with unknown custom model -> unpriced.
    crate::event(
        &c,
        "t3",
        "running",
        json!({"provider":"codex","model":"custom-unpriced-model"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t3",
        "output",
        json!({"type":"turn.completed","usage":{
            "input_tokens":400,"cached_input_tokens":100,"output_tokens":50
        }}),
    )
    .unwrap();

    let mut a = crate::app(c);
    a.usage = Arc::new(usage);
    let Json(mut report) = route(
        State(a),
        Query(Range {
            days: Some(30),
            after: None,
        }),
        None,
    )
    .await
    .unwrap();

    let per_bot = report["per_bot"].as_array().unwrap();
    assert_eq!(per_bot.len(), 3);
    // Priced bot comes first (cost > 0), then unpriced bots by tokens desc (600 > 450).
    assert_eq!(per_bot[0]["bot_id"], "bot-priced");
    assert_eq!(per_bot[0]["bot_name"], "Priced Bot");
    assert_eq!(per_bot[0]["runs"], 1);
    assert_eq!(per_bot[0]["input"], 100);
    assert_eq!(per_bot[0]["cached"], 50);
    assert_eq!(per_bot[0]["cache_write"], 20);
    assert_eq!(per_bot[0]["output"], 30);
    assert_eq!(per_bot[0]["tokens"], 200);
    assert_eq!(per_bot[0]["unpriced_tokens"], 0);
    let expected_cost = 100.0 * 0.001 + 50.0 * 0.0001 + 20.0 * 0.0015 + 30.0 * 0.002;
    assert!((per_bot[0]["cost"].as_f64().unwrap() - expected_cost).abs() < 1e-9);

    assert_eq!(per_bot[1]["bot_id"], "bot-agy");
    assert_eq!(per_bot[1]["tokens"], 600);
    assert_eq!(per_bot[1]["unpriced_tokens"], 600);
    assert!(per_bot[1]["cost"].is_null());

    assert_eq!(per_bot[2]["bot_id"], "bot-unpriced");
    assert_eq!(per_bot[2]["input"], 300);
    assert_eq!(per_bot[2]["cached"], 100);
    assert_eq!(per_bot[2]["output"], 50);
    assert_eq!(per_bot[2]["tokens"], 450);
    assert_eq!(per_bot[2]["unpriced_tokens"], 450);
    assert!(per_bot[2]["cost"].is_null());

    // Merging another desktop report aggregates per_bot and re-sorts.
    let remote = json!({
        "totals": {"requests":0,"input":0,"cached":0,"cache_write":0,"output":0,"tokens":0,"unpriced_tokens":0},
        "api": {"requests":0,"input":0,"cached":0,"cache_write":0,"output":0,"tokens":0},
        "daily": [],
        "models": [],
        "vendors": [],
        "per_bot": [
            {
                "bot_id": "bot-unpriced",
                "bot_name": "Custom Bot",
                "runs": 2,
                "tokens": 1000,
                "input": 800,
                "cache_read": 0,
                "cache_write": 0,
                "output": 200,
                "cost": 5.0,
                "unpriced_tokens": 0
            }
        ]
    });
    merge(&mut report, &remote);
    let merged_bots = report["per_bot"].as_array().unwrap();
    assert_eq!(merged_bots[0]["bot_id"], "bot-unpriced");
    assert_eq!(merged_bots[0]["runs"], 3);
    assert_eq!(merged_bots[0]["tokens"], 1450);
    assert_eq!(merged_bots[0]["unpriced_tokens"], 450);
    assert!((merged_bots[0]["cost"].as_f64().unwrap() - 5.0).abs() < 1e-9);
}

#[test]
fn unpriced_tokens_aggregates_and_merges_cleanly() {
    let prices = parse_prices(&json!({
        "claude-priced": {
            "input_cost_per_token": 0.001,
            "output_cost_per_token": 0.002
        }
    }));
    let rows = vec![
        Ok((
            "2026-12-08".into(),
            "claude".into(),
            "claude-priced".into(),
            String::new(),
            Tally {
                requests: 1,
                input: 100,
                cached: 0,
                write: 0,
                output: 50,
                cost: None,
            },
            None,
        )),
        Ok((
            "2026-12-08".into(),
            "claude-api".into(),
            "custom-unknown".into(),
            String::new(),
            Tally {
                requests: 2,
                input: 300,
                cached: 50,
                write: 0,
                output: 100,
                cost: None,
            },
            Some("vendor-1".into()),
        )),
    ];
    let mut base = aggregate(30, &prices, rows, false).unwrap();
    assert_eq!(base["totals"]["tokens"], 600);
    assert_eq!(base["totals"]["unpriced_tokens"], 450);

    let runs = aggregate(
        30,
        &HashMap::new(),
        vec![Ok((
            "2026-12-08".into(),
            "antigravity".into(),
            "gemini-3-pro".into(),
            String::new(),
            Tally {
                requests: 1,
                input: 200,
                cached: 0,
                write: 0,
                output: 50,
                cost: None,
            },
            None,
        ))],
        true,
    )
    .unwrap();
    assert_eq!(runs["totals"]["unpriced_tokens"], 250);
    merge(&mut base, &runs);
    assert_eq!(base["totals"]["tokens"], 850);
    assert_eq!(base["totals"]["unpriced_tokens"], 700);
}

#[test]
fn budget_thresholds_use_exact_comparisons_and_merge_elsewhere_spend() {
    let cfg = BudgetConfig {
        daily_usd: Some(100.0),
        monthly_usd: Some(1000.0),
        warn_percent: 80,
    };
    // $99.51 / $100.00 rounds to 100% for display, but has NOT exceeded the $100 limit.
    let near_limit = budget_status_json(cfg, 99.51, 99.51);
    assert_eq!(near_limit["daily_percent"], 100);
    assert_eq!(near_limit["alert"], "warning");

    // $79.51 / $100.00 rounds to 80% for display, but has NOT reached the 80% warning threshold.
    let below_warn = budget_status_json(cfg, 79.51, 79.51);
    assert_eq!(below_warn["daily_percent"], 80);
    assert_eq!(below_warn["alert"], "none");

    // Exact boundary matches trigger warning and exceeded.
    assert_eq!(budget_status_json(cfg, 80.0, 80.0)["alert"], "warning");
    assert_eq!(budget_status_json(cfg, 100.0, 100.0)["alert"], "exceeded");

    // Non-finite limits from storage are ignored safely.
    let bad = BudgetConfig {
        daily_usd: Some(f64::NAN),
        monthly_usd: Some(f64::INFINITY),
        warn_percent: 80,
    };
    let safe = budget_status_json(bad, 50.0, 50.0);
    assert!(safe["daily_usd"].is_null());
    assert!(safe["monthly_usd"].is_null());
    assert_eq!(safe["alert"], "none");

    // Remote desktop daily totals contribute to daily and monthly spend.
    let reports = vec![json!({
        "daily": [
            {"day": "2026-12-08", "provider": "claude", "cost": 12.5},
            {"day": "2026-12-02", "provider": "codex", "cost": 30.0},
            {"day": "2026-11-30", "provider": "claude", "cost": 99.0}
        ]
    })];
    let (extra_daily, extra_monthly) = sum_daily_spend(&reports, "2026-12-08", "2026-12");
    assert!((extra_daily - 12.5).abs() < 1e-9);
    assert!((extra_monthly - 42.5).abs() < 1e-9);

    let mut grouped = CsvRows::new();
    merge_elsewhere_into_csv(
        &mut grouped,
        &json!({
            "daily": [
                {"day": "2026-12-08", "provider": "claude", "requests": 3, "input": 100, "cached": 10, "cache_write": 5, "output": 20, "cost": 1.25}
            ]
        }),
    );
    let csv = format_usage_csv(&grouped);
    assert!(csv.contains("2026-12-08,claude,—,3,100,10,5,20,135,1.250000"));
}

#[tokio::test]
async fn csv_export_formats_rows_includes_antigravity_and_escapes_formulas() {
    assert_eq!(csv_escape("plain"), "plain");
    assert_eq!(csv_escape("a,b"), "\"a,b\"");
    assert_eq!(csv_escape("a\"b"), "\"a\"\"b\"");
    assert_eq!(csv_escape("=SUM(A1:A2)"), "'=SUM(A1:A2)");
    assert_eq!(csv_escape("+cmd"), "'+cmd");
    assert_eq!(csv_escape("-1+1"), "'-1+1");
    assert_eq!(csv_escape("@exec,1"), "\"'@exec,1\"");
    assert_eq!(csv_escape(" =CMD|'/C calc'!A0"), "' =CMD|'/C calc'!A0");
    assert_eq!(csv_escape("  +1"), "'  +1");
    assert_eq!(csv_escape("\t-1"), "'\t-1");
    assert_eq!(
        csv_escape("\n=HYPERLINK(\"http://x\")"),
        "\"'\n=HYPERLINK(\"\"http://x\"\")\""
    );
    assert_eq!(csv_escape("\nplain"), "\"'\nplain\"");
    assert_eq!(csv_escape("  plain"), "  plain");

    let (dir, usage) = fixture();
    *usage.scanned.lock().unwrap() = Some(Instant::now());
    seed_prices(
        &usage,
        &json!({
            "claude-priced": {
                "input_cost_per_token": 0.001,
                "output_cost_per_token": 0.002
            }
        }),
    );
    let now_ms = crate::time_util::now() * 1000;
    usage
        .open()
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO calls(id,provider,model,speed,at,input,cached,cache_write,output,api,vendor) VALUES
             ('c1','claude','claude-priced','',{now_ms},100,10,5,50,0,''),
             ('c2','codex','=EVIL,\"model\"','',{now_ms},20,0,0,10,0,'');"
        ))
        .unwrap();

    let c = Connection::open(dir.path().join("export-app.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('a','Agy','antigravity','/a');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','a','p','completed','k1');",
    )
    .unwrap();
    crate::event(
        &c,
        "t1",
        "running",
        json!({"provider":"antigravity","model":"gemini-3-pro"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t1",
        "output",
        json!({"type":"result","usage":{"input_tokens":120,"output_tokens":30,"reported_cache_read_tokens":500}}),
    )
    .unwrap();

    let mut a = crate::app(c);
    a.usage = Arc::new(usage);

    let Json(resp_7d) = export_csv(
        State(a.clone()),
        Query(Range {
            days: Some(7),
            after: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(resp_7d["filename"], "genmubot-usage-7d.csv");
    let csv = resp_7d["csv"].as_str().unwrap();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(
        lines[0],
        "date,provider,model,requests,input_tokens,cache_read_tokens,cache_write_tokens,output_tokens,total_tokens,cost_usd"
    );
    assert_eq!(lines.len(), 4);
    assert!(lines
        .iter()
        .any(|l| l.contains(",antigravity,gemini-3-pro,1,120,0,0,30,150,")));
    assert!(lines
        .iter()
        .any(|l| l.contains(",claude,claude-priced,1,100,10,5,50,165,")));
    assert!(lines
        .iter()
        .any(|l| l.contains(",codex,\"'=EVIL,\"\"model\"\"\",1,20,0,0,10,30,")));

    let Json(resp_all) = export_csv(
        State(a),
        Query(Range {
            days: Some(36_500),
            after: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(resp_all["filename"], "genmubot-usage-all.csv");
}

#[tokio::test]
async fn api_bridge_runs_are_merged_and_priced_without_double_counting_cli_runs() {
    let (dir, usage) = fixture();
    *usage.scanned.lock().unwrap() = Some(Instant::now());

    // Populate LiteLLM prices for both Anthropic and OpenAI models in usage.sqlite3.
    {
        let u = usage.open().unwrap();
        let prices = parse_prices(&json!({
            "claude-sonnet-4-6": {
                "input_cost_per_token": 0.000003,
                "output_cost_per_token": 0.000015,
                "cache_read_input_token_cost": 0.0000003,
                "cache_creation_input_token_cost": 0.00000375
            },
            "gpt-5-codex": {
                "input_cost_per_token": 0.000002,
                "output_cost_per_token": 0.000008,
                "cache_read_input_token_cost": 0.0000005
            }
        }));
        u.execute(
            "INSERT OR REPLACE INTO meta VALUES('prices', 1, ?1)",
            [serde_json::to_string(&prices).unwrap()],
        )
        .unwrap();
        let now_ms = crate::time_util::now() * 1000;
        // One regular external CLI transcript call (already tracked in `calls`).
        u.execute(
            "INSERT INTO calls VALUES('cli-req-1','claude','claude-sonnet-4-6','',?1,1000,0,0,200,0,'')",
            [now_ms],
        )
        .unwrap();
    }

    let c = Connection::open(dir.path().join("workbench.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b1','Bot1','claude','/ws');
         INSERT INTO bots(id,name,provider,project) VALUES('b2','Bot2','codex','/ws');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-cli','b1','p1','completed','k1');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-bridge-anth','b1','p2','completed','k2');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-bridge-oai','b2','p3','completed','k3');",
    )
    .unwrap();

    // 1. Regular CLI task event (NO `api_bridge: true`) — must NOT be double-counted!
    crate::event(
        &c,
        "t-cli",
        "running",
        json!({"provider":"claude","model":"claude-sonnet-4-6"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t-cli",
        "output",
        json!({"type":"result","subtype":"success","usage":{"input_tokens":1000,"output_tokens":200}}),
    )
    .unwrap();

    // 2. Anthropic api-bridge run (`api_bridge: true`, vendor = "anthropic").
    crate::event(
        &c,
        "t-bridge-anth",
        "running",
        json!({"provider":"claude","model":"claude-sonnet-4-6","vendor":"anthropic"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t-bridge-anth",
        "output",
        json!({"type":"result","subtype":"success","usage":{"input_tokens":2000,"cache_read_input_tokens":500,"cache_creation_input_tokens":100,"output_tokens":300,"api_bridge":true}}),
    )
    .unwrap();

    // 3. OpenAI api-bridge run (`api_bridge: true`, vendor = "openai").
    crate::event(
        &c,
        "t-bridge-oai",
        "running",
        json!({"provider":"codex","model":"gpt-5-codex","vendor":"openai"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t-bridge-oai",
        "output",
        json!({"type":"result","subtype":"success","usage":{"input_tokens":4000,"cache_read_input_tokens":1000,"cache_creation_input_tokens":0,"output_tokens":500,"api_bridge":true}}),
    )
    .unwrap();

    let mut a = crate::app(c);
    a.usage = Arc::new(usage);

    let Json(report) = route(
        State(a.clone()),
        Query(Range {
            days: Some(7),
            after: None,
        }),
        None,
    )
    .await
    .unwrap();

    // CLI call: 1000 + 200 = 1200 tokens (1 request).
    // Bridge Anthropic: 2000 + 500 + 100 + 300 = 2900 tokens (1 run).
    // Bridge OpenAI: 4000 + 1000 + 500 = 5500 tokens (1 run).
    // Total: 1200 + 2900 + 5500 = 9600 tokens (NO double counting of t-cli!).
    assert_eq!(report["totals"]["requests"], 1);
    assert_eq!(report["totals"]["runs"], 2);
    assert_eq!(report["totals"]["tokens"], 9600);
    assert_eq!(report["priced"], true);

    // API spend section contains ONLY the two api-bridge runs (2900 + 5500 = 8400 tokens) and is priced!
    assert_eq!(report["api"]["tokens"], 8400);
    let api_cost = report["api"]["cost"].as_f64().unwrap();
    // Anthropic: 2000*3e-6 + 500*3e-7 + 100*3.75e-6 + 300*15e-6 = 0.006 + 0.00015 + 0.000375 + 0.0045 = 0.011025
    // OpenAI:    4000*2e-6 + 1000*5e-7 + 500*8e-6 = 0.008 + 0.0005 + 0.004 = 0.0125
    assert!((api_cost - 0.023525).abs() < 1e-9, "api_cost={api_cost}");

    // Vendors list includes both anthropic and openai with preset names populated.
    let vendors = report["vendors"].as_array().unwrap();
    assert_eq!(vendors.len(), 2);
    assert!(vendors
        .iter()
        .any(|v| v["vendor"] == "anthropic" && v["name"] == "Anthropic" && v["tokens"] == 2900));
    assert!(vendors
        .iter()
        .any(|v| v["vendor"] == "openai" && v["name"] == "OpenAI" && v["tokens"] == 5500));

    // Models list separates CLI subscription row (`api: false`) from api-bridge rows (`api: true`).
    let models = report["models"].as_array().unwrap();
    assert!(models.iter().any(|m| m["provider"] == "claude"
        && m["model"] == "claude-sonnet-4-6"
        && m["api"] == false
        && m["tokens"] == 1200));
    assert!(models.iter().any(|m| m["provider"] == "claude"
        && m["model"] == "claude-sonnet-4-6"
        && m["api"] == true
        && m["vendor"] == "anthropic"
        && m["tokens"] == 2900));
    assert!(models.iter().any(|m| m["provider"] == "codex"
        && m["model"] == "gpt-5-codex"
        && m["api"] == true
        && m["vendor"] == "openai"
        && m["tokens"] == 5500));

    // CSV export includes both api-bridge rows with computed USD cost and no double counting.
    let Json(csv_resp) = export_csv(
        State(a),
        Query(Range {
            days: Some(7),
            after: None,
        }),
    )
    .await
    .unwrap();
    let csv = csv_resp["csv"].as_str().unwrap();
    assert!(csv.contains(",codex,gpt-5-codex,1,4000,1000,0,500,5500,0.012500"));
    assert!(csv.contains(",claude,claude-sonnet-4-6,2,3000,500,100,500,4100,0.017025"));
}

#[tokio::test]
async fn gemini_workbench_runs_are_merged_and_priced_alongside_transcripts() {
    let (dir, usage) = fixture();
    *usage.scanned.lock().unwrap() = Some(Instant::now());
    seed_prices(
        &usage,
        &json!({
            "gemini-2.5-pro": {
                "input_cost_per_token": 0.00000125,
                "cache_read_input_token_cost": 0.0000003125,
                "output_cost_per_token": 0.00001
            }
        }),
    );
    let c = Connection::open(dir.path().join("gemini-usage.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('g','Gemini Bot','gemini','/g');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-gem','g','hi','completed','kg');",
    )
    .unwrap();
    crate::event(
        &c,
        "t-gem",
        "running",
        json!({"provider":"gemini","model":"gemini-2.5-pro","vendor":"vertex"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t-gem",
        "output",
        json!({
            "type": "result",
            "subtype": "success",
            "usage": {
                "input_tokens": 1_000_000,
                "cache_read_input_tokens": 400_000,
                "output_tokens": 100_000
            }
        }),
    )
    .unwrap();

    let mut a = crate::app(c);
    a.usage = Arc::new(usage);
    let Json(report) = route(
        State(a.clone()),
        Query(Range {
            days: Some(0),
            after: None,
        }),
        None,
    )
    .await
    .unwrap();
    // 1_000_000 * 1.25e-6 + 400_000 * 3.125e-7 + 100_000 * 1e-5 = 1.25 + 0.125 + 1.0 = 2.375
    assert_eq!(report["totals"]["tokens"], 1_500_000);
    assert_eq!(report["totals"]["runs"], 1);
    assert_eq!(report["priced"], true);
    let total_cost = report["totals"]["cost"].as_f64().unwrap();
    assert!((total_cost - 2.375).abs() < 1e-6, "cost={total_cost}");

    let model_row = report["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["provider"] == "gemini" && m["model"] == "gemini-2.5-pro")
        .unwrap();
    assert_eq!(model_row["vendor"], "vertex");
    assert_eq!(model_row["api"], true);
    assert!((model_row["cost"].as_f64().unwrap() - 2.375).abs() < 1e-6);

    let vendor_row = report["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["vendor"] == "vertex")
        .unwrap();
    assert_eq!(vendor_row["name"], "Google Vertex AI");
    assert!((vendor_row["cost"].as_f64().unwrap() - 2.375).abs() < 1e-6);

    // CSV export includes priced Gemini run.
    let Json(csv_resp) = export_csv(
        State(a),
        Query(Range {
            days: Some(0),
            after: None,
        }),
    )
    .await
    .unwrap();
    let csv = csv_resp["csv"].as_str().unwrap();
    assert!(
        csv.lines().any(
            |l| l.contains(",gemini,gemini-2.5-pro,1,1000000,400000,0,100000,1500000,2.375000")
        ),
        "csv={csv}"
    );
}

#[tokio::test]
async fn gemini_workbench_runs_count_toward_spend_budget_and_resolve_prefixed_prices() {
    let (dir, usage) = fixture();
    *usage.scanned.lock().unwrap() = Some(Instant::now());
    // Seed prices using LiteLLM provider-prefixed keys (`gemini/...` and `vertex_ai/...`).
    seed_prices(
        &usage,
        &json!({
            "gemini/gemini-2.5-pro": {
                "input_cost_per_token": 0.00000125,
                "cache_read_input_token_cost": 0.0000003125,
                "output_cost_per_token": 0.00001
            },
            "vertex_ai/gemini-3-pro": {
                "input_cost_per_token": 0.000002,
                "output_cost_per_token": 0.000012
            }
        }),
    );

    // Direct cost() prefix normalization check (bare, legacy `google/`, `vertex_ai/`).
    let table = usage.open().map(|c| load_prices(&c)).unwrap();
    let sample = Tally {
        requests: 1,
        input: 1_000_000,
        cached: 0,
        write: 0,
        output: 100_000,
        cost: None,
    };
    let legacy_cost = cost(&table, &sample, "google/gemini-2.5-pro", "").unwrap();
    assert!((legacy_cost.total() - 2.25).abs() < 1e-6);
    let vertex_cost = cost(&table, &sample, "gemini-3-pro", "").unwrap();
    assert!((vertex_cost.total() - 3.2).abs() < 1e-6);

    let c = Connection::open(dir.path().join("gemini-budget.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('g','Gemini Bot','gemini','/g');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-gb','g','hi','completed','kgb');",
    )
    .unwrap();
    crate::event(
        &c,
        "t-gb",
        "running",
        json!({"provider":"gemini","model":"gemini-2.5-pro","vendor":"google"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t-gb",
        "output",
        json!({
            "type": "result",
            "subtype": "success",
            "usage": {
                "input_tokens": 1_000_000,
                "cache_read_input_tokens": 400_000,
                "output_tokens": 100_000
            }
        }),
    )
    .unwrap();

    let mut a = crate::app(c);
    a.usage = Arc::new(usage);

    // Configure a $2.00 daily budget and $10.00 monthly budget; $2.375 Gemini spend must exceed daily!
    let Json(budget) = put_budget(
        State(a.clone()),
        HeaderMap::new(),
        Json(BudgetInput {
            daily_usd: Some(2.0),
            monthly_usd: Some(10.0),
            warn_percent: Some(80),
        }),
    )
    .await
    .unwrap();
    assert!((budget["daily_spent_usd"].as_f64().unwrap() - 2.375).abs() < 1e-6);
    assert!((budget["monthly_spent_usd"].as_f64().unwrap() - 2.375).abs() < 1e-6);
    assert_eq!(budget["alert"], "exceeded");

    let Json(fetched) = get_budget(State(a.clone()), HeaderMap::new())
        .await
        .unwrap();
    assert!((fetched["daily_spent_usd"].as_f64().unwrap() - 2.375).abs() < 1e-6);
    assert!((fetched["monthly_spent_usd"].as_f64().unwrap() - 2.375).abs() < 1e-6);
    assert_eq!(fetched["alert"], "exceeded");

    let Json(report) = route(
        State(a),
        Query(Range {
            days: Some(30),
            after: None,
        }),
        None,
    )
    .await
    .unwrap();
    assert!((report["budget"]["daily_spent_usd"].as_f64().unwrap() - 2.375).abs() < 1e-6);
    assert_eq!(report["budget"]["alert"], "exceeded");
}

#[tokio::test]
async fn api_bridge_spend_counts_toward_budget_without_double_counting_and_prices_prefixed_models()
{
    let (dir, usage) = fixture();
    *usage.scanned.lock().unwrap() = Some(Instant::now());
    seed_prices(
        &usage,
        &json!({
            "claude-sonnet-4-6": {
                "input_cost_per_token": 0.000003,
                "output_cost_per_token": 0.000015
            },
            "deepseek-chat": {
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000002
            }
        }),
    );

    // Direct cost() checks for `opencode/<model>` and `provider/model` fallback.
    let table = usage.open().map(|c| load_prices(&c)).unwrap();
    let sample = Tally {
        requests: 1,
        input: 1_000_000,
        cached: 0,
        write: 0,
        output: 100_000,
        cost: None,
    };
    let opencode_cost = cost(&table, &sample, "opencode/claude-sonnet-4-6", "").unwrap();
    assert!((opencode_cost.total() - 4.5).abs() < 1e-6);
    let deepseek_cost = cost(&table, &sample, "deepseek/deepseek-chat", "").unwrap();
    assert!((deepseek_cost.total() - 1.2).abs() < 1e-6);
    let openrouter_cost = cost(
        &table,
        &sample,
        "openrouter/anthropic/claude-sonnet-4-6",
        "",
    )
    .unwrap();
    assert!((openrouter_cost.total() - 4.5).abs() < 1e-6);

    // Seed one regular CLI call in `calls` ($0.45).
    {
        let u = usage.open().unwrap();
        let now_ms = crate::time_util::now() * 1000;
        u.execute(
            "INSERT INTO calls VALUES('cli-b-1','claude','claude-sonnet-4-6','',?1,100000,0,0,10000,0,'')",
            [now_ms],
        )
        .unwrap();
    }

    let c = Connection::open(dir.path().join("api-bridge-budget.sqlite3")).unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b1','Bot1','claude','/b1');
         INSERT INTO bots(id,name,provider,project) VALUES('b2','Bot2','opencode','/b2');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-cli','b1','p1','completed','kb1');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t-ab','b2','p2','completed','kb2');",
    )
    .unwrap();
    // Matching workbench event for the regular CLI run (must NOT be double-counted in budget).
    crate::event(
        &c,
        "t-cli",
        "running",
        json!({"provider":"claude","model":"claude-sonnet-4-6"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t-cli",
        "output",
        json!({"type":"result","subtype":"success","usage":{"input_tokens":100000,"output_tokens":10000}}),
    )
    .unwrap();
    // Native api-bridge run using prefixed `deepseek/deepseek-chat` ($1.20).
    crate::event(
        &c,
        "t-ab",
        "running",
        json!({"provider":"opencode","model":"deepseek/deepseek-chat","vendor":"opencode-console"}),
    )
    .unwrap();
    crate::event(
        &c,
        "t-ab",
        "output",
        json!({"type":"result","subtype":"success","usage":{"input_tokens":1000000,"output_tokens":100000,"api_bridge":true}}),
    )
    .unwrap();

    // Split a report exactly at the bridge run, then one millisecond after it.
    let at = crate::time_util::now() * 1000;
    c.execute(
        "UPDATE events SET created_at=strftime('%Y-%m-%dT%H:%M:%fZ',?1/1000,'unixepoch')
         WHERE task_id='t-ab' AND kind='output'",
        [at],
    )
    .unwrap();
    let mut a = crate::app(c);
    a.usage = Arc::new(usage);

    // Total daily/monthly spend = $0.45 (CLI) + $1.20 (api-bridge) = $1.65 (NO double-count of CLI!).
    let Json(budget) = put_budget(
        State(a.clone()),
        HeaderMap::new(),
        Json(BudgetInput {
            daily_usd: Some(1.50),
            monthly_usd: Some(10.0),
            warn_percent: Some(80),
        }),
    )
    .await
    .unwrap();
    assert!((budget["daily_spent_usd"].as_f64().unwrap() - 1.65).abs() < 1e-6);
    assert!((budget["monthly_spent_usd"].as_f64().unwrap() - 1.65).abs() < 1e-6);
    for after in [None, Some(at), Some(at + 1)] {
        let Json(report) = route(
            State(a.clone()),
            Query(Range {
                days: Some(0),
                after,
            }),
            None,
        )
        .await
        .unwrap();
        assert_eq!(report["budget"], budget);
        let bot = report["per_bot"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["bot_id"] == "b2");
        assert_eq!(bot.is_some(), after != Some(at + 1));
    }
    assert_eq!(budget["alert"], "exceeded");

    // Verify member fallback mode (`requests == 0` -> `RunFilter::All`) counts both CLI and
    // api-bridge runs exactly once with zero double-counting.
    let (fb_dir, fb_usage) = fixture();
    *fb_usage.scanned.lock().unwrap() = Some(Instant::now());
    seed_prices(
        &fb_usage,
        &json!({
            "deepseek-chat": {
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000002
            }
        }),
    );
    let fb_c = Connection::open(fb_dir.path().join("fallback.sqlite3")).unwrap();
    crate::init_db(&fb_c).unwrap();
    fb_c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b1','Bot1','codex','/b1');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b1','p1','completed','kf1');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t2','b1','p2','completed','kf2');",
    )
    .unwrap();
    crate::event(
        &fb_c,
        "t1",
        "running",
        json!({"provider":"codex","model":"deepseek/deepseek-chat","vendor":"deepseek"}),
    )
    .unwrap();
    crate::event(
        &fb_c,
        "t1",
        "output",
        json!({"type":"result","subtype":"success","usage":{"input_tokens":500,"output_tokens":100,"api_bridge":true}}),
    )
    .unwrap();
    crate::event(
        &fb_c,
        "t2",
        "running",
        json!({"provider":"codex","model":"deepseek/deepseek-chat"}),
    )
    .unwrap();
    crate::event(
        &fb_c,
        "t2",
        "output",
        json!({"type":"turn.completed","usage":{"input_tokens":300,"output_tokens":50}}),
    )
    .unwrap();
    let fb_prices = fb_usage.open().map(|c| load_prices(&c)).unwrap();
    let fb_report = workbench_runs(&fb_c, 30, 0, RunFilter::All, &fb_prices).unwrap();
    assert_eq!(fb_report["totals"]["runs"], 2);
    assert_eq!(fb_report["totals"]["tokens"], 950);
}

#[test]
fn restoring_usage_requires_every_wal_connection_to_close() {
    let (_dir, usage) = fixture();
    let conn = usage.open().unwrap();
    let reader = usage.open_read_only().unwrap();
    assert!(usage.try_pause_for_restore().is_none());
    drop(conn);
    assert!(usage.try_pause_for_restore().is_none());
    drop(reader);
    assert!(usage.try_pause_for_restore().is_some());
}

/// Claude Opus on a subscription, and GLM listed only under LiteLLM's `zai/` name with a fast tier
/// at twice the price.
fn seed_run_prices(usage: &Usage) {
    seed_prices(
        usage,
        &json!({
            "claude-opus-5-5": {
                "input_cost_per_token": 5e-6,
                "output_cost_per_token": 2.5e-5,
                "cache_read_input_token_cost": 5e-7,
                "cache_creation_input_token_cost": 6.25e-6
            },
            "zai/glm-5.1": {
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 4e-6,
                "provider_specific_entry": {"fast": 2}
            }
        }),
    );
}

#[test]
fn a_broken_output_does_not_hide_other_runs_or_block_an_upgrade() {
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        r#"INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','claude','.');
           INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','q','completed','k');
           INSERT INTO events(task_id,kind,data) VALUES
             ('t','running','{"provider":"claude"}'),
             ('t','output','{"type":"result","usage":{"output_tokens":5}}'),
             ('t','output','{"type":"result","usage":'),
             ('t','output','{"type":"result","\u0075sage":{"output_tokens":9}}');"#,
    ).unwrap();
    let check = || {
        let (runs, _) = workbench_run_rows(&c, 0, None, RunFilter::All, None).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs.iter().map(|row| row.4.output).sum::<i64>(), 14);
    };
    check();
    c.execute_batch("DROP INDEX events_kind_created; PRAGMA user_version=17;")
        .unwrap();
    crate::schema::upgrade(&c, |_| Ok(())).unwrap();
    check();
}

#[test]
fn bridge_pricing_tracks_effective_speed_and_does_not_guess_a_mixed_rate() {
    use crate::bridge_shared::UsageTotals;
    let (_dir, usage) = fixture();
    seed_prices(
        &usage,
        &json!({"test-model":{
            "input_cost_per_token": 0.001, "output_cost_per_token": 0.01,
            "provider_specific_entry":{"fast":2}
        }}),
    );
    let mut estimate = usage.trace_estimator();
    let mut spend = usage.run_spend("");
    let mut total = UsageTotals::default();
    for (speed, cost) in [("fast", 4.0), ("standard", 2.0)] {
        let step = UsageTotals {
            input_tokens: 1000,
            output_tokens: 100,
            pricing_speed: Some(speed),
            ..Default::default()
        };
        total.add_from(&step);
        let used = step.to_json(true);
        for requested in ["priority", "performance"] {
            let launch = json!({"model":"test-model","speed":requested});
            let trace = estimate(&launch, &used).unwrap();
            assert_eq!(trace["cost"], cost);
            assert_eq!(spend("result", &used, &launch).unwrap().api_usd, cost);
        }
    }
    let launch = json!({"model":"test-model","speed":"priority"});
    let mixed = spend("result", &total.to_json(true), &launch).unwrap();
    assert_eq!((mixed.tokens, mixed.api_unpriced), (2200, 2200));
}

#[test]
fn run_spend_counts_every_token_and_only_paid_dollars() {
    let (_dir, usage) = fixture();
    seed_run_prices(&usage);
    let mut spend = usage.run_spend("codex");
    let mut check =
        |kind: &str, used: Value, launch: Value, (tokens, usd, unpriced): (u64, f64, u64)| {
            let run = spend(kind, &used, &launch).unwrap();
            assert_eq!(
                (run.tokens, run.api_unpriced),
                (tokens, unpriced),
                "{launch}"
            );
            assert!(
                (run.api_usd - usd).abs() < 1e-12,
                "{launch}: {}",
                run.api_usd
            );
        };
    let call = json!({"input_tokens": 1000, "output_tokens": 100});
    let bridged = json!({"input_tokens": 1000, "output_tokens": 100, "api_bridge": true});
    let glm = json!({"provider": "claude", "vendor": "zhipu", "model": "glm-5.1", "speed": "fast"});
    // A subscription's run adds its tokens only, though its model has a price.
    check(
        "result",
        json!({"input_tokens": 100, "cache_read_input_tokens": 1000,
            "cache_creation_input_tokens": 50, "output_tokens": 10}),
        json!({"provider": "claude", "model": "claude-opus-5-5"}),
        (1160, 0.0, 0),
    );
    // Claude Code on Z.ai's key is paid at its `zai/` price, at standard speed as a CLI; the
    // bridge keeps its launch speed.
    check("result", call, glm.clone(), (1100, 0.0014, 0));
    check("result", bridged.clone(), glm, (1100, 0.0028, 0));
    // A local vendor costs nothing; a paid model with no price is unpriced, never free.
    check(
        "result",
        bridged.clone(),
        json!({"provider": "claude", "vendor": "ollama", "model": "qwen3"}),
        (1100, 0.0, 0),
    );
    check(
        "result",
        bridged,
        json!({"provider": "codex", "vendor": "deepseek", "model": "deepseek-unknown"}),
        (1100, 0.0, 1100),
    );
    // A launch naming no engine stands for the Bot's, whose Codex counts cached input apart.
    check(
        "turn.completed",
        json!({"input_tokens": 500, "cached_input_tokens": 400, "output_tokens": 50}),
        json!({}),
        (550, 0.0, 0),
    );
    assert!(spend("result", &json!({}), &json!({})).is_none());
}

/// Exhaustive: a run is paid by the call exactly when the bridge ran it or an engine that runs on
/// a vendor's key ran it on one, and a team member's report and the conversation total agree on
/// its tokens, its dollars and its unpriced tokens.
#[test]
fn vendor_key_runs_are_paid_wherever_they_ran() {
    let (_dir, usage) = fixture();
    seed_run_prices(&usage);
    let prices = usage.open().map(|c| load_prices(&c)).unwrap();
    let c = Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute_batch(
        "INSERT INTO bots(id,name,provider,project) VALUES('b1','Bot1','codex','/b1');
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','b1','p','completed','k1');",
    )
    .unwrap();
    let mut spend = usage.run_spend("codex");
    let mut cases = 0;
    for engine in [
        "claude",
        "codex",
        "opencode",
        "gemini",
        "antigravity",
        "cursor",
    ] {
        for bridge in [false, true] {
            for vendor in [None, Some(""), Some("zhipu"), Some("ollama")] {
                for speed in ["", "fast"] {
                    for model in [Some("glm-5.1"), None] {
                        let mut launch = json!({"provider": engine, "speed": speed});
                        if let Some(vendor) = vendor {
                            launch["vendor"] = json!(vendor);
                        }
                        if let Some(model) = model {
                            launch["model"] = json!(model);
                        }
                        let mut used = json!({"input_tokens": 1000, "output_tokens": 100});
                        if bridge {
                            used["api_bridge"] = json!(true);
                        }
                        // The bridge ends every run with a `result`, whatever the engine.
                        let kind = if engine == "codex" && !bridge {
                            "turn.completed"
                        } else {
                            "result"
                        };
                        c.execute("DELETE FROM events", []).unwrap();
                        crate::store_event(&c, "t1", "running", launch.clone()).unwrap();
                        crate::store_event(
                            &c,
                            "t1",
                            "output",
                            json!({"type": kind, "usage": used}),
                        )
                        .unwrap();
                        let report = workbench_runs(&c, 30, 0, RunFilter::All, &prices).unwrap();
                        let run = spend(kind, &used, &launch).unwrap();

                        let keyed = matches!(vendor, Some("zhipu" | "ollama"))
                            && !matches!(engine, "antigravity" | "cursor");
                        let paid = bridge || keyed;
                        let (usd, unpriced) = if !paid {
                            (0.0, 0)
                        } else if engine == "antigravity" {
                            (0.0, 1100)
                        } else if vendor == Some("ollama") {
                            (0.0, 0)
                        } else if vendor == Some("zhipu") && model.is_some() {
                            (
                                if bridge && speed == "fast" {
                                    0.0028
                                } else {
                                    0.0014
                                },
                                0,
                            )
                        } else {
                            (0.0, 1100)
                        };
                        let case = format!("{launch} {used}");
                        assert_eq!(report["totals"]["tokens"], 1100, "{case}");
                        assert_eq!(report["api"]["runs"], i64::from(paid), "{case}");
                        assert_eq!((run.tokens, run.api_unpriced), (1100, unpriced), "{case}");
                        assert!((run.api_usd - usd).abs() < 1e-12, "{case}: {}", run.api_usd);
                        let report_usd = report["api"]["cost"].as_f64().unwrap_or(0.0);
                        assert!((run.api_usd - report_usd).abs() < 1e-12, "{case}");
                        let report_unpriced: u64 = report["vendors"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|vendor| vendor["unpriced"].as_u64().unwrap())
                            .sum();
                        assert_eq!(run.api_unpriced, report_unpriced, "{case}");
                        assert_eq!(
                            report["per_bot"][0]["cost"], report["totals"]["cost"],
                            "{case}"
                        );
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 192);
}
