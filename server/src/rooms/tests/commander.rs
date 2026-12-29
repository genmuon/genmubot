//! Drive real room routing, scheduling, event storage and delivery against in-memory runs.
use super::*;

async fn fixture() -> (App, tempfile::TempDir, String) {
    let (a, dir, _) = room_fixture().await;
    // Occupy the Bot's exclusive lane so drain cannot launch a real provider. The
    // test supplies final provider events to the queued turns, in a known order.
    a.db().execute_batch(
        "INSERT INTO bots(id,name,provider,project) SELECT 'd','d',provider,project FROM bots WHERE id='a';
         INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
         SELECT 'hold-'||id,id,'','running','hold-'||id FROM bots WHERE provider='codex';"
    ).unwrap();
    let room = create_room(&a, "commander").await;
    (a, dir, room)
}

async fn create_room(a: &App, mode: &str) -> String {
    let bot = create(
        State(a.clone()),
        Json(NewRoom {
            name: mode.into(),
            members: ["b", "a", "c", "d"].map(String::from).to_vec(),
            mode: Some(mode.into()),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(bot["room_mode"], mode);
    bot["id"].as_str().unwrap().to_owned()
}

fn board(a: &App, room: &str) -> Value {
    bot_workbench::bot(a, &a.db(), room).unwrap()["coordination"].take()
}

async fn action(a: &App, room: &str, plan: &Value, command: &str) -> ApiResult {
    control(a, room, plan, command, None).await
}

async fn control(
    a: &App,
    room: &str,
    plan: &Value,
    command: &str,
    index: Option<usize>,
) -> ApiResult {
    let data = json!({"action":command, "plan_id":plan["plan_id"], "index":index});
    coordinate(
        State(a.clone()),
        Path(room.to_owned()),
        Json(serde_json::from_value(data).unwrap()),
    )
    .await
}

fn queued(a: &App, room: &str, who: &str) -> String {
    a.db()
        .query_row(
            "SELECT r.task_id FROM room_runs r JOIN tasks t ON t.id=r.task_id
         WHERE r.room_id=?1 AND t.bot_id=?2 AND t.status='queued'",
            params![room, who],
            |r| r.get(0),
        )
        .unwrap_or_else(|err| panic!("expected a queued turn for {who}: {err}"))
}

async fn request(a: &App, room: &str, content: &str) -> String {
    let sent = bot_workbench::send(
        State(a.clone()),
        Path(room.to_owned()),
        to_room(json!({"content":content,"request_id":Uuid::new_v4().to_string()})),
    )
    .await
    .unwrap()
    .0;
    let id = sent["task"]["id"].as_str().unwrap();
    for _ in 0..100 {
        if task(&a.db(), id).unwrap()["status"] == "completed" {
            let turn = queued(a, room, "b");
            assert_eq!(active(&a.db(), room).unwrap(), [turn.as_str()]);
            return turn;
        }
        tokio::task::yield_now().await;
    }
    panic!("room did not finish routing");
}

fn input(a: &App, turn: &str) -> String {
    let c = a.db();
    let brief = brief(a, &c, turn).unwrap().unwrap();
    let (bot, note): (String, String) = c.query_row(
        "SELECT t.bot_id,p.prompt FROM tasks t JOIN task_execution_prompts p ON p.task_id=t.id WHERE t.id=?1",
        [turn], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    let plan = bot_workbench::plan_start(&c, &bot, turn, None, None, None).unwrap();
    let previous = earlier(a, &c, turn, &plan).unwrap_or_default();
    assert_eq!(
        c.execute(
            "UPDATE tasks SET status='running' WHERE id=?1 AND status='queued'",
            [turn]
        )
        .unwrap(),
        1
    );
    let mode = if bot_workbench::turn_plan_mode(&c, turn) {
        bot_workbench::PLAN_MODE_PROMPT
    } else {
        ""
    };
    format!("{previous}{mode}{brief}\n\n{note}")
}

fn finish(a: &App, turn: &str, text: &str) {
    let mut c = a.db();
    let result = if text.is_empty() {
        Err("worker failed".into())
    } else {
        event(
            &c,
            turn,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","text":text}}),
        )
        .unwrap();
        Ok(())
    };
    crate::finish_task(a, &c, turn, result).unwrap().unwrap();
    let _ = pass(a, &mut c, turn);
}

fn plan() -> Value {
    json!({"title":"CSV export","tasks":[
        {"bot_id":"a","title":"Export API","instruction":"Implement UTF-8 output","depends_on":[]},
        {"bot_id":"c","title":"Help page","instruction":"Update help index","depends_on":[]},
        {"bot_id":"d","title":"Test export","instruction":"Verify empty rows","depends_on":[0]}
    ]})
}

fn propose(a: &App, turn: &str, proposal: &Value) {
    finish(
        a,
        turn,
        &format!("I suggest this plan.\n```genmubot-plan\n{proposal}\n```"),
    )
}

#[tokio::test]
async fn repeated_completion_cannot_start_an_unconfirmed_plan() {
    let (a, _dir, room) = fixture().await;
    let first = request(&a, &room, "@a Review these changes").await;
    input(&a, &first);
    propose(&a, &first, &plan());
    for _ in 0..2 {
        assert!(pass(&a, &mut a.db(), &first).is_empty());
        assert!(active(&a.db(), &room).unwrap().is_empty());
        assert_eq!(board(&a, &room)["phase"], "proposed");
    }
}

#[tokio::test]
async fn two_assignments_for_one_worker_run_in_order_and_report_once() {
    let (a, _dir, room) = fixture().await;
    let lead = request(&a, &room, "Export").await;
    input(&a, &lead);
    let steps = json!({"title":"Export","tasks":[
        {"bot_id":"a","title":"API"},
        {"bot_id":"a","title":"Docs"}
    ]});
    propose(&a, &lead, &steps);
    let proposal = board(&a, &room);
    let _ = action(&a, &room, &proposal, "start").await.unwrap();
    for (who, title) in [("a", "API"), ("a", "Docs"), ("b", "Export")] {
        let turn = queued(&a, &room, who);
        assert_eq!(active(&a.db(), &room).unwrap(), [turn.as_str()]);
        assert!(input(&a, &turn).contains(title));
        finish(&a, &turn, "Ready");
        assert!(pass(&a, &mut a.db(), &turn).is_empty());
    }
    assert_eq!(board(&a, &room)["phase"], "review");
    assert!(active(&a.db(), &room).unwrap().is_empty());
}

#[tokio::test]
async fn only_the_commander_can_speak_and_only_the_user_can_start_and_approve() {
    let (a, _dir, room) = fixture().await;
    assert_eq!(board(&a, &room)["commander"], "b");
    let content = format!(
        "@everyone @c export CSV. {}",
        "unrelated background. ".repeat(250)
    );
    let lead = request(&a, &room, &content).await;
    let planning = input(&a, &lead);
    assert!(planning.contains("genmubot-plan") && planning.contains("unrelated background"));
    propose(&a, &lead, &plan());
    let proposal = board(&a, &room);
    assert_eq!(proposal["phase"], "proposed");
    assert_eq!(proposal["tasks"][2]["depends_on"], json!([0]));
    assert!(active(&a.db(), &room).unwrap().is_empty());
    assert!(action(&a, &room, &proposal, "approve").await.is_err());
    let other = create_room(&a, "commander").await;
    assert!(action(&a, &other, &proposal, "start").await.is_err());
    let running = action(&a, &room, &proposal, "start").await.unwrap().0;
    assert_eq!(running["phase"], "running");
    assert!(action(&a, &room, &proposal, "start").await.is_err());
    assert_eq!(active(&a.db(), &room).unwrap().len(), 2);
    let api = queued(&a, &room, "a");
    let docs = queued(&a, &room, "c");
    let api_prompt = input(&a, &api);
    let docs_prompt = input(&a, &docs);
    assert!(
        api_prompt.contains("Implement UTF-8 output") && !api_prompt.contains("Update help index")
    );
    assert!(
        docs_prompt.contains("Update help index")
            && !docs_prompt.contains("Implement UTF-8 output")
    );
    finish(&a, &docs, "docs-ready @a @b");
    assert_eq!(active(&a.db(), &room).unwrap(), [api.as_str()]);
    finish(&a, &api, "api-ready");
    let qa = queued(&a, &room, "d");
    let qa_prompt = input(&a, &qa);
    assert!(qa_prompt.contains("Verify empty rows") && qa_prompt.contains("api-ready"));
    assert!(!qa_prompt.contains("docs-ready"));
    for brief in [&api_prompt, &docs_prompt, &qa_prompt] {
        assert!(!brief.contains("unrelated background"));
    }
    finish(&a, &qa, "qa-ready");
    let delivery = queued(&a, &room, "b");
    let report = input(&a, &delivery);
    assert!(report.contains("qa-ready") && report.contains("docs-ready"));
    assert!(!report.contains("unrelated background"));
    finish(&a, &delivery, "The export is ready.");
    assert_eq!(board(&a, &room)["phase"], "review");
    // Reopening the chat index must not make internal work public.
    bot_workbench::init(&a.db()).unwrap();
    let shown = page(&a, &room).await["entries"].to_string();
    assert!(shown.contains("The export is ready."));
    let unread:bool = a.db().query_row("SELECT EXISTS(SELECT 1 FROM personal_unread_entries e JOIN bot_chat_entries ce ON e.entry_id=ce.id WHERE e.bot_id=?1 AND e.tab='' AND ce.task_id=?2)",params![room,delivery],|r|r.get(0)).unwrap();
    assert!(unread);
    for report in ["api-ready", "docs-ready", "qa-ready"] {
        assert!(!shown.contains(report));
    }
    let done = action(&a, &room, &proposal, "approve").await.unwrap().0;
    assert_eq!(done["phase"], "done");
    assert!(active(&a.db(), &room).unwrap().is_empty());
    let still_unread: bool = a
        .db()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM personal_unread_entries WHERE bot_id=?1)",
            params![room],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!still_unread);

    let replies = |id: &str| -> i64 {
        a.db()
            .query_row(
                "SELECT count(*) FROM bot_chat_entries ce JOIN events e ON e.id=ce.event_id
             WHERE ce.bot_id=?1 AND e.kind='output'",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(replies(&room), 2);
}

async fn started(a: &App, room: &str) -> (Value, String, String) {
    let lead = request(a, room, "export").await;
    input(a, &lead);
    propose(a, &lead, &plan());
    let proposal = action(a, room, &board(a, room), "start").await.unwrap().0;
    let api = queued(a, room, "a");
    let docs = queued(a, room, "c");
    input(a, &api);
    input(a, &docs);
    (proposal, api, docs)
}

// A task-only grant for a fictitious application performs no device operation.
fn worker_card(a: &App, task: &str, name: &str) -> Value {
    let request = serde_json::from_value(json!({
        "connector":"computer","method":"POST","path":format!("/{name}"),
        "body":{"computer":"fixture","app":name,"name":name,"task_only":true}
    }))
    .unwrap();
    approvals::create(a, &a.db(), "a", task, &request).unwrap()
}

async fn approve_card(a: &App, card: &Value) -> Value {
    approvals::approve(
        State(a.clone()),
        Path(card["id"].as_str().unwrap().to_owned()),
        Json(serde_json::from_value(json!({"payload_hash":card["payload_hash"]})).unwrap()),
    )
    .await
    .unwrap()
    .0
}

async fn reject_card(a: &App, card: &Value) {
    let result = approvals::reject(
        State(a.clone()),
        Path(card["id"].as_str().unwrap().to_owned()),
        Json(serde_json::from_value(json!({"payload_hash":card["payload_hash"]})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(result.0["status"], "rejected");
}

#[tokio::test]
async fn rejecting_a_worker_card_blocks_handoff_until_retry() {
    for decisions in ["R", "AR", "RA", "RR"] {
        for exit_after in 0..=decisions.len() {
            let (a, _dir, room) = fixture().await;
            let (proposal, api, docs) = started(&a, &room).await;
            finish(&a, &docs, "docs-ready");
            let cards: Vec<_> = ["FixtureEditor", "FixtureExporter"]
                .into_iter()
                .take(decisions.len())
                .map(|app| worker_card(&a, &api, app))
                .collect();
            for i in 0..=decisions.len() {
                if i == exit_after {
                    finish(&a, &api, "waiting-for-card");
                }
                if let Some(card) = cards.get(i) {
                    assert_eq!(board(&a, &room)["tasks"][0]["status"], "running");
                    if decisions.as_bytes()[i] == b'R' {
                        reject_card(&a, card).await;
                    } else {
                        assert_eq!(approve_card(&a, card).await["status"], "executed");
                    }
                }
            }
            let failed = board(&a, &room);
            assert_eq!(
                failed["phase"], "failed",
                "{decisions} exit at {exit_after}"
            );
            assert_eq!(failed["tasks"][0]["status"], "failed");
            assert_eq!(failed["tasks"][1]["status"], "completed");
            assert_eq!(failed["tasks"][2]["status"], "pending");
            recover(&a).unwrap();
            assert_eq!(board(&a, &room), failed);
            assert!(active(&a.db(), &room).unwrap().is_empty());
            let _ = control(&a, &room, &proposal, "retry", Some(0))
                .await
                .unwrap();
            let retry = queued(&a, &room, "a");
            assert_ne!(retry, api);
            assert_eq!(active(&a.db(), &room).unwrap(), [retry.as_str()]);
            input(&a, &retry);
            finish(&a, &retry, "api-ready");
            let qa = queued(&a, &room, "d");
            assert_eq!(active(&a.db(), &room).unwrap(), [qa]);
            assert_eq!(board(&a, &room)["tasks"][1]["task_id"], docs);
        }
    }
}

#[tokio::test]
async fn recovery_never_dispatches_from_an_unsettled_rejection() {
    let (a, _dir, room) = fixture().await;
    let (_, api, docs) = started(&a, &room).await;
    finish(&a, &docs, "docs-ready");
    let card = worker_card(&a, &api, "FixtureEditor");
    finish(&a, &api, "waiting-for-card");
    // Restore the board from just before a decision, keeping the committed rejection.
    let before = board(&a, &room);
    reject_card(&a, &card).await;
    a.db()
        .execute(
            "UPDATE room_coordination SET plan=?2 WHERE room_id=?1",
            params![room, before.to_string()],
        )
        .unwrap();
    recover(&a).unwrap();
    let recovered = board(&a, &room);
    assert_eq!(recovered["phase"], "failed");
    assert_eq!(recovered["tasks"][0]["status"], "failed");
    assert_eq!(recovered["tasks"][2]["status"], "pending");
    assert!(active(&a.db(), &room).unwrap().is_empty());
}

#[tokio::test]
async fn stop_cancels_an_outstanding_card_even_after_the_worker_has_exited() {
    let (a, _dir, room) = fixture().await;
    let (_, api, docs) = started(&a, &room).await;
    let card = worker_card(&a, &api, "FixtureEditor");
    finish(&a, &api, "waiting-for-card");
    hush(&a, &a.db(), &docs).unwrap();
    assert_eq!(approve_card(&a, &card).await["status"], "cancelled");
    assert_eq!(board(&a, &room)["tasks"][0]["status"], "cancelled");
    assert!(active(&a.db(), &room).unwrap().is_empty());
}

#[tokio::test]
async fn worker_approvals_resume_one_assignment_without_publishing_its_turns() {
    let (a, _dir, room) = fixture().await;
    let (_, api, docs) = started(&a, &room).await;
    finish(&a, &docs, "docs-ready");
    let editor = worker_card(&a, &api, "FixtureEditor");
    let exporter = worker_card(&a, &api, "FixtureExporter");
    finish(&a, &api, "waiting-for-card");
    assert!(active(&a.db(), &room).unwrap().is_empty());
    assert_eq!(board(&a, &room)["tasks"][2]["status"], "pending");
    assert_eq!(approve_card(&a, &editor).await["status"], "executed");
    assert!(active(&a.db(), &room).unwrap().is_empty());
    assert_eq!(approve_card(&a, &exporter).await["status"], "executed");
    let resumed = queued(&a, &room, "a");
    assert_eq!(board(&a, &room)["tasks"][0]["task_id"], resumed);
    assert_eq!(approve_card(&a, &exporter).await["status"], "executed");
    assert_eq!(active(&a.db(), &room).unwrap(), [resumed.as_str()]);
    let prompt = input(&a, &resumed);
    for expected in ["Implement UTF-8 output", "FixtureEditor", "FixtureExporter"] {
        assert!(prompt.contains(expected), "missing {expected}");
    }
    finish(&a, &resumed, "resumed-api-ready");
    let qa = queued(&a, &room, "d");
    assert!(input(&a, &qa).contains("resumed-api-ready"));
    finish(&a, &qa, "qa-ready");
    let delivery = queued(&a, &room, "b");
    assert!(input(&a, &delivery).contains("resumed-api-ready"));
    finish(&a, &delivery, "CSV completed");
    assert_eq!(board(&a, &room)["phase"], "review");
    let entries = page(&a, &room).await["entries"].to_string();
    assert!(entries.contains("CSV completed"));
    assert!(!entries.contains("waiting-for-card") && !entries.contains("resumed-api-ready"));
}

#[tokio::test]
async fn pause_and_retry_never_repeat_successful_siblings_or_release_dependencies_early() {
    let (a, _dir, room) = fixture().await;
    let (proposal, api, docs) = started(&a, &room).await;
    finish(&a, &docs, "docs-ready");
    finish(&a, &api, "");
    assert_eq!(board(&a, &room)["phase"], "failed");
    assert_eq!(board(&a, &room)["tasks"][0]["summary"], "worker failed");
    assert!(retry(State(a.clone()), Path((room.clone(), api.clone())))
        .await
        .is_err());
    assert!(active(&a.db(), &room).unwrap().is_empty());
    assert!(control(&a, &room, &proposal, "retry", Some(1))
        .await
        .is_err());
    let _ = action(&a, &room, &proposal, "retry").await.unwrap();
    let again = queued(&a, &room, "a");
    assert_ne!(api, again);
    assert_eq!(active(&a.db(), &room).unwrap(), [again.as_str()]);
    input(&a, &again);
    let _ = action(&a, &room, &proposal, "pause").await.unwrap();
    finish(&a, &again, "api-ready");
    assert_eq!(board(&a, &room)["phase"], "paused");
    assert!(active(&a.db(), &room).unwrap().is_empty());
    let _ = action(&a, &room, &proposal, "resume").await.unwrap();
    let qa = queued(&a, &room, "d");
    assert_eq!(active(&a.db(), &room).unwrap(), [qa]);
    assert_eq!(board(&a, &room)["tasks"][1]["task_id"], docs);
}

#[tokio::test]
async fn restart_allows_each_interrupted_assignment_to_be_retried_once() {
    let (a, _dir, room) = fixture().await;
    let (proposal, _, _) = started(&a, &room).await;
    crate::interrupt_unfinished(&a.db(), "Restart", false).unwrap();
    // Restore only the fixture's provider blockers before resuming scheduling.
    a.db()
        .execute(
            "UPDATE tasks SET status='running' WHERE id LIKE 'hold-%'",
            [],
        )
        .unwrap();
    recover(&a).unwrap();
    let recovered = board(&a, &room);
    assert_eq!(recovered["phase"], "failed");
    for i in [0usize, 1] {
        assert_eq!(recovered["tasks"][i]["status"], "failed");
    }
    for (index, member) in [(1, "c"), (0, "a")] {
        let _ = control(&a, &room, &proposal, "retry", Some(index))
            .await
            .unwrap();
        let task = queued(&a, &room, member);
        assert_eq!(active(&a.db(), &room).unwrap(), [task.as_str()]);
        input(&a, &task);
        finish(&a, &task, "recovered");
        assert!(control(&a, &room, &proposal, "retry", Some(index))
            .await
            .is_err());
    }
    let qa = queued(&a, &room, "d");
    recover(&a).unwrap();
    assert_eq!(active(&a.db(), &room).unwrap(), [qa]);
}

#[tokio::test]
async fn invalid_dependencies_and_non_members_cannot_be_approved() {
    let (a, _dir, room) = fixture().await;
    for bad in [
        json!([2]),
        json!([1]),
        json!([-1]),
        json!([999]),
        json!("0"),
    ] {
        let mut invalid = plan();
        invalid["tasks"][1]["depends_on"] = bad;
        let lead = request(&a, &room, "plan").await;
        input(&a, &lead);
        propose(&a, &lead, &invalid);
        assert_ne!(board(&a, &room)["phase"], "proposed", "{invalid}");
        assert!(active(&a.db(), &room).unwrap().is_empty());
    }
    let mut outsider = plan();
    outsider["tasks"][2]["bot_id"] = json!("outsider");
    let lead = request(&a, &room, "plan").await;
    input(&a, &lead);
    propose(&a, &lead, &outsider);
    assert_ne!(board(&a, &room)["phase"], "proposed");
    assert!(active(&a.db(), &room).unwrap().is_empty());
}

#[tokio::test]
async fn revisions_invalidate_old_approval_and_cannot_be_bypassed_through_room_controls() {
    let (a, _dir, room) = fixture().await;
    let lead = request(&a, &room, "export CSV").await;
    input(&a, &lead);
    propose(&a, &lead, &plan());
    let first = board(&a, &room);
    assert!(set_members(
        State(a.clone()),
        Path(room.clone()),
        Json(Seats {
            commander: None,
            members: vec!["a".into(), "c".into()]
        })
    )
    .await
    .is_err());
    let revision = request(&a, &room, "@d include diagrams").await;
    assert!(action(&a, &room, &first, "start").await.is_err());
    input(&a, &revision);
    let mut revised = plan();
    revised["tasks"][1]["instruction"] = json!("Include diagrams");
    propose(&a, &revision, &revised);
    let second = board(&a, &room);
    assert_eq!(second["phase"], "proposed");
    assert_ne!(first["plan_id"], second["plan_id"]);
    assert!(action(&a, &room, &first, "start").await.is_err());
    assert!(active(&a.db(), &room).unwrap().is_empty());
    let _ = action(&a, &room, &second, "start").await.unwrap();
    assert!(input(&a, &queued(&a, &room, "c")).contains("Include diagrams"));
}

#[tokio::test]
async fn clarifying_replies_keep_the_proposed_plan_until_replaced_or_started() {
    let (a, _dir, room) = fixture().await;
    let lead = request(&a, &room, "export CSV").await;
    input(&a, &lead);
    propose(&a, &lead, &plan());
    let first = board(&a, &room);
    assert_eq!(first["phase"], "proposed");

    let question = request(&a, &room, "Does the export include a BOM?").await;
    assert_eq!(board(&a, &room)["phase"], "planning");
    assert!(action(&a, &room, &first, "start").await.is_err());
    let follow_up_prompt = input(&a, &question);
    assert!(follow_up_prompt.contains("CSV export") && follow_up_prompt.contains("Export API"));
    finish(&a, &question, "No, it writes plain UTF-8 without a BOM.");

    let preserved = board(&a, &room);
    assert_eq!(preserved["phase"], "proposed");
    assert_eq!(preserved["title"], "CSV export");
    assert_eq!(preserved["tasks"].as_array().unwrap().len(), 3);
    assert_ne!(preserved["plan_id"], first["plan_id"]);
    assert!(action(&a, &room, &first, "start").await.is_err());
    let started = action(&a, &room, &preserved, "start").await.unwrap().0;
    assert_eq!(started["phase"], "running");
}

#[tokio::test]
async fn multi_failure_retry_keeps_running_phase_and_records_failure_reasons() {
    let (a, _dir, room) = fixture().await;
    let (proposal, api, docs) = started(&a, &room).await;
    // When one parallel worker fails while a sibling is still running, phase stays running.
    finish(&a, &api, "");
    let mid = board(&a, &room);
    assert_eq!(mid["phase"], "running");
    assert_eq!(mid["tasks"][0]["status"], "failed");
    assert_eq!(mid["tasks"][0]["summary"], "worker failed");
    assert_eq!(mid["tasks"][1]["status"], "running");

    // Once the last running sibling fails too, phase transitions to failed.
    finish(&a, &docs, "");
    let failed = board(&a, &room);
    assert_eq!(failed["phase"], "failed");
    assert_eq!(failed["tasks"][1]["summary"], "worker failed");

    // Single-task retry keeps phase running while the retried worker executes.
    let retried_one = control(&a, &room, &proposal, "retry", Some(1))
        .await
        .unwrap()
        .0;
    assert_eq!(retried_one["phase"], "running");
    let docs_retry = queued(&a, &room, "c");
    input(&a, &docs_retry);
    // Remaining failed sibling can also be retried without waiting, or via retry-all after stop.
    hush(&a, &a.db(), &docs_retry).unwrap();
    assert_eq!(board(&a, &room)["phase"], "failed");

    // Retrying with index=None resets all failed and cancelled tasks together.
    let retried_all = action(&a, &room, &proposal, "retry").await.unwrap().0;
    assert_eq!(retried_all["phase"], "running");
    assert_eq!(active(&a.db(), &room).unwrap().len(), 2);
}

#[tokio::test]
async fn commander_can_change_when_idle_or_done_and_uses_read_only_lookup_tools() {
    let (a, _dir, room) = fixture().await;
    let updated = set_members(
        State(a.clone()),
        Path(room.clone()),
        Json(Seats {
            commander: None,
            members: vec!["a".into(), "b".into(), "c".into()],
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(updated["coordination"]["commander"], "a");

    // Verify the new commander receives planning turns and read-only lookup tools.
    let sent = bot_workbench::send(
        State(a.clone()),
        Path(room.clone()),
        to_room(json!({"content":"Plan release","request_id":Uuid::new_v4().to_string()})),
    )
    .await
    .unwrap()
    .0;
    let id = sent["task"]["id"].as_str().unwrap();
    for _ in 0..100 {
        if task(&a.db(), id).unwrap()["status"] == "completed" {
            break;
        }
        tokio::task::yield_now().await;
    }
    let lead_turn = queued(&a, &room, "a");
    input(&a, &lead_turn);
    let (tools, exec) = crate::turn_tools(
        &a,
        "a",
        &lead_turn,
        crate::runner::Access::Full,
        None,
        true,
        true,
    )
    .await;
    let names: Vec<_> = tools
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"space_read") && names.contains(&"chat_search"));
    for forbidden in [
        "space_write",
        "memory_share",
        "routine_create",
        "bot_ask",
        "ask_user",
        "room_invite",
        "github_push",
    ] {
        assert!(!names.contains(&forbidden), "unexpected {forbidden}");
        assert!(exec(forbidden.into(), json!({})).await.is_err());
    }
    assert!(exec("space_list".into(), json!({})).await.is_ok());
}

#[tokio::test]
#[ignore = "manual perf measurement"]
async fn compare_worker_briefs() {
    for history in [0, 100] {
        let (a, _dir, room) = fixture().await;
        let id = &room;
        let content = "Implement UTF-8 output";

        {
            let mut c = a.db();
            for n in 0..history {
                let line = format!(
                    "Earlier message {n} {}",
                    "unrelated background. ".repeat(12)
                );
                let message = bot_workbench::enqueue(
                    &a,
                    &mut c,
                    id,
                    &format!("old-{n}"),
                    &line,
                    &line,
                    "user",
                )
                .unwrap();
                c.execute(
                    "UPDATE tasks SET status='completed' WHERE id=?1",
                    [task_for(&c, &message)],
                )
                .unwrap();
            }
        }
        let lead = request(&a, id, content).await;
        input(&a, &lead);
        propose(&a, &lead, &plan());
        let _ = action(&a, id, &board(&a, id), "start").await.unwrap();
        let worker = queued(&a, id, "a");
        let c = a.db();
        let read = || brief(&a, &c, &worker).unwrap().unwrap();
        let scoped = read();
        assert!(!scoped.contains("Earlier message") && scoped.contains(content));
        let mut samples = Vec::new();
        for i in 0..110 {
            let start = std::time::Instant::now();
            std::hint::black_box(read());
            if i >= 10 {
                samples.push(start.elapsed());
            }
        }
        samples.sort_unstable();
        println!(
            "history={history} samples=100 worker brief bytes {} median {:?} p95 {:?}",
            scoped.len(),
            samples[49],
            samples[94]
        );
    }
}

#[tokio::test]
async fn cancelled_and_unknown_actions_settle_commander_room_steps_to_failed() {
    // 1. cancel_action settles a finished worker step whose pending approval was cancelled.
    let (a, _dir, room) = fixture().await;
    let lead = request(&a, &room, "Run one step").await;
    input(&a, &lead);
    let one_step = json!({"title":"Single","tasks":[{"bot_id":"a","title":"Write"}]});
    propose(&a, &lead, &one_step);
    let _ = action(&a, &room, &board(&a, &room), "start").await.unwrap();
    let worker = queued(&a, &room, "a");
    input(&a, &worker);
    {
        let c = a.db();
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES('act-cancel','a',?1,'gmail','{}','h','pending',4102444800)",
            [&worker],
        )
        .unwrap();
    }
    finish(&a, &worker, "Waiting on approval");
    assert_eq!(board(&a, &room)["phase"], "running");
    assert_eq!(board(&a, &room)["tasks"][0]["status"], "running");

    approvals::cancel_action(&a.db(), &worker, "act-cancel").unwrap();
    let settled = board(&a, &room);
    assert_eq!(settled["phase"], "failed");
    assert_eq!(settled["tasks"][0]["status"], "failed");

    // 2. An 'unknown' connector action is treated as rejected by recovery / settle.
    let (a2, _dir2, room2) = fixture().await;
    let lead2 = request(&a2, &room2, "Run one step").await;
    input(&a2, &lead2);
    propose(&a2, &lead2, &one_step);
    let _ = action(&a2, &room2, &board(&a2, &room2), "start")
        .await
        .unwrap();
    let worker2 = queued(&a2, &room2, "a");
    input(&a2, &worker2);
    {
        let c = a2.db();
        c.execute(
            "INSERT INTO connector_actions(id,bot_id,task_id,connector,request,payload_hash,status,expires_at)
             VALUES('act-unknown','a',?1,'gmail','{}','h','unknown',4102444800)",
            [&worker2],
        )
        .unwrap();
        c.execute(
            "UPDATE tasks SET status='completed' WHERE id=?1",
            [&worker2],
        )
        .unwrap();
    }
    coordination::recover(&a2).unwrap();
    let recovered = board(&a2, &room2);
    assert_eq!(recovered["phase"], "failed");
    assert_eq!(recovered["tasks"][0]["status"], "failed");
}

async fn delete_bot(a: &App, id: &str) {
    // The fixture's hold on the Bot's lane ends first.
    a.db()
        .execute(
            "UPDATE tasks SET status='completed' WHERE id='hold-'||?1",
            [id],
        )
        .unwrap();
    let _ = bot_config::delete(State(a.clone()), Path(id.to_owned()))
        .await
        .unwrap();
}

#[tokio::test]
async fn deleting_a_worker_closes_its_card_and_fails_its_step() {
    let (a, _dir, room) = fixture().await;
    let (_, worker, _) = started(&a, &room).await;
    let card = worker_card(&a, &worker, "one");
    finish(&a, &worker, "Waiting on approval");
    assert_eq!(board(&a, &room)["tasks"][0]["status"], "running");
    delete_bot(&a, "a").await;
    assert_eq!(board(&a, &room)["tasks"][0]["status"], "failed");
    let closed: i64 = a
        .db()
        .query_row(
            "SELECT count(*) FROM events WHERE task_id=?1 AND kind='connector_action_finished'
             AND json_extract(data,'$.action_id')=?2",
            params![worker, card["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(closed, 1);
}

#[tokio::test]
async fn a_plan_whose_commander_was_deleted_can_be_given_another() {
    for phase in ["proposed", "review", "failed", "paused"] {
        let (a, _dir, room) = fixture().await;
        let lead = request(&a, &room, "Plan it").await;
        input(&a, &lead);
        propose(&a, &lead, &plan());
        a.db()
            .execute(
                "UPDATE room_coordination SET plan=json_set(plan,'$.phase',?2) WHERE room_id=?1",
                params![room, phase],
            )
            .unwrap();
        let reseat = || {
            let seats = json!({"members":["c","a","d"]});
            set_members(
                State(a.clone()),
                Path(room.clone()),
                Json(serde_json::from_value(seats).unwrap()),
            )
        };
        assert_eq!(reseat().await.unwrap_err().0, StatusCode::CONFLICT);
        delete_bot(&a, "b").await;
        // A member still at work keeps the seats as they are.
        a.db()
            .execute_batch(&format!(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('busy','c','','queued','busy');
                 INSERT INTO room_runs(task_id,room_id,hops) VALUES('busy','{room}',0);"
            ))
            .unwrap();
        assert_eq!(reseat().await.unwrap_err().0, StatusCode::CONFLICT);
        a.db()
            .execute("UPDATE tasks SET status='completed' WHERE id='busy'", [])
            .unwrap();
        let _ = reseat().await.unwrap();
        let board = board(&a, &room);
        assert_eq!(
            (&board["commander"], &board["phase"]),
            (&json!("c"), &json!("idle")),
            "{phase}"
        );
    }
}

#[tokio::test]
async fn wake_queues_commander_chat_even_when_isolated_report_is_queued() {
    let (a, _dir, room) = fixture().await;
    let lead = request(&a, &room, "Run one step").await;
    input(&a, &lead);
    let one_step = json!({"title":"Single","tasks":[{"bot_id":"a","title":"Write"}]});
    propose(&a, &lead, &one_step);
    let _ = action(&a, &room, &board(&a, &room), "start").await.unwrap();
    let worker = queued(&a, &room, "a");
    input(&a, &worker);
    finish(&a, &worker, "Worker done");

    // Commander ("b") now has a queued isolated report turn on a non-room thread.
    let report = queued(&a, &room, "b");
    let report_thread: String = a
        .db()
        .query_row(
            "SELECT thread_id FROM thread_tasks WHERE task_id=?1",
            [&report],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(report_thread, thread(&room));

    // Waking the commander for a room chat message must NOT be swallowed by the queued report.
    let woke = super::conversation::wake(&a, &a.db(), &room, "b", false).unwrap();
    assert!(
        woke,
        "queued isolated report must not swallow room chat wake"
    );
    let room_chat_queued: i64 = a
        .db()
        .query_row(
            "SELECT count(*) FROM room_runs r
             JOIN tasks t ON t.id=r.task_id
             JOIN thread_tasks tt ON tt.task_id=t.id
             WHERE r.room_id=?1 AND t.bot_id='b' AND t.status='queued' AND tt.thread_id=?2",
            params![room, thread(&room)],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(room_chat_queued, 1);
}

#[tokio::test]
async fn an_approval_outcome_and_its_continuation_commit_together() {
    let (a, _dir, room) = fixture().await;
    let (_, api, _docs) = started(&a, &room).await;
    let card = worker_card(&a, &api, "FixtureEditor");
    // A deferred foreign key is checked at commit, so an outcome committed before its message is
    // refused. In such a gap the worker's own turn could end and settle the step without the result.
    a.db()
        .execute_batch(
            "CREATE TABLE told(id INTEGER PRIMARY KEY);
             CREATE TABLE owed(id INTEGER REFERENCES told(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER owe AFTER UPDATE OF status ON connector_actions
               WHEN NEW.status='executed' BEGIN INSERT INTO owed VALUES(1); END;
             CREATE TRIGGER tell AFTER INSERT ON bot_messages
               BEGIN INSERT OR IGNORE INTO told VALUES(1); END;",
        )
        .unwrap();
    assert_eq!(approve_card(&a, &card).await["status"], "executed");
    let resumed = queued(&a, &room, "a");
    finish(&a, &api, "waiting-for-card");
    let step = board(&a, &room)["tasks"][0].take();
    assert_eq!(step["status"], "running");
    assert_eq!(step["task_id"], resumed);
    assert!(input(&a, &resumed).contains("FixtureEditor"));
}

#[tokio::test]
async fn a_dropped_permission_card_leaves_a_finished_step_completed() {
    let (a, _dir, room) = fixture().await;
    let (_, api, _docs) = started(&a, &room).await;
    let wait = std::time::Duration::from_secs(60);
    let ask = approvals::permission::ask(
        &a,
        "a",
        &api,
        crate::runner::Access::Workspace,
        json!({"tool_name":"Bash","input":{"command":"npm test"}}),
        wait,
    );
    // The engine gives up on the question and the run goes on without that step.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), ask)
            .await
            .is_err()
    );
    let card: (String, String) = a
        .db()
        .query_row(
            "SELECT connector,status FROM connector_actions WHERE task_id=?1",
            [&api],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(card, ("permission".into(), "cancelled".into()));
    finish(&a, &api, "api-ready");
    let step = board(&a, &room)["tasks"][0].take();
    assert_eq!(step["status"], "completed");
    assert_eq!(step["summary"], "api-ready");
}

#[tokio::test]
async fn a_step_finished_by_a_backup_engine_is_completed() {
    let (a, _dir, room) = fixture().await;
    a.db()
        .execute("UPDATE bots SET provider='claude' WHERE id='a'", [])
        .unwrap();
    let (_, api, _docs) = started(&a, &room).await;
    {
        let c = a.db();
        event(&c, &api, "running", json!({"provider":"claude"})).unwrap();
        crate::task_context::hand_to(&c, &api, "codex").unwrap();
        event(&c, &api, "fallback", json!({"from":"claude","to":"codex"})).unwrap();
    }
    finish(&a, &api, "api-ready");
    let step = board(&a, &room)["tasks"][0].take();
    assert_eq!(step["status"], "completed");
    assert_eq!(step["summary"], "api-ready");
}

#[tokio::test]
async fn retrying_failed_acceptance_report_via_room_turn_retry_is_rejected() {
    let (a, _dir, room) = fixture().await;
    let lead = request(&a, &room, "Run one step").await;
    input(&a, &lead);
    let one_step = json!({"title":"Single","tasks":[{"bot_id":"a","title":"Write"}]});
    propose(&a, &lead, &one_step);
    let _ = action(&a, &room, &board(&a, &room), "start").await.unwrap();
    let worker = queued(&a, &room, "a");
    input(&a, &worker);
    finish(&a, &worker, "Worker done");

    // Commander ("b") now has the isolated acceptance report task.
    let report = queued(&a, &room, "b");
    assert_eq!(board(&a, &room)["report"], report);
    input(&a, &report);
    a.db()
        .execute("UPDATE tasks SET status='failed' WHERE id=?1", [&report])
        .unwrap();
    pass(&a, &mut a.db(), &report);
    let failed_board = board(&a, &room);
    assert_eq!(failed_board["phase"], "failed");
    assert_eq!(failed_board["report"], report);

    // Calling the chat-turn retry endpoint on the failed acceptance report must fail with 409
    // instead of waking the commander with an empty planner prompt and corrupting coordination.
    let err = super::conversation::retry(State(a.clone()), Path((room.clone(), report.clone())))
        .await
        .unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);
    assert!(active(&a.db(), &room).unwrap().is_empty());
    let still_board = board(&a, &room);
    assert_eq!(still_board["phase"], "failed");
    assert_eq!(still_board["report"], report);
    assert!(still_board.get("revision").is_none());

    // Retrying via the coordination board still works and queues a fresh acceptance report.
    let _ = action(&a, &room, &still_board, "retry").await.unwrap();
    let new_report = queued(&a, &room, "b");
    assert_ne!(new_report, report);
    assert_eq!(board(&a, &room)["phase"], "running");
    assert_eq!(board(&a, &room)["report"], new_report);
}

#[tokio::test]
async fn worker_receives_room_attachments_and_plan_parses_backticks_and_long_cjk() {
    let (a, dir, room) = fixture().await;
    let ws_commander = dir.path().join("ws-commander");
    let ws_worker_a = dir.path().join("ws-worker-a");
    let ws_worker_c = dir.path().join("ws-worker-c");
    for ws in [&ws_commander, &ws_worker_a, &ws_worker_c] {
        std::fs::create_dir_all(ws).unwrap();
    }
    {
        let c = a.db();
        c.execute(
            "UPDATE bots SET project=?1 WHERE id='b'",
            [ws_commander.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "UPDATE bots SET project=?1 WHERE id='a'",
            [ws_worker_a.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "UPDATE bots SET project=?1 WHERE id='c'",
            [ws_worker_c.to_str().unwrap()],
        )
        .unwrap();
    }

    // Send a user message in the room and attach a file to that user task.
    let sent = bot_workbench::send(
        State(a.clone()),
        Path(room.clone()),
        to_room(json!({"content":"Analyze attached spec","request_id":Uuid::new_v4().to_string()})),
    )
    .await
    .unwrap()
    .0;
    let user_task = sent["task"]["id"].as_str().unwrap().to_owned();
    for _ in 0..100 {
        if task(&a.db(), &user_task).unwrap()["status"] == "completed" {
            break;
        }
        tokio::task::yield_now().await;
    }
    {
        let c = a.db();
        c.execute(
            "INSERT INTO attachments(id,bot_id,filename,content,size_bytes,sha256,status)
             VALUES('spec1',?1,'spec.csv',x'612c620a312c32',7,'sha','sent')",
            [&room],
        )
        .unwrap();
        c.execute(
            "INSERT INTO task_attachments(task_id,attachment_id,position) VALUES(?1,'spec1',0)",
            [&user_task],
        )
        .unwrap();
    }

    let lead = queued(&a, &room, "b");
    let lead_prompt = input(&a, &lead);
    assert!(
        lead_prompt.contains("spec1/spec.csv"),
        "commander should see attachment: {lead_prompt}"
    );
    assert!(
        lead_prompt.contains("instruction 简明（≤1000字，不嵌代码块）"),
        "planner prompt should guide concise instructions: {lead_prompt}"
    );
    assert!(ws_commander
        .join(".genmubot/attachments/spec1/spec.csv")
        .exists());
    assert!(!ws_worker_a
        .join(".genmubot/attachments/spec1/spec.csv")
        .exists());

    // Instruction embeds triple backticks AND >1000 CJK chars (>3600 UTF-8 bytes, <=3000 chars).
    let long_cjk = format!(
        "请阅读附件并校验这段示例：\n```sql\nSELECT 1;\n```\n补充要求：{}",
        "字".repeat(1200)
    );
    assert!(long_cjk.len() > 3500 && long_cjk.chars().count() < 3000);
    let proposal_json = json!({
        "title": "Spec analysis",
        "tasks": [
            {"bot_id": "a", "title": "Parse spec", "instruction": long_cjk, "depends_on": []}
        ]
    });
    propose(&a, &lead, &proposal_json);
    let current_board = board(&a, &room);
    assert_eq!(
        current_board["phase"], "proposed",
        "plan with embedded backticks and 1200+ CJK chars should parse cleanly: {current_board}"
    );

    let _ = action(&a, &room, &current_board, "start").await.unwrap();
    let worker_turn = queued(&a, &room, "a");
    let worker_prompt = input(&a, &worker_turn);
    // Worker 'a' in its own isolated workspace now receives the handed-over file and path note!
    let handed_path = ws_worker_a.join(".genmubot/attachments/spec1/spec.csv");
    assert!(
        handed_path.exists(),
        "attachment should be handed over to worker workspace"
    );
    assert_eq!(std::fs::read(&handed_path).unwrap(), b"a,b\n1,2");
    assert!(
        worker_prompt.contains(".genmubot/attachments/spec1/spec.csv"),
        "worker brief should list handed-over file path: {worker_prompt}"
    );
    // A run on another computer is sent the attachments of its own task.
    let sent = crate::attachments::for_task(&a.db(), &worker_turn).unwrap();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["id"], "spec1");
    // Unassigned member 'c' does not get the attachment copied eagerly.
    assert!(!ws_worker_c
        .join(".genmubot/attachments/spec1/spec.csv")
        .exists());

    finish(&a, &worker_turn, "Parsed 1 row cleanly.");
    let report_turn = queued(&a, &room, "b");
    let report_prompt = input(&a, &report_turn);
    assert!(
        report_prompt.contains("用自然易懂的话直接告诉用户结果和交付文件位置"),
        "{report_prompt}"
    );
    assert!(
        report_prompt.contains("不要向用户直出 pending/running/completed"),
        "{report_prompt}"
    );
}
