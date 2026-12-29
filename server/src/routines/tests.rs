use super::cron::parse;
use super::scheduler::tick;
use super::*;
fn fixture() -> App {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','bot','codex','/tmp')",
        [],
    )
    .unwrap();
    app(c)
}
fn tm(minute: i32, hour: i32, day: i32, month: i32, weekday: i32) -> libc::tm {
    // SAFETY: libc::tm is a plain C struct of integers (and, on some targets, a nullable
    // pointer), so all-zero bytes are a valid value.
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    t.tm_min = minute;
    t.tm_hour = hour;
    t.tm_mday = day;
    t.tm_mon = month - 1;
    t.tm_wday = weekday;
    t
}
fn made(a: &App) -> String {
    create(
        &a.db.lock().unwrap(),
        "b",
        "晨报",
        "* * * * *",
        "看邮件",
        false,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn once(next: i64) -> When<'static> {
    When {
        schedule: ONCE,
        next,
        zone: None,
    }
}
async fn post(a: &App, body: Value) -> Result<Value, ApiError> {
    let body = Json(serde_json::from_value(body).unwrap());
    let Json(made) = create_route(State(a.clone()), HeaderMap::new(), body).await?;
    Ok(made)
}
async fn change(a: &App, id: &str, body: Value) -> Result<Value, ApiError> {
    let body = Json(serde_json::from_value(body).unwrap());
    let path = Path(id.to_owned());
    let Json(changed) = set_enabled(State(a.clone()), HeaderMap::new(), path, body).await?;
    Ok(changed)
}
fn fired(a: &App, id: &str, at: i64) -> String {
    let mut c = a.db.lock().unwrap();
    let routine = get(&c, id).unwrap();
    fire(a, &mut c, &routine, at, 0).unwrap();
    c.query_row(
        "SELECT task_id FROM bot_messages WHERE request_id=?1",
        [format!("routine:{id}:{at}")],
        |r| r.get(0),
    )
    .unwrap()
}
fn failed(a: &App, id: &str, at: i64) -> Value {
    let task = fired(a, id, at);
    let c = a.db.lock().unwrap();
    assert_eq!(
        finish_task(a, &c, &task, Err("Engine unavailable".into())).unwrap(),
        Some(("failed", None))
    );
    let json: String = c
        .query_row(
            "SELECT data FROM events WHERE task_id=?1 AND kind='failed'",
            [&task],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&json).unwrap()
}
#[tokio::test]
async fn consecutive_failures_notify_once_then_pause_at_three() {
    let a = fixture();
    let id = made(&a);
    for n in 1..=3 {
        let result = failed(&a, &id, n * 60);
        let c = a.db.lock().unwrap();
        let routine = get(&c, &id).unwrap();
        assert_eq!(routine["failure_count"], n);
        assert_eq!(routine["enabled"], n < 3);
        assert_eq!(routine["last_error"], "Engine unavailable");
        assert_eq!(result["routine_alert"], n != 2);
        if n == 1 {
            assert!(result["message"].as_str().unwrap().contains("晨报"));
        }
        if n == 3 {
            assert!(result["message"].as_str().unwrap().contains("已自动暂停"));
        }
    }
    let count: i64 =
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
            .unwrap();
    tick(&a, crate::time_util::now() + 3600).unwrap();
    assert!(run_now(State(a.clone()), HeaderMap::new(), Path(id))
        .await
        .is_err());
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        count
    );
}
#[test]
fn success_resets_failures_and_a_user_stop_does_not_count() {
    let a = fixture();
    let id = made(&a);
    failed(&a, &id, 60);
    let stopped = fired(&a, &id, 120);
    {
        let c = a.db.lock().unwrap();
        c.execute("UPDATE tasks SET status='stopped' WHERE id=?1", [&stopped])
            .unwrap();
        assert_eq!(
            finish_task(&a, &c, &stopped, Err("Stopped".into())).unwrap(),
            None
        );
        assert_eq!(get(&c, &id).unwrap()["failure_count"], 1);
    }
    let succeeded = fired(&a, &id, 180);
    {
        let c = a.db.lock().unwrap();
        finish_task(&a, &c, &succeeded, Ok(())).unwrap();
        assert_eq!(get(&c, &id).unwrap()["failure_count"], 0);
        assert_eq!(get(&c, &id).unwrap()["last_error"], Value::Null);
    }
    assert_eq!(failed(&a, &id, 240)["routine_alert"], true);
}
#[tokio::test]
async fn manually_resuming_clears_failure_state_and_waits_for_the_next_slot() {
    let a = fixture();
    let id = made(&a);
    for n in 1..=3 {
        failed(&a, &id, n * 60);
    }
    let resumed = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            enabled: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(resumed["enabled"], true);
    assert_eq!(resumed["failure_count"], 0);
    assert_eq!(resumed["last_error"], Value::Null);
    assert!(resumed["next_run_at"].as_i64().unwrap() > crate::time_util::now());
    tick(&a, crate::time_util::now()).unwrap();
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
}
#[test]
fn a_routine_cannot_queue_another_copy_while_it_is_running() {
    let a = fixture();
    let id = made(&a);
    let task = fired(&a, &id, 60);
    let mut c = a.db.lock().unwrap();
    c.execute("UPDATE tasks SET status='running' WHERE id=?1", [&task])
        .unwrap();
    let routine = get(&c, &id).unwrap();
    assert!(fire(&a, &mut c, &routine, 120, 0).is_err());
}
#[test]
fn failure_count_commits_with_the_terminal_event_and_is_not_counted_twice() {
    let a = fixture();
    let id = made(&a);
    let task = fired(&a, &id, 60);
    let c = a.db.lock().unwrap();
    c.execute_batch("CREATE TRIGGER reject_failed BEFORE INSERT ON events WHEN NEW.kind='failed' BEGIN SELECT RAISE(ABORT,'injected failure'); END;").unwrap();
    assert!(finish_task(&a, &c, &task, Err("Engine unavailable".into())).is_err());
    assert_eq!(get(&c, &id).unwrap()["failure_count"], 0);
    assert_eq!(super::super::task(&c, &task).unwrap()["status"], "queued");
    c.execute_batch("DROP TRIGGER reject_failed").unwrap();
    assert_eq!(
        finish_task(&a, &c, &task, Err("Engine unavailable".into())).unwrap(),
        Some(("failed", None))
    );
    assert_eq!(
        finish_task(&a, &c, &task, Err("Engine unavailable".into())).unwrap(),
        None
    );
    assert_eq!(get(&c, &id).unwrap()["failure_count"], 1);
}
#[test]
fn a_routine_run_is_told_nobody_watches_and_how_to_report() {
    let a = fixture();
    let id = made(&a);
    let task = fired(&a, &id, 60);
    let c = a.db.lock().unwrap();
    let (shown, told): (String, String) = c
        .query_row(
            "SELECT t.prompt,p.prompt FROM tasks t JOIN task_execution_prompts p ON p.task_id=t.id WHERE t.id=?1",
            [&task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(shown.ends_with("看邮件"), "{shown}");
    assert!(
        told.starts_with(&shown) && told.contains("没人在旁边看") && told.contains("没能确认的"),
        "{told}"
    );
}
#[test]
fn cron_fields_cover_lists_ranges_steps_and_sunday() {
    let c = parse("*/15 9-17 * * 1-5").unwrap();
    assert!(c.matches(&tm(30, 9, 3, 11, 1)));
    assert!(!c.matches(&tm(31, 9, 3, 11, 1)));
    assert!(!c.matches(&tm(30, 18, 3, 11, 1)));
    assert!(!c.matches(&tm(30, 9, 3, 11, 0)));
    let sunday = parse("0 8 * * 7").unwrap();
    assert!(sunday.matches(&tm(0, 8, 1, 11, 0)));
    let list = parse("5,10 0 1 1,6 *").unwrap();
    assert!(list.matches(&tm(10, 0, 1, 6, 3)));
    assert!(!list.matches(&tm(10, 0, 2, 6, 3)));
    let step = parse("10/20 * * * *").unwrap();
    assert!(step.matches(&tm(50, 1, 1, 1, 1)));
    assert!(!step.matches(&tm(0, 1, 1, 1, 1)));
    // Both day fields restricted: standard cron treats them as either/or.
    let either = parse("0 9 13 * 5").unwrap();
    assert!(either.matches(&tm(0, 9, 13, 1, 2)));
    assert!(either.matches(&tm(0, 9, 14, 1, 5)));
    assert!(!either.matches(&tm(0, 9, 14, 1, 2)));
}
#[test]
fn bad_schedules_are_refused() {
    for schedule in [
        "",
        "* * * *",
        "* * * * * *",
        "60 * * * *",
        "* 24 * * *",
        "* * 0 * *",
        "* * * 13 *",
        "* * * * 8",
        "*/0 * * * *",
        "5-1 * * * *",
        "a * * * *",
    ] {
        assert!(parse(schedule).is_err(), "{schedule}");
    }
}
#[test]
fn next_run_is_after_now_and_on_the_minute() {
    let now = crate::time_util::now();
    let next = next_after("* * * * *", now, None).unwrap();
    assert!(next > now && next <= now + 60);
    assert_eq!(next % 60, 0);
    let leap = next_after("0 0 29 2 *", now, None).unwrap();
    assert!(leap > now);
    assert!(next_after("0 0 31 2 *", now, None).is_err());
}
/// Zones are passed in: `TZ` belongs to the whole test process.
#[test]
fn a_named_hour_runs_once_a_day_across_clock_changes() {
    let utc = |text: &str| crate::time_util::unix(text).unwrap();
    // The offset in January, then each change of 2027, in minutes.
    let zones = [
        // New York
        (
            -300,
            ("2027-03-14T07:00:00Z", -240),
            ("2027-11-07T06:00:00Z", -300),
        ),
        // Berlin
        (
            60,
            ("2027-03-28T01:00:00Z", 120),
            ("2027-10-31T01:00:00Z", 60),
        ),
        // Lord Howe, by half an hour
        (
            660,
            ("2027-04-03T15:00:00Z", 630),
            ("2027-10-02T15:30:00Z", 660),
        ),
        // Santiago, at midnight
        (
            -180,
            ("2027-04-04T03:00:00Z", -240),
            ("2027-09-05T04:00:00Z", -180),
        ),
    ];
    for (january, first, second) in zones {
        let shift = |t: i64| {
            60 * if t < utc(first.0) {
                january
            } else if t < utc(second.0) {
                first.1
            } else {
                second.1
            }
        };
        let local = |t: i64| cron::utc(t + shift(t));
        for (hour, minute) in [0, 1, 2, 3, 23].into_iter().flat_map(|h| [(h, 0), (h, 30)]) {
            let daily = parse(&format!("{minute} {hour} * * *")).unwrap();
            let mut at = utc("2027-01-01T00:00:00Z") - shift(0);
            let mut slot = utc("2027-01-01T00:00:00Z") + (hour * 60 + minute) * 60;
            for _ in 0..364 {
                at = daily.next_after(at - 1, local).unwrap();
                let wall = |t: i64| t + shift(t);
                assert!(
                    wall(at) >= slot && wall(at - 60) < slot,
                    "{january}: {hour}:{minute} ran at {} for {}",
                    crate::time_util::rfc3339(wall(at)),
                    crate::time_util::rfc3339(slot)
                );
                at += 60;
                slot += 86400;
            }
        }
        let runs = |schedule: &str, from: i64| {
            let cron = parse(schedule).unwrap();
            let first = cron.next_after(from, local).unwrap();
            [first, cron.next_after(first, local).unwrap()]
        };
        for (at, _) in [first, second] {
            // Every hour stays every hour, through a repeated one too.
            let [a, b] = runs("0 * * * *", utc(at) - 7200);
            assert!(b - a <= 5400 && b > a);
        }
        if january == -300 {
            let jump = utc(first.0);
            assert_eq!(runs("0 2,3 * * *", jump - 3600), [jump, jump + 23 * 3600]);
            assert_eq!(runs("30 2 * * 0", jump - 3600)[0], jump);
            let back = utc(second.0);
            assert_eq!(runs("30 * * * *", back - 3600), [back - 1800, back + 1800]);
        }
    }
}
#[tokio::test]
async fn missed_slots_fire_once_and_never_stack() {
    let a = fixture();
    let made = create(
        &a.db.lock().unwrap(),
        "b",
        "晨报",
        "* * * * *",
        "看邮件",
        false,
    )
    .unwrap();
    let id = made["id"].as_str().unwrap();
    let later = made["next_run_at"].as_i64().unwrap() + 3600;
    tick(&a, later).unwrap();
    wait_workers(&a).await;
    let count = |a: &App| -> i64 {
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM bot_messages WHERE origin='routine'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(count(&a), 1);
    // The bot hears that this run is an hour behind its slot. One on time, or one the owner
    // started, says nothing of it.
    let told = |a: &App, at: i64| -> String {
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT t.prompt FROM tasks t JOIN bot_messages m ON m.task_id=t.id WHERE m.request_id=?1",
                [format!("routine:{id}:{at}")],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert!(told(&a, later).contains("晚了约 1 小时才补上"));
    let routine = get(&a.db.lock().unwrap(), id).unwrap();
    assert!(routine["next_run_at"].as_i64().unwrap() > later);
    assert_eq!(routine["last_run_at"], later);
    // Still queued from the last slot: the next slot passes without adding a second copy.
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='queued'", [])
        .unwrap();
    tick(&a, later + 3600).unwrap();
    assert_eq!(count(&a), 1);
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='stopped'", [])
        .unwrap();
    let next = get(&a.db.lock().unwrap(), id).unwrap()["next_run_at"]
        .as_i64()
        .unwrap();
    tick(&a, next + 20).unwrap();
    wait_workers(&a).await;
    assert!(!told(&a, next + 20).contains("补上"));
}
#[tokio::test]
async fn a_one_off_runs_once_then_turns_off_and_waits_while_busy() {
    let a = fixture();
    let at = crate::time_util::now() + 3600;
    let id = create_shared(
        &a.db.lock().unwrap(),
        "b",
        "明天看效果",
        once(at),
        "看广告",
        false,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    tick(&a, at - 60).unwrap();
    assert!(get(&a.db.lock().unwrap(), &id).unwrap()["last_run_at"].is_null());
    // The bot is busy with this routine already: try again shortly rather than turn off unrun.
    a.db.lock().unwrap().execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('x','b','p','running','k')", []).unwrap();
    a.db.lock().unwrap().execute(&format!("INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin) VALUES('m','b','routine:{id}:1','x','{{}}','queued','','routine')"), []).unwrap();
    tick(&a, at).unwrap();
    let routine = get(&a.db.lock().unwrap(), &id).unwrap();
    assert_eq!(
        (
            routine["enabled"].as_bool(),
            routine["next_run_at"].as_i64()
        ),
        (Some(true), Some(at + 60))
    );
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed' WHERE id='x'", [])
        .unwrap();
    tick(&a, at + 60).unwrap();
    wait_workers(&a).await;
    let routine = get(&a.db.lock().unwrap(), &id).unwrap();
    assert_eq!(
        (
            routine["enabled"].as_bool(),
            routine["last_run_at"].as_i64()
        ),
        (Some(false), Some(at + 60))
    );
    // Turning it back on after it ran is refused; nothing would ever run it.
    assert!(next_of(&routine, at + 120).is_err());
}
#[tokio::test]
async fn an_overdue_one_off_can_be_disabled_before_the_scheduler_fires() {
    let a = fixture();
    let now = crate::time_util::now();
    let at = now - 60;
    let id = {
        let c = a.db.lock().unwrap();
        let made = create_shared(&c, "b", "看效果", once(at), "看广告", false).unwrap();
        made["id"].as_str().unwrap().to_owned()
    };

    let Json(disabled) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            enabled: Some(false),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["next_run_at"], at);
    tick(&a, now).unwrap();
    let c = a.db.lock().unwrap();
    assert!(get(&c, &id).unwrap()["last_run_at"].is_null());
    let count: i64 = c
        .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn running_a_one_off_early_consumes_its_only_run() {
    let a = fixture();
    let at = crate::time_util::now() + 3600;
    let id = {
        let c = a.db.lock().unwrap();
        let made = create_shared(&c, "b", "看效果", once(at), "看广告", false).unwrap();
        made["id"].as_str().unwrap().to_owned()
    };

    let task_count = || -> i64 {
        let c = a.db.lock().unwrap();
        c.query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
            .unwrap()
    };
    a.db.lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_one_off_stop BEFORE UPDATE OF enabled ON routines
             WHEN OLD.schedule='@once' AND NEW.enabled=0
             BEGIN SELECT RAISE(ABORT,'cannot save stop'); END;",
        )
        .unwrap();
    assert!(
        run_now(State(a.clone()), HeaderMap::new(), Path(id.clone()))
            .await
            .is_err()
    );
    assert_eq!(task_count(), 0);
    let pending = get(&a.db.lock().unwrap(), &id).unwrap();
    assert_eq!(pending["enabled"], true);
    assert!(pending["last_run_at"].is_null());
    a.db.lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_one_off_stop")
        .unwrap();

    let Json(started) = run_now(State(a.clone()), HeaderMap::new(), Path(id.clone()))
        .await
        .unwrap();
    assert_eq!(started["started"], true);
    wait_workers(&a).await;
    let routine = get(&a.db.lock().unwrap(), &id).unwrap();
    assert_eq!(routine["enabled"], false);
    assert!(routine["last_run_at"].as_i64().unwrap() < at);

    let resumed = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            enabled: Some(true),
            ..Default::default()
        }),
    )
    .await;
    assert!(resumed.is_err());
    let repeated = run_now(State(a.clone()), HeaderMap::new(), Path(id)).await;
    assert!(matches!(repeated, Err(ApiError(StatusCode::CONFLICT, _))));
    tick(&a, at).unwrap();
    assert_eq!(task_count(), 1);
}

#[tokio::test]
async fn a_finished_one_off_given_a_new_time_is_on_again() {
    let a = fixture();
    let at = future_local_time(7200);
    for again in [
        json!({"at":at}),
        json!({"schedule":"0 9 * * *"}),
        json!({"watch":"mine/产品"}),
    ] {
        let made = post(&a, json!({"bot_id":"b","name":"n","prompt":"p","at":at}))
            .await
            .unwrap();
        let id = made["id"].as_str().unwrap();
        // One its owner paused before it ran stays paused.
        change(&a, id, json!({"enabled":false})).await.unwrap();
        let moved = change(&a, id, json!({"at":at})).await.unwrap();
        assert_eq!(moved["enabled"], false);
        change(&a, id, json!({"enabled":true})).await.unwrap();

        fired(&a, id, crate::time_util::now());
        let renamed = change(&a, id, json!({"name":"m"})).await.unwrap();
        assert_eq!(renamed["enabled"], false);
        let moved = change(&a, id, again.clone()).await.unwrap();
        assert_eq!(moved["enabled"], true, "{again}");
    }
}
#[test]
fn a_one_off_time_is_read_in_local_time() {
    let at = super::cron::at("2031-03-04 09:05", None).unwrap();
    assert_eq!(super::cron::clock(at, None), "3月4日 09:05");
    for bad in [
        "2031-02-31 09:00",
        "2031-03-04",
        "9:00 2031-03-04",
        "2031-13-01 09:00",
    ] {
        assert!(super::cron::at(bad, None).is_err(), "{bad}");
    }
    let a = fixture();
    let c = a.db.lock().unwrap();
    assert!(create_once(&c, "b", "x", "2001-01-01 09:00", "p", false, None).is_err());
}
/// Instants in and instants out: the clock of the machine the test runs on has no part in it.
#[test]
fn a_schedule_follows_the_clock_of_its_zone_through_clock_changes() {
    let utc = |text: &str| crate::time_util::unix(text).unwrap();
    for (name, schedule, from, runs) in [
        (
            "Asia/Tokyo",
            "0 9 * * *",
            "2027-06-30T12:00:00Z",
            ["2027-07-01T00:00:00Z", "2027-07-02T00:00:00Z"],
        ),
        // Eight on a Monday there is still Sunday in UTC.
        (
            "Asia/Tokyo",
            "0 8 * * 1",
            "2027-07-01T00:00:00Z",
            ["2027-07-04T23:00:00Z", "2027-07-11T23:00:00Z"],
        ),
        // New York's clocks go forward on 14 March, past 2:30, and back on 7 November, through
        // 1:30 twice.
        (
            "America/New_York",
            "0 9 * * *",
            "2027-03-13T12:00:00Z",
            ["2027-03-13T14:00:00Z", "2027-03-14T13:00:00Z"],
        ),
        (
            "America/New_York",
            "30 2 * * *",
            "2027-03-13T12:00:00Z",
            ["2027-03-14T07:00:00Z", "2027-03-15T06:30:00Z"],
        ),
        (
            "America/New_York",
            "0 9 * * *",
            "2027-11-06T12:00:00Z",
            ["2027-11-06T13:00:00Z", "2027-11-07T14:00:00Z"],
        ),
        (
            "America/New_York",
            "30 1 * * *",
            "2027-11-06T12:00:00Z",
            ["2027-11-07T05:30:00Z", "2027-11-08T06:30:00Z"],
        ),
    ] {
        let zone = zone(name).unwrap();
        let first = next_after(schedule, utc(from), Some(&zone)).unwrap();
        let second = next_after(schedule, first, Some(&zone)).unwrap();
        assert_eq!(
            [first, second].map(crate::time_util::rfc3339),
            runs,
            "{schedule} in {name}"
        );
    }
}
/// A country can change its clocks at short notice, and the system knows before a release here does.
#[test]
fn a_zone_goes_by_the_rules_of_the_system_first() {
    // The rules are looked for once for the whole process, so a child has some of its own.
    if std::env::var_os("GENMUBOT_TEST_ZONES").is_none() {
        let rules = tempfile::tempdir().unwrap();
        // A zone file that puts Tokyo three hours behind UTC.
        let part = [
            &b"TZif2"[..],
            &[0; 31],
            &[0, 0, 0, 1, 0, 0, 0, 4],
            &(-3 * 3600_i32).to_be_bytes(),
            &[0; 2],
            b"-03\0",
        ]
        .concat();
        let file = [&part[..], &part, b"\n<-03>3\n"].concat();
        std::fs::create_dir(rules.path().join("Asia")).unwrap();
        std::fs::write(rules.path().join("Asia/Tokyo"), file).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("a_zone_goes_by_the_rules_of_the_system_first")
            .env("GENMUBOT_TEST_ZONES", "1")
            .env("TZDIR", rules.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    // Eight in the morning in UTC.
    let clock = |name: &str| zone(name).map(|zone| cron::clock(1_800_000_000, Some(&zone)));
    assert_eq!(clock("Asia/Tokyo").as_deref(), Some("1月15日 05:00"));
    // A system may leave out the old names some devices still give.
    assert_eq!(clock("Asia/Calcutta").as_deref(), Some("1月15日 13:30"));
    assert_eq!(clock("Mars/Olympus"), None);
}
#[test]
fn a_one_off_time_is_read_on_the_clock_of_its_zone() {
    let utc = |text: &str| crate::time_util::unix(text).unwrap();
    for (name, text, expected) in [
        (
            "Asia/Tokyo",
            "2027-07-01 17:00",
            Some("2027-07-01T08:00:00Z"),
        ),
        (
            "America/New_York",
            "2027-07-01 17:00",
            Some("2027-07-01T21:00:00Z"),
        ),
        (
            "America/New_York",
            "2027-01-04 17:00",
            Some("2027-01-04T22:00:00Z"),
        ),
        // The clocks skip this time, and show the next one twice.
        ("America/New_York", "2027-03-14 02:30", None),
        (
            "America/New_York",
            "2027-11-07 01:30",
            Some("2027-11-07T05:30:00Z"),
        ),
    ] {
        let zone = zone(name).unwrap();
        let at = super::cron::at(text, Some(&zone)).ok();
        assert_eq!(at, expected.map(utc), "{text} in {name}");
    }
    let new_york = zone("America/New_York").unwrap();
    let five = utc("2027-07-01T21:00:00Z");
    assert_eq!(super::cron::clock(five, Some(&new_york)), "7月1日 17:00");
    // At three there, five is still to come, though UTC is past it.
    assert_eq!(
        validate_once("2027-07-01 17:00", five - 7200, Some(&new_york)).unwrap(),
        five
    );
}
/// One zone on each side of UTC: at least one is not this machine's.
#[tokio::test]
async fn a_routine_keeps_its_zone_when_an_older_app_edits_it() {
    let a = fixture();
    for name in ["Asia/Tokyo", "America/Bogota"] {
        let zone = zone(name).unwrap();
        let shown =
            |routine: &Value| cron::clock(routine["next_run_at"].as_i64().unwrap(), Some(&zone));
        let made = post(
            &a,
            json!({"bot_id":"b","name":"晨报","prompt":"看邮件","schedule":"0 9 * * *","time_zone":name}),
        )
        .await
        .unwrap();
        assert_eq!(made["time_zone"], name);
        assert!(shown(&made).ends_with(" 09:00"), "{name}: {made}");
        let id = made["id"].as_str().unwrap();

        // No older app names a zone. A change of something else moves no run.
        let renamed = change(&a, id, json!({"name":"日报"})).await.unwrap();
        assert_eq!(renamed["time_zone"], name);
        assert_eq!(renamed["next_run_at"], made["next_run_at"]);
        let moved = change(&a, id, json!({"schedule":"30 18 * * *"}))
            .await
            .unwrap();
        assert_eq!(moved["time_zone"], name);
        assert!(shown(&moved).ends_with(" 18:30"), "{name}: {moved}");
        change(&a, id, json!({"enabled":false})).await.unwrap();
        let resumed = change(&a, id, json!({"enabled":true})).await.unwrap();
        assert!(shown(&resumed).ends_with(" 18:30"), "{name}: {resumed}");

        let slot = resumed["next_run_at"].as_i64().unwrap();
        assert_eq!(next_of(&resumed, slot + 3600).unwrap(), slot + 86400);
        // An hour late, the Bot hears of the slot on the clock its owner set it by.
        {
            let mut c = a.db.lock().unwrap();
            fire(&a, &mut c, &resumed, slot + 3600, 3600).unwrap();
            let prompt: String = c
                .query_row(
                    "SELECT t.prompt FROM tasks t JOIN bot_messages m ON m.task_id=t.id WHERE m.request_id=?1",
                    [format!("routine:{id}:{}", slot + 3600)],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(prompt.contains(" 18:30 运行"), "{name}: {prompt}");
        }

        // Two hours from now, later today for most of the day.
        let at = (crate::time_util::now() + 7200) / 60 * 60;
        let there = jiff::Timestamp::from_second(at)
            .unwrap()
            .to_zoned(zone.clone());
        let text = there.strftime("%Y-%m-%d %H:%M").to_string();
        let once = change(&a, id, json!({"at":text})).await.unwrap();
        assert_eq!(once["time_zone"], name);
        assert_eq!(once["next_run_at"], at);
        let once = post(
            &a,
            json!({"bot_id":"b","name":"提醒","prompt":"开会","at":text,"time_zone":name}),
        )
        .await
        .unwrap();
        assert_eq!(once["next_run_at"], at);
    }

    // A newer app moves a routine to the zone it names. One this server does not know would run
    // at another time than the owner set, so it is refused.
    let made = post(
        &a,
        json!({"bot_id":"b","name":"n","prompt":"p","schedule":"0 9 * * *","time_zone":"Asia/Tokyo"}),
    )
    .await
    .unwrap();
    let id = made["id"].as_str().unwrap();
    let moved = change(
        &a,
        id,
        json!({"schedule":"0 9 * * *","time_zone":"America/Bogota"}),
    )
    .await
    .unwrap();
    assert_eq!(moved["time_zone"], "America/Bogota");
    let unknown = json!({"schedule":"0 7 * * *","time_zone":"Mars/Olympus"});
    let refused = change(&a, id, unknown).await.unwrap_err();
    assert_eq!(refused.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&a.db.lock().unwrap(), id).unwrap(), moved);
    let refused = post(
        &a,
        json!({"bot_id":"b","name":"n","prompt":"p","schedule":"0 7 * * *","time_zone":"Mars/Olympus"}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, StatusCode::BAD_REQUEST);
}
#[tokio::test]
async fn a_routine_without_a_zone_stays_on_this_machines_clock() {
    let a = fixture();
    {
        let c = a.db.lock().unwrap();
        // A database written before routines had zones.
        c.execute_batch(
            "DROP TABLE routine_zones;
             INSERT INTO routines(id,bot_id,name,schedule,prompt,enabled,next_run_at)
                 VALUES('old','b','晨报','0 9 * * *','看邮件',0,0);",
        )
        .unwrap();
        init_db(&c).unwrap();
        init_db(&c).unwrap();
        assert!(!c
            .column_exists(Some("main"), "routines", "time_zone")
            .unwrap());
        assert_eq!(get(&c, "old").unwrap()["time_zone"], Value::Null);
    }
    let shown = |routine: &Value| cron::clock(routine["next_run_at"].as_i64().unwrap(), None);
    let resumed = change(&a, "old", json!({"enabled":true})).await.unwrap();
    assert!(shown(&resumed).ends_with(" 09:00"), "{resumed}");
    let moved = change(&a, "old", json!({"schedule":"30 18 * * *"}))
        .await
        .unwrap();
    assert_eq!(moved["time_zone"], Value::Null);
    assert!(shown(&moved).ends_with(" 18:30"), "{moved}");
    let made = post(
        &a,
        json!({"bot_id":"b","name":"n","prompt":"p","schedule":"30 18 * * *"}),
    )
    .await
    .unwrap();
    assert_eq!(made["time_zone"], Value::Null);
    assert_eq!(made["next_run_at"], moved["next_run_at"]);
}
#[tokio::test]
async fn a_zone_and_its_routine_commit_and_disappear_together() {
    let a = fixture();
    let tokyo = zone("Asia/Tokyo").unwrap();
    let make = || {
        create_in(
            &a.db(),
            "b",
            "Report",
            "0 9 * * *",
            "Review",
            false,
            Some(&tokyo),
        )
    };
    let refuse = || {
        a.db()
            .execute_batch(
                "CREATE TRIGGER refuse_zone BEFORE INSERT ON routine_zones
            BEGIN SELECT RAISE(ABORT,'fixture'); END;",
            )
            .unwrap();
    };

    // A Bot calls create_in directly, outside the transaction used by the HTTP route.
    refuse();
    assert!(make().is_err());
    assert!(list(&a.db(), "b").unwrap()["routines"]
        .as_array()
        .unwrap()
        .is_empty());
    a.db().execute_batch("DROP TRIGGER refuse_zone").unwrap();
    let made = make().unwrap();
    let id = made["id"].as_str().unwrap();
    init(&a.db()).unwrap();
    let before = get(&a.db(), id).unwrap();
    assert_eq!(before["time_zone"], "Asia/Tokyo");

    refuse();
    assert!(change(
        &a,
        id,
        json!({"schedule":"0 10 * * *","time_zone":"America/Bogota"})
    )
    .await
    .is_err());
    let c = a.db();
    assert_eq!(get(&c, id).unwrap(), before);
    assert_eq!(remove(&c, "b", id).unwrap()["deleted"], true);
    assert!(!c
        .prepare("SELECT 1 FROM routine_zones")
        .unwrap()
        .exists([])
        .unwrap());
}
#[tokio::test]
async fn a_panic_holding_the_database_does_not_stop_the_scheduler() {
    let a = fixture();
    let db = a.db.clone();
    let _ = std::thread::spawn(move || {
        let _held = db.lock().unwrap();
        panic!("a request went wrong");
    })
    .join();
    assert!(a.db.is_poisoned());
    tick(&a, crate::time_util::now()).unwrap();
    approvals::sweep_app(&a).unwrap();
    assert!(!a.db.is_poisoned());
}
#[tokio::test]
async fn a_retired_scheduler_leaves_due_slots_for_the_next_backend() {
    let a = fixture();
    let id = made(&a);
    let due = get(&a.db.lock().unwrap(), &id).unwrap();
    let at = due["next_run_at"].as_i64().unwrap() + 3600;
    let mut headers = HeaderMap::new();
    headers.insert("host", format!("localhost:{}", port()).parse().unwrap());
    let Json(retired) = retire(
        State(a.clone()),
        headers,
        axum::extract::Query(Default::default()),
    )
    .await
    .unwrap();
    assert_eq!(retired["retired"], true);

    tick(&a, at).unwrap();
    assert_eq!(get(&a.db.lock().unwrap(), &id).unwrap(), due);
}
#[tokio::test]
async fn only_a_successful_quiet_sentinel_hides_a_run() {
    let a = fixture();
    let id = create(
        &a.db.lock().unwrap(),
        "b",
        "Check",
        "* * * * *",
        "check",
        true,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cases = [
        ("failed", SILENT, false),
        (
            "completed",
            "There is a problem; do not reply [[nothing-to-report]]",
            false,
        ),
        ("completed", " \n[[nothing-to-report]]\n", true),
    ];
    for (at, (status, text, silent)) in cases.iter().enumerate() {
        let mut c = a.db.lock().unwrap();
        let routine = get(&c, &id).unwrap();
        fire(&a, &mut c, &routine, at as i64, 0).unwrap();
        let task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id=?1",
                [format!("routine:{id}:{at}")],
                |r| r.get(0),
            )
            .unwrap();
        event(
            &c,
            &task,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":text}}),
        )
        .unwrap();
        c.execute(
            "UPDATE tasks SET status=?2 WHERE id=?1",
            params![task, status],
        )
        .unwrap();
        assert_eq!(settle(&c, &task, "codex").unwrap(), *silent);
        let count: i64 = c
            .query_row(
                "SELECT count(*) FROM bot_chat_entries WHERE task_id=?1",
                [&task],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count == 0, *silent);
    }
    let shown = runs(State(a), HeaderMap::new(), Path(id)).await.unwrap();
    let rows = shown["runs"].as_array().unwrap();
    assert_eq!(rows[0]["status"], "silent");
    assert_eq!(rows[1]["status"], "completed");
    assert_eq!(rows[2]["status"], "failed");
}
#[tokio::test]
async fn pausing_stops_firing_and_resuming_skips_missed_slots() {
    let a = fixture();
    let made = create(
        &a.db.lock().unwrap(),
        "b",
        "晨报",
        "* * * * *",
        "看邮件",
        false,
    )
    .unwrap();
    let id = made["id"].as_str().unwrap().to_string();
    let _ = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            enabled: Some(false),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    tick(&a, crate::time_util::now() + 3600).unwrap();
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    let resumed = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            enabled: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(resumed["next_run_at"].as_i64().unwrap() > crate::time_util::now() - 1);
    let gone = delete_route(State(a), HeaderMap::new(), Path(id))
        .await
        .unwrap();
    assert_eq!(gone["deleted"], true);
}

#[tokio::test]
async fn a_watching_routine_wakes_once_for_what_others_change_in_its_folder() {
    let mut a = fixture();
    let dir = tempfile::tempdir().unwrap();
    a.space = Arc::new(space::Hub::new(
        dir.path().join("Genmubot"),
        dir.path().join("files"),
    ));
    std::fs::create_dir_all(dir.path().join("Genmubot/客户")).unwrap();
    let id = create_watch(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "回咨询",
        "mine/客户",
        "回复新的咨询",
        true,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(create_watch(&a, &a.db.lock().unwrap(), "b", "x", "bots/b", "p", false).is_err());
    let due = |a: &App| {
        get(&a.db.lock().unwrap(), &id).unwrap()["next_run_at"]
            .as_i64()
            .unwrap()
    };
    let asked = |a: &App| -> Vec<String> {
        let c = a.db.lock().unwrap();
        let mut q = c
            .prepare("SELECT t.prompt FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.request_id LIKE 'routine:%' ORDER BY m.rowid")
            .unwrap();
        q.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let at = crate::time_util::now();

    // The Bot's own writes, and what is outside the folder, wake nothing.
    let own = space::live::ChangeAuthor::Bot {
        id: "b".into(),
        name: "小明".into(),
    };
    space::tools::write(&a, "客户/回复.md", "好的", None, own.clone()).unwrap();
    space::tools::write(&a, "别的/笔记.md", "x", None, "小明").unwrap();
    tick(&a, at).unwrap();
    assert_eq!(due(&a), IDLE);
    // Nor does the Bot's next write after someone saved nothing new.
    space::tools::write(&a, "客户/回复.md", "好的", None, "小红").unwrap();
    space::tools::write(&a, "客户/回复.md", "好的。", None, own.clone()).unwrap();
    tick(&a, at).unwrap();
    assert_eq!(due(&a), IDLE);

    // Someone else's change waits a minute for the ones after it, then runs once.
    space::tools::write(&a, "客户/咨询.md", "价格多少？", None, "小明").unwrap();
    tick(&a, at).unwrap();
    assert_eq!(due(&a), at + 60);
    a.space.live.touched("mine/客户/合同.pdf");
    tick(&a, at + 20).unwrap();
    assert_eq!(due(&a), at + 60);
    assert!(asked(&a).is_empty());
    tick(&a, at + 60).unwrap();
    assert_eq!(due(&a), IDLE);
    let said = asked(&a);
    assert_eq!(said.len(), 1);
    assert!(said[0].contains("「客户」"), "{}", said[0]);
    assert!(said[0].contains("- 客户/咨询.md（小明）"), "{}", said[0]);
    assert!(said[0].contains("- 客户/合同.pdf\n"), "{}", said[0]);
    assert!(said[0].contains("\n\n回复新的咨询"), "{}", said[0]);

    // Changed again while that run still waits its turn: tried each minute until it may run.
    space::tools::write(&a, "客户/咨询.md", "价格多少？还有运费？", None, "小明").unwrap();
    tick(&a, at + 70).unwrap();
    tick(&a, at + 130).unwrap();
    assert_eq!(due(&a), at + 190);
    assert_eq!(asked(&a).len(), 1);
    // Kept in the database, so a restart in between still tells it.
    let kept: String =
        a.db.lock()
            .unwrap()
            .query_row("SELECT pending FROM routine_watch", [], |r| r.get(0))
            .unwrap();
    assert!(kept.contains("客户/咨询.md"), "{kept}");
    // Once it may, it is still told what changed while it waited.
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed'", [])
        .unwrap();
    tick(&a, at + 190).unwrap();
    let said = asked(&a);
    assert_eq!(said.len(), 2);
    assert!(said[1].contains("- 客户/咨询.md（小明）"), "{}", said[1]);
    // A file moved in from elsewhere counts as new too.
    a.db.lock()
        .unwrap()
        .execute("UPDATE tasks SET status='completed'", [])
        .unwrap();
    let moved =
        serde_json::from_value(json!({"path": "mine/别的/笔记.md", "to": "mine/客户"})).unwrap();
    let _ = space::move_to(State(a.clone()), Json(moved)).await.unwrap();
    tick(&a, at + 200).unwrap();
    tick(&a, at + 260).unwrap();
    let said = asked(&a);
    assert_eq!(said.len(), 3);
    assert!(said[2].contains("- 客户/笔记.md\n"), "{}", said[2]);
    // Run by hand before the minute is up, it has told the change: no second run for nothing.
    let done = |a: &App| {
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='completed'", [])
            .unwrap();
    };
    done(&a);
    space::tools::write(&a, "客户/咨询.md", "价格？", None, "小明").unwrap();
    tick(&a, at + 270).unwrap();
    assert_eq!(due(&a), at + 330);
    let _ = run_now(State(a.clone()), HeaderMap::new(), Path(id.clone()))
        .await
        .unwrap();
    assert_eq!(due(&a), IDLE);
    done(&a);
    tick(&a, at + 330).unwrap();
    let said = asked(&a);
    assert_eq!(said.len(), 4);
    assert!(said[3].contains("- 客户/咨询.md（小明）"), "{}", said[3]);
    // The next change still wakes it.
    space::tools::write(&a, "客户/咨询.md", "运费？", None, "小明").unwrap();
    tick(&a, at + 340).unwrap();
    assert_eq!(due(&a), at + 400);
    // A clock routine still needs its clock.
    assert!(create(&a.db.lock().unwrap(), "b", "x", " ", "p", false).is_err());

    // Resumed, it waits for a change again; deleted, nothing of it stays.
    let c = a.db.lock().unwrap();
    assert_eq!(list(&c, "b").unwrap()["routines"][0]["watch"], "mine/客户");
    remove(&c, "b", &id).unwrap();
    let left: i64 = c
        .query_row("SELECT COUNT(*) FROM routine_watch", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn watch_matches_author_by_id_and_never_swallows_external_or_unnamed_edits() {
    use base64::{engine::general_purpose::STANDARD as B64, Engine};

    let mut a = fixture();
    let dir = tempfile::tempdir().unwrap();
    a.space = Arc::new(space::Hub::new(
        dir.path().join("Genmubot"),
        dir.path().join("files"),
    ));
    std::fs::create_dir_all(dir.path().join("Genmubot/客户")).unwrap();
    let id = create_watch(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "盯客户",
        "mine/客户",
        "处理客户资料变化",
        false,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let due = |a: &App| {
        get(&a.db.lock().unwrap(), &id).unwrap()["next_run_at"]
            .as_i64()
            .unwrap()
    };
    let asked = |a: &App| -> Vec<String> {
        let c = a.db.lock().unwrap();
        let mut q = c
            .prepare("SELECT t.prompt FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.request_id LIKE 'routine:%' ORDER BY m.rowid")
            .unwrap();
        q.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let complete_all = |a: &App| {
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='completed'", [])
            .unwrap();
    };
    let at = crate::time_util::now();

    // (b) The watching Bot's own edit does not wake itself even after being renamed.
    a.db.lock()
        .unwrap()
        .execute("UPDATE bots SET name='改名后' WHERE id='b'", [])
        .unwrap();
    space::tools::write(
        &a,
        "客户/自写.md",
        "自己写的",
        None,
        space::live::ChangeAuthor::Bot {
            id: "b".into(),
            name: "改名后".into(),
        },
    )
    .unwrap();
    tick(&a, at).unwrap();
    assert_eq!(due(&a), IDLE);

    // (a) Another Bot with the SAME display name as the watching Bot DOES wake the watch.
    space::tools::write(
        &a,
        "客户/同名Bot.md",
        "另一个同名Bot写的",
        None,
        space::live::ChangeAuthor::Bot {
            id: "b2".into(),
            name: "改名后".into(),
        },
    )
    .unwrap();
    // And a human with the SAME display name DOES wake the watch.
    space::tools::write(&a, "客户/同名的人.md", "同名人类写的", None, "改名后").unwrap();
    tick(&a, at + 20).unwrap();
    assert_eq!(due(&a), at + 80);
    tick(&a, at + 80).unwrap();
    let said = asked(&a);
    assert_eq!(said.len(), 1);
    assert!(
        said[0].contains("- 客户/同名Bot.md（改名后）"),
        "{}",
        said[0]
    );
    assert!(
        said[0].contains("- 客户/同名的人.md（改名后）"),
        "{}",
        said[0]
    );
    complete_all(&a);

    // (c1) External file edit (merge_outside) in the SAME tick window after the watching Bot's edit
    // is NOT swallowed, and does not blame the Bot itself.
    space::tools::write(
        &a,
        "客户/外部改.md",
        "bot先写",
        None,
        space::live::ChangeAuthor::Bot {
            id: "b".into(),
            name: "改名后".into(),
        },
    )
    .unwrap();
    std::fs::write(
        dir.path().join("Genmubot/客户/外部改.md"),
        "外部程序接着改了",
    )
    .unwrap();
    a.space.live.flush();
    tick(&a, at + 100).unwrap();
    assert_eq!(due(&a), at + 160);
    tick(&a, at + 160).unwrap();
    let said = asked(&a);
    assert_eq!(said.len(), 2);
    assert!(said[1].contains("- 客户/外部改.md\n"), "{}", said[1]);
    assert!(!said[1].contains("改名后"), "{}", said[1]);
    complete_all(&a);

    // (c2) Unnamed live viewer edit (post with empty name) in the SAME tick window after the
    // watching Bot's edit is NOT swallowed either.
    space::tools::write(
        &a,
        "客户/无名改.md",
        "bot先写",
        None,
        space::live::ChangeAuthor::Bot {
            id: "b".into(),
            name: "改名后".into(),
        },
    )
    .unwrap();
    let session = a.space.live.get("mine/客户/无名改.md").unwrap();
    let viewer = space::live::Viewer::new(None, "c1", "").unwrap();
    let joined = session.join(&viewer);
    let doc = genmubot_collab::yrs::Doc::new();
    let initial = B64.decode(joined["state"].as_str().unwrap()).unwrap();
    genmubot_collab::apply(&doc, &initial).unwrap();
    let delta = genmubot_collab::set(&doc, genmubot_collab::Kind::Page, "无名访客接着改").unwrap();
    let post: space::live::Post = serde_json::from_value(json!({
        "generation": joined["generation"],
        "update": B64.encode(&delta),
    }))
    .unwrap();
    let _ = session.post(&viewer, post).unwrap();
    a.space.live.flush();
    tick(&a, at + 180).unwrap();
    assert_eq!(due(&a), at + 240);
    tick(&a, at + 240).unwrap();
    let said = asked(&a);
    assert_eq!(said.len(), 3);
    assert!(said[2].contains("- 客户/无名改.md\n"), "{}", said[2]);
    assert!(!said[2].contains("（）"), "{}", said[2]);
    assert!(!said[2].contains("改名后"), "{}", said[2]);
}

#[tokio::test]
async fn create_watch_and_watch_route_reject_special_and_room_bots() {
    let a = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('cat','小猫','codex','/tmp')",
            [],
        )
        .unwrap();
        crate::settings::set(&c, "cat_bot", "cat").unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('room1','项目群',?1,'')",
            [rooms::PROVIDER],
        )
        .unwrap();
        assert!(create_watch(&a, &c, "cat", "盯资料", "mine/客户", "处理", false).is_err());
        assert!(create_watch(&a, &c, "room1", "盯资料", "mine/客户", "处理", false).is_err());
    }
    for bot in ["cat", "room1"] {
        let err = watch_route(
            State(a.clone()),
            Path(bot.into()),
            HeaderMap::new(),
            Json(Watch {
                name: "盯资料".into(),
                watch: "mine/客户".into(),
                prompt: "处理".into(),
                quiet: true,
                now: true,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST, "{bot}: {err:?}");
    }
    let c = a.db.lock().unwrap();
    assert_eq!(
        c.query_row("SELECT COUNT(*) FROM routines", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        c.query_row("SELECT COUNT(*) FROM routine_watch", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

fn future_local_time(offset_secs: i64) -> String {
    let target = crate::time_util::now() + offset_secs;
    // SAFETY: an all-zero libc::tm is valid, and localtime_r/localtime_s only write into the
    // `tm` we pass, reading `time`; both are live locals.
    let t = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let time = target as libc::time_t;
        #[cfg(unix)]
        libc::localtime_r(&time, &mut tm);
        #[cfg(windows)]
        libc::localtime_s(&mut tm, &time);
        tm
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min
    )
}

#[tokio::test]
async fn create_route_creates_cron_once_and_watch_and_rejects_invalid_payloads() {
    let a = fixture();
    let future = future_local_time(7200);

    // Cron
    let Json(cron_r) = create_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "每日汇总".into(),
            schedule: Some("0 9 * * *".into()),
            at: None,
            watch: None,
            time_zone: None,
            prompt: "汇总今日进展".into(),
            quiet: true,
            now: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(cron_r["bot_id"], "b");
    assert_eq!(cron_r["name"], "每日汇总");
    assert_eq!(cron_r["schedule"], "0 9 * * *");
    assert_eq!(cron_r["quiet"], true);
    assert_eq!(cron_r["enabled"], true);
    assert_eq!(cron_r["watch"], Value::Null);
    assert!(cron_r["next_run_at"].as_i64().unwrap() > crate::time_util::now());

    // @once
    let Json(once_r) = create_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "定时提醒".into(),
            schedule: Some("   ".into()),
            at: Some(future.clone()),
            watch: None,
            time_zone: None,
            prompt: "提醒我开会".into(),
            quiet: false,
            now: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(once_r["schedule"], ONCE);
    assert_eq!(once_r["watch"], Value::Null);
    assert!(once_r["next_run_at"].as_i64().unwrap() > crate::time_util::now());

    // watch mine/ (including now: true)
    let Json(watch_mine) = create_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "盯个人资料".into(),
            schedule: None,
            at: None,
            watch: Some("mine/客户".into()),
            time_zone: None,
            prompt: "检查客户变动".into(),
            quiet: false,
            now: true,
        }),
    )
    .await
    .unwrap();
    assert_eq!(watch_mine["schedule"], "");
    assert_eq!(watch_mine["watch"], "mine/客户");
    assert_eq!(watch_mine["next_run_at"], IDLE);
    assert!(watch_mine["last_run_at"].is_i64());
    wait_workers(&a).await;

    // Invalid payloads
    let invalid_cases = vec![
        // Missing all triggers
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "无触发".into(),
            schedule: None,
            at: None,
            watch: None,
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        // Multiple triggers
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "冲突触发".into(),
            schedule: Some("0 9 * * *".into()),
            at: Some(future.clone()),
            watch: None,
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        // Bad cron
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "坏规则".into(),
            schedule: Some("not a cron".into()),
            at: None,
            watch: None,
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        // Impossible cron (Feb 31)
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "不可能日期".into(),
            schedule: Some("0 0 31 2 *".into()),
            at: None,
            watch: None,
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        // Past @once
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "过去时间".into(),
            schedule: None,
            at: Some("2020-01-01 09:00".into()),
            watch: None,
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        // Disallowed watch prefixes (files/, other/, mine/bots, mine/Bot)
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "公司资料只读路径".into(),
            schedule: None,
            at: None,
            watch: Some("files/销售".into()),
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "越权路径".into(),
            schedule: None,
            at: None,
            watch: Some("other/x".into()),
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "Bot目录小写".into(),
            schedule: None,
            at: None,
            watch: Some("mine/bots".into()),
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "Bot目录".into(),
            schedule: None,
            at: None,
            watch: Some("mine/Bot/x".into()),
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        // Empty name
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "  ".into(),
            schedule: Some("0 9 * * *".into()),
            at: None,
            watch: None,
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        },
        // Empty prompt
        CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "空指令".into(),
            schedule: Some("0 9 * * *".into()),
            at: None,
            watch: None,
            time_zone: None,
            prompt: " ".into(),
            quiet: false,
            now: false,
        },
    ];
    for req in invalid_cases {
        let err = create_route(State(a.clone()), HeaderMap::new(), Json(req))
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST, "{err:?}");
    }

    // Unknown bot returns 404
    let missing = create_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(CreateRoutine {
            report: None,
            bot_id: "no-such-bot".into(),
            name: "测试".into(),
            schedule: Some("0 9 * * *".into()),
            at: None,
            watch: None,
            time_zone: None,
            prompt: "p".into(),
            quiet: false,
            now: false,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn patch_updates_name_prompt_schedule_at_watch_enabled_and_quiet() {
    let a = fixture();
    let id = made(&a);
    let future = future_local_time(7200);
    let future2 = future_local_time(14400);

    // Edit name, prompt, quiet, schedule
    let Json(updated) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            name: Some("周报整理".into()),
            prompt: Some("整理本周重点".into()),
            schedule: Some("30 18 * * 5".into()),
            quiet: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated["name"], "周报整理");
    assert_eq!(updated["prompt"], "整理本周重点");
    assert_eq!(updated["schedule"], "30 18 * * 5");
    assert_eq!(updated["quiet"], true);
    assert_eq!(updated["watch"], Value::Null);

    // Switch to personal space watch, allowing whitespace-only other trigger consistently with POST
    let Json(watching) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            schedule: Some("   ".into()),
            watch: Some("mine/产品".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(watching["schedule"], "");
    assert_eq!(watching["watch"], "mine/产品");
    assert_eq!(watching["next_run_at"], IDLE);

    // Switch back to cron clears routine_watch
    let Json(back_cron) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            schedule: Some("0 9 * * *".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(back_cron["schedule"], "0 9 * * *");
    assert_eq!(back_cron["watch"], Value::Null);
    assert!(back_cron["next_run_at"].as_i64().unwrap() > crate::time_util::now());
    let watch_rows: i64 =
        a.db.lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM routine_watch WHERE routine_id=?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(watch_rows, 0);

    // Switch to @once, consume it, then reschedule + re-enable atomically
    let Json(once) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            at: Some(future),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(once["schedule"], ONCE);
    assert_eq!(once["last_run_at"], Value::Null);

    fired(&a, &id, crate::time_util::now());
    let consumed = get(&a.db.lock().unwrap(), &id).unwrap();
    assert_eq!(consumed["enabled"], false);
    assert!(consumed["last_run_at"].is_i64());

    let Json(rescheduled) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            at: Some(future2),
            enabled: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(rescheduled["enabled"], true);
    assert_eq!(rescheduled["schedule"], ONCE);
    assert_eq!(rescheduled["last_run_at"], Value::Null);

    // Conflicting triggers and invalid fields are rejected
    let conflict = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            schedule: Some("0 9 * * *".into()),
            watch: Some("mine/a".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(conflict.0, StatusCode::BAD_REQUEST);

    let bad_name = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            name: Some("".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_name.0, StatusCode::BAD_REQUEST);

    for bad_path in ["bots/b", "files/销售", "mine/bots", "mine/Bot"] {
        let bad_watch = set_enabled(
            State(a.clone()),
            HeaderMap::new(),
            Path(id.clone()),
            Json(Change {
                watch: Some(bad_path.into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_watch.0, StatusCode::BAD_REQUEST, "{bad_path}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn watch_rejects_files_bots_and_symlinks_while_allowing_mine() {
    use std::os::unix::fs::symlink;

    let mut a = fixture();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Genmubot");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(root.join("客户")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    symlink(&outside, root.join("link")).unwrap();
    a.space = Arc::new(space::Hub::new(root, dir.path().join("files")));

    let ok = create_watch(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "盯客户",
        "mine/客户",
        "检查",
        false,
    );
    assert!(ok.is_ok(), "{ok:?}");

    for rejected in [
        "files",
        "files/销售",
        "mine/bots",
        "mine/bots/a",
        "mine/Bot",
        "mine/link",
        "mine/link/secret.md",
    ] {
        let err = create_route(
            State(a.clone()),
            HeaderMap::new(),
            Json(CreateRoutine {
                report: None,
                bot_id: "b".into(),
                name: "拒绝路径".into(),
                schedule: None,
                at: None,
                watch: Some(rejected.into()),
                time_zone: None,
                prompt: "检查".into(),
                quiet: false,
                now: false,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST, "{rejected}: {err:?}");
    }
}

#[tokio::test]
async fn soft_deleted_bots_are_blocked_on_all_routine_routes_and_scheduler() {
    let mut a = fixture();
    let dir = tempfile::tempdir().unwrap();
    a.space = Arc::new(space::Hub::new(
        dir.path().join("Genmubot"),
        dir.path().join("files"),
    ));
    std::fs::create_dir_all(dir.path().join("Genmubot/客户")).unwrap();
    let cron_id = made(&a);
    let watch_id = create_watch(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "盯客户",
        "mine/客户",
        "检查",
        false,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let due_at = crate::time_util::now() + 3600;
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('b','2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
    }

    let err = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(cron_id.clone()),
        Json(Change {
            enabled: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    let err = run_now(State(a.clone()), HeaderMap::new(), Path(cron_id.clone()))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    let err = runs(State(a.clone()), HeaderMap::new(), Path(cron_id.clone()))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    let err = delete_route(State(a.clone()), HeaderMap::new(), Path(cron_id.clone()))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::NOT_FOUND);

    // Neither cron tick nor file-change notice wakes or fires a soft-deleted bot.
    a.space.live.touched("mine/客户/新.md");
    tick(&a, due_at).unwrap();
    tick(&a, due_at + 120).unwrap();
    let c = a.db.lock().unwrap();
    let tasks: i64 = c
        .query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tasks, 0);
    let pending: Option<String> = c
        .query_row(
            "SELECT pending FROM routine_watch WHERE routine_id=?1",
            [&watch_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(pending.is_none());
}

#[tokio::test]
async fn rooms_and_special_bots_are_rejected_and_filtered_out_of_all() {
    let a = fixture();
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('room1','项目群',?1,'')",
            [rooms::PROVIDER],
        )
        .unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('cat1','小猫','codex','/tmp')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO app_settings(key,value) VALUES('cat_bot','cat1')",
            [],
        )
        .unwrap();
        assert!(create(&c, "room1", "群定时", "0 9 * * *", "p", false).is_err());
        assert!(create_once(
            &c,
            "room1",
            "群单次",
            &future_local_time(3600),
            "p",
            false,
            None
        )
        .is_err());
    }

    for (schedule, at) in [
        (Some("0 9 * * *".into()), None),
        (None, Some(future_local_time(3600))),
    ] {
        let err = create_route(
            State(a.clone()),
            HeaderMap::new(),
            Json(CreateRoutine {
                report: None,
                bot_id: "room1".into(),
                name: "群任务".into(),
                schedule,
                at,
                watch: None,
                time_zone: None,
                prompt: "p".into(),
                quiet: false,
                now: false,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    // Legacy rows for rooms/special bots are excluded from all() and refused by PATCH/run_now.
    let (legacy_room, legacy_cat, normal) = {
        let c = a.db.lock().unwrap();
        let normal = create(&c, "b", "正常", "0 9 * * *", "p", false).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        c.execute(
            "INSERT INTO routines(id,bot_id,name,schedule,prompt,enabled,next_run_at) VALUES('r-room','room1','旧群任务','0 9 * * *','p',1,100)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO routines(id,bot_id,name,schedule,prompt,enabled,next_run_at) VALUES('r-cat','cat1','旧猫任务','0 9 * * *','p',1,100)",
            [],
        )
        .unwrap();
        ("r-room".to_owned(), "r-cat".to_owned(), normal)
    };

    let Json(overview) = all_route(State(a.clone()), HeaderMap::new()).await.unwrap();
    let ids: Vec<&str> = overview["routines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![normal.as_str()]);
    assert_eq!(overview["summary"]["total"], 1);

    let err = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(legacy_room.clone()),
        Json(Change {
            name: Some("改名".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);

    let err = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(legacy_cat),
        Json(Change {
            name: Some("改名".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);

    let err = run_now(State(a), HeaderMap::new(), Path(legacy_room))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn editing_already_enabled_watch_routine_preserves_pending_next_run_at() {
    let mut a = fixture();
    let dir = tempfile::tempdir().unwrap();
    a.space = Arc::new(space::Hub::new(
        dir.path().join("Genmubot"),
        dir.path().join("files"),
    ));
    std::fs::create_dir_all(dir.path().join("Genmubot/客户")).unwrap();
    let id = create_watch(
        &a,
        &a.db.lock().unwrap(),
        "b",
        "盯客户",
        "mine/客户",
        "原指令",
        false,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let at = crate::time_util::now();
    space::tools::write(&a, "客户/询价.md", "新询价", None, "小明").unwrap();
    tick(&a, at).unwrap();
    assert_eq!(
        get(&a.db.lock().unwrap(), &id).unwrap()["next_run_at"],
        at + 60
    );

    // Saving an edit with enabled: true and the same watch path preserves next_run_at and pending.
    let Json(updated) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.clone()),
        Json(Change {
            prompt: Some("新指令".into()),
            watch: Some("mine/客户".into()),
            enabled: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated["next_run_at"], at + 60);

    tick(&a, at + 60).unwrap();
    let prompt: String = a
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT t.prompt FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.request_id LIKE 'routine:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(prompt.contains("- 客户/询价.md（小明）"), "{prompt}");
    assert!(prompt.contains("\n\n新指令"), "{prompt}");
}

#[test]
fn impossible_cron_schedule_fails_fast() {
    let started = std::time::Instant::now();
    let result = next_after("0 0 31 2 *", crate::time_util::now(), None);
    let elapsed = started.elapsed();
    assert!(result.is_err());
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "impossible cron took {elapsed:?}"
    );
}

#[tokio::test]
async fn runs_includes_task_id_and_thread() {
    let a = fixture();
    let r_main = made(&a);
    let r_tab = made(&a);
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bot_threads(id,bot_id) VALUES('tab-routine','b')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO routine_threads(routine_id,thread_id) VALUES(?1,'tab-routine')",
            [&r_tab],
        )
        .unwrap();
    }
    let main_task = fired(&a, &r_main, 100);
    let tab_task = fired(&a, &r_tab, 200);

    let Json(main_runs) = runs(State(a.clone()), HeaderMap::new(), Path(r_main))
        .await
        .unwrap();
    let main_item = &main_runs["runs"].as_array().unwrap()[0];
    assert_eq!(main_item["task_id"], main_task);
    assert_eq!(main_item["thread"], "");
    assert_eq!(main_item["at"], 100);

    let Json(tab_runs) = runs(State(a), HeaderMap::new(), Path(r_tab)).await.unwrap();
    let tab_item = &tab_runs["runs"].as_array().unwrap()[0];
    assert_eq!(tab_item["task_id"], tab_task);
    assert_eq!(tab_item["thread"], "tab-routine");
    assert_eq!(tab_item["at"], 200);
}

#[tokio::test]
async fn retry_now_resumes_auto_paused_routine_and_runs_include_error_and_duration() {
    let a = fixture();
    let id = made(&a);
    for n in 1..=3 {
        let _ = failed(&a, &id, n * 60);
    }
    // Verify runs() surfaces failure error message and terminal duration metadata.
    let Json(history) = runs(State(a.clone()), HeaderMap::new(), Path(id.clone()))
        .await
        .unwrap();
    let items = history["runs"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["status"], "failed");
    assert!(
        items[0]["error"]
            .as_str()
            .is_some_and(|e| e.contains("Engine unavailable")),
        "expected failure error in runs history: {:?}",
        items[0]
    );
    assert!(items[0]["duration_ms"].as_i64().is_some());
    assert!(items[0]["finished_at"].as_i64().is_some());

    // Plain run_now still refuses auto-paused routines, whereas retry_now atomically resumes & runs.
    assert!(
        run_now(State(a.clone()), HeaderMap::new(), Path(id.clone()))
            .await
            .is_err()
    );
    let Json(retried) = retry_now(State(a.clone()), HeaderMap::new(), Path(id.clone()))
        .await
        .unwrap();
    assert_eq!(retried["started"], true);
    assert_eq!(retried["routine"]["enabled"], true);
    assert_eq!(retried["routine"]["failure_count"], 0);
    assert!(retried["routine"]["last_error"].is_null());
}

#[tokio::test]
async fn retry_now_guards_disabled_running_once_and_same_second_dedupe() {
    let a = fixture();

    // 1. Manually-disabled recurring routine is NOT silently re-enabled by retry_now.
    let manual_id = made(&a);
    a.db.lock()
        .unwrap()
        .execute("UPDATE routines SET enabled=0 WHERE id=?1", [&manual_id])
        .unwrap();
    let err = retry_now(State(a.clone()), HeaderMap::new(), Path(manual_id.clone()))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);
    assert_eq!(
        get(&a.db.lock().unwrap(), &manual_id).unwrap()["enabled"],
        false
    );
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );

    // 2. Already-running routine returns 409 Conflict without creating a duplicate task.
    let active_id = made(&a);
    let _running_task = fired(&a, &active_id, 100);
    let err = retry_now(State(a.clone()), HeaderMap::new(), Path(active_id.clone()))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);

    // 3. Failed @once routine clears last_run_at, resets failure_count, and enqueues a new run.
    let Json(once_created) = create_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(CreateRoutine {
            report: None,
            bot_id: "b".into(),
            name: "一次性汇报".into(),
            schedule: None,
            at: Some(future_local_time(3600)),
            watch: None,
            time_zone: None,
            prompt: "整理一次".into(),
            quiet: false,
            now: false,
        }),
    )
    .await
    .unwrap();
    let once_id = once_created["id"].as_str().unwrap().to_owned();
    let _ = failed(&a, &once_id, 200);
    let before_tasks: i64 =
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))
            .unwrap();
    let Json(once_retried) = retry_now(State(a.clone()), HeaderMap::new(), Path(once_id.clone()))
        .await
        .unwrap();
    assert_eq!(once_retried["started"], true);
    assert_eq!(once_retried["routine"]["failure_count"], 0);
    assert!(once_retried["routine"]["last_error"].is_null());
    assert_eq!(
        a.db.lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        before_tasks + 1
    );

    // 4. Same-second retries mint distinct request_ids (no dedupe) and runs() parses `at`.
    let rapid_id = made(&a);
    let _ = failed(&a, &rapid_id, 300);
    let Json(r1) = retry_now(State(a.clone()), HeaderMap::new(), Path(rapid_id.clone()))
        .await
        .unwrap();
    assert_eq!(r1["started"], true);
    // Mark that retry task completed so a second retry in the exact same second is eligible.
    {
        let c = a.db.lock().unwrap();
        let task_id: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE request_id LIKE ?1 ORDER BY rowid DESC LIMIT 1",
                [format!("routine:{rapid_id}:retry-%")],
                |r| r.get(0),
            )
            .unwrap();
        let _ = finish_task(&a, &c, &task_id, Err("still failing".into())).unwrap();
    }
    let Json(r2) = retry_now(State(a.clone()), HeaderMap::new(), Path(rapid_id.clone()))
        .await
        .unwrap();
    assert_eq!(r2["started"], true);
    let retry_reqs: Vec<String> = {
        let c = a.db.lock().unwrap();
        let mut stmt = c
            .prepare("SELECT request_id FROM bot_messages WHERE request_id LIKE ?1 ORDER BY rowid")
            .unwrap();
        let rows = stmt
            .query_map([format!("routine:{rapid_id}:retry-%")], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows
    };
    assert_eq!(retry_reqs.len(), 2, "{retry_reqs:?}");
    assert_ne!(retry_reqs[0], retry_reqs[1]);
    let Json(history) = runs(State(a), HeaderMap::new(), Path(rapid_id))
        .await
        .unwrap();
    let list = history["runs"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|item| item["at"].as_i64().is_some()));
}

/// A check named `name` that runs every minute and only speaks when there is news.
fn check(a: &App, name: &str) -> String {
    create(
        &a.db.lock().unwrap(),
        "b",
        name,
        "* * * * *",
        "看看有没有新消息",
        true,
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn tab_of(a: &App, task: &str) -> String {
    bot_workbench::thread_of(&a.db.lock().unwrap(), task).unwrap()
}
fn title_of(a: &App, tab: &str) -> Option<String> {
    a.db.lock()
        .unwrap()
        .query_row(
            "SELECT title FROM thread_meta WHERE thread_id=?1",
            [tab],
            |r| r.get(0),
        )
        .unwrap()
}
fn count(a: &App, sql: &str, params: impl rusqlite::Params) -> i64 {
    a.db.lock()
        .unwrap()
        .query_row(sql, params, |r| r.get(0))
        .unwrap()
}
/// Marks a run finished in `session`, the native session it started.
fn ran(a: &App, task: &str, session: &str) {
    let c = a.db.lock().unwrap();
    event(&c, task, "running", json!({"provider":"codex"})).unwrap();
    event(
        &c,
        task,
        "output",
        json!({"type":"thread.started","thread_id":session}),
    )
    .unwrap();
    c.execute("UPDATE tasks SET status='completed' WHERE id=?1", [task])
        .unwrap();
}
fn plan_of(a: &App, task: &str) -> bot_workbench::RunPlan {
    bot_workbench::plan_start(&a.db.lock().unwrap(), "b", task, None, None, None).unwrap()
}

#[test]
fn only_a_personal_bots_repeating_check_runs_in_a_tab_of_its_own() {
    let a = fixture();
    let mut at = 0;
    for kind in ["cron", "once", "watch"] {
        for quiet in [false, true] {
            at += 100;
            let name = format!("{kind} {quiet}");
            let id = {
                let c = a.db.lock().unwrap();
                let made = if kind == "once" {
                    create_once(&c, "b", &name, &future_local_time(3600), "p", quiet, None)
                } else {
                    create(&c, "b", &name, "* * * * *", "p", quiet)
                }
                .unwrap()["id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                if kind == "watch" {
                    c.execute(
                        "UPDATE routines SET schedule='',next_run_at=?2 WHERE id=?1",
                        params![made, IDLE],
                    )
                    .unwrap();
                    c.execute(
                        "INSERT INTO routine_watch(routine_id,path) VALUES(?1,'mine/x')",
                        [&made],
                    )
                    .unwrap();
                }
                made
            };
            let tab = tab_of(&a, &fired(&a, &id, at));
            let own = quiet && kind != "once";
            assert_eq!(tab.starts_with("a-"), own, "{name}: {tab}");
            if !own {
                assert_eq!(tab, "", "{name}");
            }
            let rows = count(
                &a,
                "SELECT count(*) FROM routine_threads WHERE routine_id=?1",
                [&id],
            );
            assert_eq!(rows, own as i64, "{name}");
            if own {
                assert_eq!(title_of(&a, &tab), Some(name));
            }
        }
    }
    assert_eq!(count(&a, "SELECT count(*) FROM bot_threads", []), 2);
}

#[tokio::test]
async fn a_checks_tab_keeps_its_own_session_apart_from_the_main_one() {
    let a = fixture();
    let report = made(&a);
    let news = check(&a, "看新闻");
    let first_report = fired(&a, &report, 100);
    ran(&a, &first_report, "main-session");

    let first = fired(&a, &news, 200);
    let tab = tab_of(&a, &first);
    assert!(tab.starts_with("a-"), "{tab}");
    assert_eq!(title_of(&a, &tab).as_deref(), Some("看新闻"));
    let fresh = plan_of(&a, &first);
    assert!(fresh.resume_id.is_none() && fresh.handoff.is_none());

    // The next run goes on in the same tab and session.
    ran(&a, &first, "check-session");
    let second = fired(&a, &news, 300);
    assert_eq!(tab_of(&a, &second), tab);
    assert_eq!(count(&a, "SELECT count(*) FROM bot_threads", []), 1);
    assert_eq!(
        plan_of(&a, &second).resume_id.as_deref(),
        Some("check-session")
    );
    // A report still goes on in the main conversation's session.
    let second_report = fired(&a, &report, 400);
    assert_eq!(tab_of(&a, &second_report), "");
    assert_eq!(
        plan_of(&a, &second_report).resume_id.as_deref(),
        Some("main-session")
    );

    let Json(news_runs) = runs(State(a.clone()), HeaderMap::new(), Path(news))
        .await
        .unwrap();
    let news_runs = news_runs["runs"].as_array().unwrap();
    assert_eq!(news_runs.len(), 2);
    assert!(news_runs.iter().all(|run| run["thread"] == tab.as_str()));
    let Json(report_runs) = runs(State(a), HeaderMap::new(), Path(report))
        .await
        .unwrap();
    let report_runs = report_runs["runs"].as_array().unwrap();
    assert_eq!(report_runs.len(), 2);
    assert!(report_runs.iter().all(|run| run["thread"] == ""));
}

#[tokio::test]
async fn closing_a_checks_tab_moves_its_next_run_to_a_new_one() {
    let mut a = fixture();
    // Closing a tab looks for clones under the profile's home; keep that out of the real one.
    let home = tempfile::tempdir().unwrap();
    let mut profile = (*a.profile).clone();
    profile.home = home.path().to_owned();
    a.profile = Arc::new(profile);
    let id = check(&a, "看新闻");
    let first = fired(&a, &id, 100);
    let old = tab_of(&a, &first);
    ran(&a, &first, "check-session");
    let _ = bot_workbench::close_thread(
        State(a.clone()),
        Path(("b".into(), old.clone())),
        HeaderMap::new(),
    )
    .await
    .unwrap();

    let next = fired(&a, &id, 200);
    let tab = tab_of(&a, &next);
    assert!(tab.starts_with("a-") && tab != old, "{old} -> {tab}");
    assert_eq!(title_of(&a, &tab).as_deref(), Some("看新闻"));
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM routine_threads WHERE thread_id=?1",
            [&tab]
        ),
        1
    );
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM closed_bot_threads WHERE thread_id=?1",
            [&old]
        ),
        1
    );
    let plan = plan_of(&a, &next);
    assert!(plan.resume_id.is_none() && plan.handoff.is_none());
}

#[tokio::test]
async fn a_checks_tab_follows_the_routine_name_until_renamed_by_hand() {
    let a = fixture();
    // A name can hold control characters (`routine_create` takes them); a tab title cannot.
    let id = check(&a, "看\t新\n闻");
    let task = fired(&a, &id, 100);
    let tab = tab_of(&a, &task);
    assert_eq!(title_of(&a, &tab).as_deref(), Some("看新闻"));
    let rename = |name: String| {
        set_enabled(
            State(a.clone()),
            HeaderMap::new(),
            Path(id.clone()),
            Json(Change {
                name: Some(name),
                ..Default::default()
            }),
        )
    };
    // A tab title stops at 60 characters and drops a space it then ends in; 100 bytes is the
    // longest name.
    for (name, title) in [
        (format!("{} y", "x".repeat(59)), "x".repeat(59)),
        ("x".repeat(100), "x".repeat(60)),
    ] {
        let seen = a.sync.chat_revision("b");
        let _ = rename(name).await.unwrap();
        assert_eq!(title_of(&a, &tab), Some(title));
        assert!(a.sync.chat_revision("b") > seen);
    }

    // A title the owner cleared or wrote stays.
    for (title, name) in [(None, "新名字"), (Some("我的标题"), "别的名字")] {
        a.db.lock()
            .unwrap()
            .execute(
                "UPDATE thread_meta SET title=?2 WHERE thread_id=?1",
                params![tab, title],
            )
            .unwrap();
        let seen = a.sync.chat_revision("b");
        let _ = rename(name.into()).await.unwrap();
        assert_eq!(title_of(&a, &tab).as_deref(), title);
        assert_eq!(a.sync.chat_revision("b"), seen);
    }

    // Deleting the routine leaves its tab and what it said there.
    remove(&a.db.lock().unwrap(), "b", &id).unwrap();
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM routine_threads WHERE routine_id=?1",
            [&id]
        ),
        0
    );
    assert_eq!(
        count(&a, "SELECT count(*) FROM bot_threads WHERE id=?1", [&tab]),
        1
    );
    assert_eq!(title_of(&a, &tab).as_deref(), Some("我的标题"));
    assert_eq!(tab_of(&a, &task), tab);
}

#[test]
fn a_team_bots_check_stays_where_team_runs_go() {
    struct SharedHooks;
    impl crate::hooks::PolicyHooks for SharedHooks {
        fn caps(&self, _: &App) -> Option<std::sync::Arc<crate::hooks::Caps>> {
            Some(Default::default())
        }

        fn central_main_thread(&self, _a: &App, _bot: &str) -> rusqlite::Result<String> {
            Ok("team-main".into())
        }
    }
    impl crate::hooks::ServerHooks for SharedHooks {
        fn policy(&self) -> &dyn crate::hooks::PolicyHooks {
            self
        }
    }

    let mut a = fixture();
    a.hooks = Arc::new(SharedHooks);
    a.team_user = Some(crate::hooks::CENTRAL_WORKBENCH.into());
    let id = check(&a, "看新闻");
    assert_eq!(tab_of(&a, &fired(&a, &id, 100)), "team-main");
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM routine_threads WHERE routine_id=?1",
            [&id]
        ),
        0
    );
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM bot_threads WHERE id LIKE ?1",
            ["a-%"]
        ),
        0
    );
}

#[tokio::test]
async fn consecutive_silent_quiet_checks_are_forgotten_and_never_snowball_sessions() {
    let a = fixture();
    let id = check(&a, "Status check");

    // Tick 1: silent check completes and is recorded in forgotten_turns.
    let t1 = fired(&a, &id, 100);
    let tab = tab_of(&a, &t1);
    assert!(tab.starts_with("a-"));
    ran(&a, &t1, "silent-session-1");
    {
        let c = a.db.lock().unwrap();
        event(
            &c,
            &t1,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":SILENT}}),
        )
        .unwrap();
        assert!(settle(&c, &t1, "codex").unwrap());
    }
    assert_eq!(
        count(
            &a,
            "SELECT count(*) FROM forgotten_turns WHERE task_id=?1",
            [&t1]
        ),
        1
    );

    // Tick 2: starts completely clean without resuming silent-session-1 or carrying a handoff.
    let t2 = fired(&a, &id, 200);
    let plan2 = plan_of(&a, &t2);
    assert!(plan2.resume_id.is_none());
    assert!(plan2.handoff.is_none());

    // Tick 2 produces a real alert: not forgotten, so Tick 3 resumes alert-session-2.
    ran(&a, &t2, "alert-session-2");
    {
        let c = a.db.lock().unwrap();
        event(
            &c,
            &t2,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":"Disk usage reached 96%"}}),
        )
        .unwrap();
        assert!(!settle(&c, &t2, "codex").unwrap());
    }
    let t3 = fired(&a, &id, 300);
    assert_eq!(
        plan_of(&a, &t3).resume_id.as_deref(),
        Some("alert-session-2")
    );

    // Tick 3 is silent again: Tick 4 drops the silent native session and hands off only the alert.
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "UPDATE bot_messages SET continuation='native' WHERE task_id=?1",
            [&t3],
        )
        .unwrap();
    }
    ran(&a, &t3, "alert-session-2");
    {
        let c = a.db.lock().unwrap();
        event(
            &c,
            &t3,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":SILENT}}),
        )
        .unwrap();
        assert!(settle(&c, &t3, "codex").unwrap());
    }
    let t4 = fired(&a, &id, 400);
    let plan4 = plan_of(&a, &t4);
    assert!(plan4.resume_id.is_none());
    let handoff4 = plan4.handoff.expect("visible alert preserved in handoff");
    assert!(handoff4.contains("Disk usage reached 96%"));
    assert!(!handoff4.contains(&format!("助手：{SILENT}")));
    assert_eq!(
        handoff4.matches("用户：").count(),
        1,
        "only the single non-silent alert turn may appear in handoff: {handoff4}"
    );

    // Silent room turns still leave chat entries without entering forgotten_turns.
    {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('r','Room',?1,'')",
            [rooms::PROVIDER],
        )
        .unwrap();
        let msg = bot_workbench::room_turn(&a, &c, "b", "r", "").unwrap();
        let room_task: String = c
            .query_row(
                "SELECT task_id FROM bot_messages WHERE id=?1",
                [msg],
                |row| row.get(0),
            )
            .unwrap();
        c.execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&room_task],
        )
        .unwrap();
        event(
            &c,
            &room_task,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":SILENT}}),
        )
        .unwrap();
        assert!(settle(&c, &room_task, "codex").unwrap());
        let room_forgotten: i64 = c
            .query_row(
                "SELECT count(*) FROM forgotten_turns WHERE task_id=?1",
                [&room_task],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(room_forgotten, 0);
    }

    // Run history still reports silent runs accurately.
    let Json(history) = runs(State(a), HeaderMap::new(), Path(id)).await.unwrap();
    let statuses: Vec<&str> = history["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    assert!(statuses.contains(&"silent"));
    assert!(statuses.contains(&"completed"));
}

#[tokio::test]
async fn quiet_routines_with_urls_keep_every_due_slot_even_after_a_silent_run() {
    let prompt = "Check https://status.example.com and alert after 09:00 even if unchanged";
    let a = fixture();
    let routine = {
        let c = a.db();
        // Keep the simulated worker busy so the test controls both replies.
        c.execute_batch(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
             VALUES('hold','b','hold','running','hold');
             INSERT INTO bot_messages(id,bot_id,request_id,task_id,payload,continuation,continuation_reason,origin)
             VALUES('hold','b','hold','hold','{}','fresh','','delegate');",
        )
        .unwrap();
        create(&c, "b", "Morning check", "*/15 * * * *", prompt, true).unwrap()
    };
    let id = routine["id"].as_str().unwrap();
    assert_eq!(routine["enabled"], true);
    let Json(enabled) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.to_owned()),
        Json(Change {
            enabled: Some(true),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(enabled["enabled"], true);
    let mut at = enabled["next_run_at"].as_i64().unwrap();
    for reply in [SILENT, "It is past 09:00"] {
        tick(&a, at).unwrap();
        let c = a.db();
        let (task, asked): (String, String) = c
            .query_row(
                "SELECT t.id,t.prompt FROM tasks t JOIN bot_messages m ON m.task_id=t.id
                 WHERE m.request_id=?1 AND t.status='queued'",
                [format!("routine:{id}:{at}")],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(asked.contains(prompt));
        event(
            &c,
            &task,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":reply}}),
        )
        .unwrap();
        finish_task(&a, &c, &task, Ok(())).unwrap();
        assert_eq!(settle(&c, &task, "codex").unwrap(), reply == SILENT);
        let next = get(&c, id).unwrap()["next_run_at"].as_i64().unwrap();
        assert!(next > at);
        at = next;
    }
}

#[test]
fn report_history_keeps_complete_rows_but_no_hidden_payloads() {
    let report = "## Sales\n| Category | Total |\n| --- | ---: |\n| A | 40 |";
    assert_eq!(comparable_reply(report), Some(report));
    for hidden in [
        "A\n[B](https://example.test/private)",
        "A\n```genmubot-plan\nx\n```",
        "A\n<img>",
    ] {
        assert!(comparable_reply(hidden).is_none());
    }
    assert!(comparable_reply(&report.repeat(20)).is_none());
}

#[tokio::test]
async fn report_routine_reuses_the_recipe_not_authority_or_a_previous_result() {
    let a = fixture();
    let body = json!({"bot_id":"b","name":"Weekly sales","schedule":"0 9 * * 1",
        "prompt":"Summarize last week", "report":{"sources":"Sales","layout":"Revenue | Orders"}});
    let Json(created) = create_route(
        State(a.clone()),
        HeaderMap::new(),
        Json(serde_json::from_value(body.clone()).unwrap()),
    )
    .await
    .unwrap();
    let id = created["id"].as_str().unwrap();
    assert_eq!(created["report"], body["report"]);
    for sources in ["-----BEGIN PRIVATE KEY-----".to_string(), "x".repeat(2049)] {
        let blocked = json!({"name":"Not saved","report":{"sources":sources,"layout":"Data"}});
        assert!(set_enabled(
            State(a.clone()),
            HeaderMap::new(),
            Path(id.to_string()),
            Json(serde_json::from_value(blocked).unwrap())
        )
        .await
        .is_err());
    }
    let thread;
    {
        let c = a.db();
        assert_eq!(all(&a, &c).unwrap()["routines"][0]["name"], body["name"]);
        assert_eq!(
            all(&a, &c).unwrap()["routines"][0]["report"],
            body["report"]
        );
        let now = crate::time_util::now();
        assert_eq!(
            c.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        fire_in(&a, &c, &created, now, 0).unwrap();
        let (task, prompt): (String, String) = c
            .query_row(
                "SELECT task_id,prompt FROM task_execution_prompts",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(bot_workbench::turn_plan_mode(&c, &task));
        assert!(bot_workbench::plan_instruction(&c, &task).contains("本轮只读"));
        assert!(prompt.contains("Revenue | Orders") && prompt.contains("Sales"));
        thread = bot_workbench::thread_of(&c, &task).unwrap();
        assert!(!thread.is_empty());
    }
    let Json(chat) = bot_workbench::chat(
        State(a.clone()),
        Path("b".into()),
        axum::extract::Query(serde_json::from_value(json!({"thread":thread})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(chat["entries"][0]["routine_id"], id);
    assert!(chat["entries"][0]["request_id"].is_null());
    let Json(updated) = set_enabled(
        State(a.clone()),
        HeaderMap::new(),
        Path(id.to_string()),
        Json(serde_json::from_value(json!({"prompt":"Show units"})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(updated["report"], body["report"]);
    let c = a.db();
    remove(&c, "b", id).unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM routine_reports", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
