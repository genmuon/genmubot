//! Immutable execution identity: changing a bot only affects future tasks.
use super::*;
pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS bot_execution_versions(bot_id TEXT PRIMARY KEY REFERENCES bots(id),generation INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS task_context(task_id TEXT PRIMARY KEY REFERENCES tasks(id),provider TEXT NOT NULL,project TEXT NOT NULL,generation INTEGER NOT NULL);
CREATE TRIGGER IF NOT EXISTS snapshot_task_context AFTER INSERT ON tasks BEGIN
INSERT INTO task_context SELECT NEW.id,b.provider,b.project,COALESCE(v.generation,0) FROM bots b LEFT JOIN bot_execution_versions v ON v.bot_id=b.id WHERE b.id=NEW.bot_id;
END;
CREATE TRIGGER IF NOT EXISTS immutable_task_context BEFORE UPDATE ON task_context BEGIN SELECT RAISE(ABORT,'Task execution context is immutable'); END;")
}
pub fn get(c: &Connection, id: &str) -> rusqlite::Result<(String, String, i64)> {
    c.query_row(
        "SELECT provider,project,generation FROM task_context WHERE task_id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
}
/// The one change a run's context takes: another engine finishing the run its own could not.
pub fn hand_to(c: &Connection, task: &str, provider: &str) -> rusqlite::Result<()> {
    let (_, project, generation) = get(c, task)?;
    let tx = c.unchecked_transaction()?;
    tx.execute("DELETE FROM task_context WHERE task_id=?1", [task])?;
    tx.execute(
        "INSERT INTO task_context VALUES(?1,?2,?3,?4)",
        params![task, provider, project, generation],
    )?;
    tx.commit()
}
/// A following conversation resolves its engine when the queued turn starts.
pub fn select_queued_engine(c: &Connection, task: &str, provider: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO task_context(task_id,provider,project,generation)
         SELECT task_id,?2,project,generation FROM task_context
         WHERE task_id=?1 AND provider<>?2 AND EXISTS(
           SELECT 1 FROM tasks WHERE id=?1 AND status='queued')",
        params![task, provider],
    )?;
    Ok(())
}
/// Tasks queued during a copy start on the resulting active execution node.
pub fn select_queued_generation(
    c: &Connection,
    task: &str,
    generation: i64,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO task_context(task_id,provider,project,generation)
         SELECT task_id,provider,project,?2 FROM task_context
         WHERE task_id=?1 AND generation<>?2 AND EXISTS(
           SELECT 1 FROM tasks WHERE id=?1 AND status='queued')",
        params![task, generation],
    )?;
    Ok(())
}

pub fn generation(c: &Connection, bot: &str) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COALESCE((SELECT generation FROM bot_execution_versions WHERE bot_id=?1),0)",
        [bot],
        |r| r.get(0),
    )
}

pub fn compatible(c: &Connection, task: &str, bot: &Value) -> rusqlite::Result<bool> {
    let (provider, project, version) = get(c, task)?;
    let current = generation(c, bot["id"].as_str().unwrap())?;
    Ok(bot["provider"] == provider && bot["project"] == project && current == version)
}
/// True while a run holds the bot, including the moments its process is being cleaned up.
pub fn running(a: &App, c: &Connection, bot: &str) -> rusqlite::Result<bool> {
    let live: i64 = c.query_row(
        "SELECT count(*) FROM tasks WHERE bot_id=?1 AND status='running'",
        [bot],
        |r| r.get(0),
    )?;
    Ok(live > 0 || cleaning_up(a, c, bot)?)
}
fn cleaning_up(a: &App, c: &Connection, bot: &str) -> rusqlite::Result<bool> {
    let tasks: Vec<String> = a.stops.lock().unwrap().keys().cloned().collect();
    if tasks.is_empty() {
        return Ok(false);
    }
    let ids_json = serde_json::to_string(&tasks).unwrap_or_else(|_| "[]".into());
    c.prepare_cached(
        "SELECT EXISTS(
             SELECT 1 FROM tasks
             WHERE bot_id = ?1 AND id IN (SELECT value FROM json_each(?2))
         )",
    )?
    .query_row(params![bot, ids_json], |r| r.get(0))
}
const TASKS_ACTIVE: &str = "等这个 Bot 正在处理和排队的消息都完成";
const CLEANING_UP: &str = "等这个 Bot 的后台清理完成";

pub fn change_blocker(a: &App, c: &Connection, id: &str) -> rusqlite::Result<Option<&'static str>> {
    if a.hooks.execution().moving(a, id) {
        return Ok(Some(bot_workbench::WORK_COPYING));
    }
    let active: i64 = c
        .prepare_cached(
            "SELECT count(*) FROM tasks WHERE bot_id=?1 AND status IN ('queued','running')",
        )?
        .query_row([id], |r| r.get(0))?;
    if active > 0 {
        return Ok(Some(TASKS_ACTIVE));
    }
    if cleaning_up(a, c, id)? {
        return Ok(Some(CLEANING_UP));
    }
    Ok(None)
}
pub fn enrich(a: &App, c: &Connection, bot: &mut Value) -> rusqlite::Result<()> {
    enrich_from(a, c, bot, None, None)
}

pub fn enrich_from(
    a: &App,
    c: &Connection,
    bot: &mut Value,
    catalogue: Option<&providers::CompanyCatalogue>,
    batch: Option<&bot_config::BatchData>,
) -> rusqlite::Result<()> {
    let chosen_computer = batch.map(|b| b.chosen_computer(bot["id"].as_str().unwrap()));
    a.hooks.enrichment().enrich_bot_model(
        a,
        c,
        bot,
        catalogue,
        chosen_computer,
        batch.and_then(|b| b.team_model_prefs()),
    )?;
    let id = bot["id"].as_str().unwrap();
    let provider = bot["provider"].as_str().unwrap_or_default();
    let project = bot["project"].as_str().unwrap_or_default();
    let unavailable = runner::project_tools_unavailable(provider, false)
        && match batch {
            Some(b) => b.managed_project(id, project).is_none(),
            None => bot_config::managed_project(a, c, id, project).is_none(),
        };
    let folder_move = match batch {
        Some(b) => b.move_status(id),
        None => a.hooks.execution().move_status(a, c, id)?,
    };
    let reason = match batch {
        Some(b) => {
            if b.is_moving(id) {
                Some(bot_workbench::WORK_COPYING)
            } else if b.has_active_tasks(id) {
                Some(TASKS_ACTIVE)
            } else if b.is_cleaning_up(id) {
                Some(CLEANING_UP)
            } else {
                None
            }
        }
        None => change_blocker(a, c, id)?,
    };
    if let Some(computer) = bot["computer"].as_str().filter(|_| {
        !a.hooks.policy().shared(a)
            && a.hooks
                .policy()
                .caps(a)
                .is_some_and(|caps| !caps.move_personal_bots)
    }) {
        let is_running = match batch {
            Some(b) => b.is_running(id),
            None => running(a, c, id)?,
        };
        let stop_pending = is_running
            || !a
                .computers
                .desktop(computer)
                .is_some_and(|(_, online)| online);
        bot["can_return_to_server"] = true.into();
        bot["node_stop_pending"] = stop_pending.into();
    }
    if let Some(folder_move) = folder_move {
        bot["folder_move"] = folder_move;
    }
    bot["can_change_provider"] = json!(reason.is_none() && !a.shutting_down.load(Ordering::SeqCst));
    bot["provider_change_blocked_reason"] = json!(reason);
    bot["project_tools_unavailable"] = json!(unavailable);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> App {
        let project = std::env::temp_dir().canonicalize().unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','codex',?1)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('old','b','prompt','stopped','old')",[]).unwrap();
        app(c)
    }
    #[tokio::test]
    async fn bot_list_reports_when_the_engine_cannot_offer_project_tools() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let workspaces = root.join("workspaces");
        let mut a = fixture();
        a.workspace_root = Arc::new(workspaces.clone());
        let cases = [
            ("existing-cursor", "cursor", false, false),
            ("existing-antigravity", "antigravity", false, cfg!(unix)),
            ("managed-cursor", "cursor", true, false),
            ("managed-antigravity", "antigravity", true, false),
            ("existing-codex", "codex", false, false),
        ];
        {
            let c = a.db.lock().unwrap();
            for (id, provider, managed, _) in cases {
                let project = if managed { &workspaces } else { &root }.join(id);
                std::fs::create_dir_all(&project).unwrap();
                let project = project.to_str().unwrap();
                c.execute(
                    "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,?2,?3)",
                    params![id, provider, project],
                )
                .unwrap();
                if managed {
                    c.execute(
                        "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
                        params![id, project],
                    )
                    .unwrap();
                }
            }
        }

        let Json(response) = bot_workbench::list(State(a)).await.unwrap();
        let bots = response["bots"].as_array().unwrap();
        for (id, _, _, unavailable) in cases {
            let bot = bots.iter().find(|bot| bot["id"] == id).unwrap();
            let flag = bot.get("project_tools_unavailable");
            if unavailable {
                assert_eq!(flag, Some(&Value::Bool(true)), "{id}");
            } else {
                assert!(matches!(flag, None | Some(Value::Bool(false))), "{id}");
            }
        }
    }
    #[tokio::test]
    async fn provider_switch_preserves_task_snapshot() {
        let project = std::env::temp_dir().canonicalize().unwrap();
        let project = project.to_str().unwrap().to_owned();
        let a = fixture();
        event(
            &a.db.lock().unwrap(),
            "old",
            "output",
            json!({"type":"thread.started","thread_id":"codex-original"}),
        )
        .unwrap();
        let changed = bot_config::patch(
            State(a.clone()),
            Path("b".into()),
            Json(json!({"provider":"claude"})),
        )
        .await
        .unwrap();
        assert_eq!(changed["provider"], "claude");
        assert_eq!(changed["can_change_provider"], true);
        {
            let c = a.db.lock().unwrap();
            assert!(!compatible(&c, "old", &bot_workbench::bot(&a, &c, "b").unwrap()).unwrap());
            assert_eq!(
                get(&c, "old").unwrap(),
                ("codex".into(), project.clone(), 0)
            );
            assert_eq!(task(&c, "old").unwrap()["provider"], "codex");
            assert_eq!(
                native_session(&c, "old")
                    .unwrap()
                    .map(|(id, _)| id)
                    .as_deref(),
                Some("codex-original")
            );
            c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('new','b','prompt','stopped','new')",[]).unwrap();
            assert_eq!(
                get(&c, "new").unwrap(),
                ("claude".into(), project.clone(), 1)
            );
            assert!(compatible(&c, "new", &bot_workbench::bot(&a, &c, "b").unwrap()).unwrap());
            event(
                &c,
                "new",
                "output",
                json!({"type":"thread.started","thread_id":"wrong-provider"}),
            )
            .unwrap();
            assert!(native_session(&c, "new").unwrap().is_none());
            event(
                &c,
                "new",
                "output",
                json!({"type":"system","session_id":"claude-session"}),
            )
            .unwrap();
            assert_eq!(
                native_session(&c, "new")
                    .unwrap()
                    .map(|(id, _)| id)
                    .as_deref(),
                Some("claude-session")
            );
            // A second attempt may have ended before it could save any session.
            // Never resume a previous provider's session in that case.
            event(
                &c,
                "new",
                "output",
                json!({"type":"user","checkpoint_saved":true}),
            )
            .unwrap();
            event(
                &c,
                "new",
                "fallback",
                json!({"to":"claude","vendor":"other"}),
            )
            .unwrap();
            assert!(native_session(&c, "new").unwrap().is_none());
            assert_eq!(crate::last_batch_saved(&c, "new").unwrap(), None);
            assert!(c
                .execute(
                    "UPDATE task_context SET provider='cursor' WHERE task_id='old'",
                    []
                )
                .is_err());
        }
        let _ = bot_config::patch(
            State(a.clone()),
            Path("b".into()),
            Json(json!({"provider":"codex"})),
        )
        .await
        .unwrap();
        let c = a.db.lock().unwrap();
        init(&c).unwrap();
        assert!(!compatible(&c, "old", &bot_workbench::bot(&a, &c, "b").unwrap()).unwrap());
        assert_eq!(get(&c, "old").unwrap().0, "codex");
        assert_eq!(get(&c, "new").unwrap().0, "claude");
        assert_eq!(
            c.query_row(
                "SELECT generation FROM bot_execution_versions WHERE bot_id='b'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
    }
    #[tokio::test]
    async fn provider_switch_rejects_active_runs_and_cleanup() {
        let a = fixture();
        for status in ["queued", "running"] {
            a.db.lock()
                .unwrap()
                .execute("UPDATE tasks SET status=?1 WHERE id='old'", [status])
                .unwrap();
            assert_eq!(
                bot_config::patch(
                    State(a.clone()),
                    Path("b".into()),
                    Json(json!({"provider":"cursor"}))
                )
                .await
                .unwrap_err()
                .0,
                StatusCode::CONFLICT
            );
        }
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='stopped' WHERE id='old'", [])
            .unwrap();
        let (tx, _rx) = watch::channel(false);
        a.stops.lock().unwrap().insert("old".into(), tx);
        assert_eq!(
            bot_config::patch(
                State(a.clone()),
                Path("b".into()),
                Json(json!({"provider":"cursor"}))
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::CONFLICT
        );
        {
            let c = a.db.lock().unwrap();
            assert!(running(&a, &c, "b").unwrap());
            a.stops.lock().unwrap().clear();
            assert!(!running(&a, &c, "b").unwrap());
        }
        assert!(bot_config::patch(
            State(a),
            Path("b".into()),
            Json(json!({"provider":"cursor"}))
        )
        .await
        .is_ok());
    }
}
