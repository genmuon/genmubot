//! The GitHub PRs a bot has linked in its own runs, with their state read through the
//! owner's GitHub connection. Read-only; shown when the owner hovers a bot in developer mode.
use crate::{ApiResult, App};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub mod ci;
pub mod follow;
pub mod preview;
pub mod source;

const LIMIT: usize = 8;
const FIELDS: &str = "number title state isDraft updatedAt headRefName additions deletions \
    mergeable reviewDecision statusCheckRollup { state }";

pub fn part(value: &str, extra: &[u8]) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || extra.contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TrackedPull {
    pub bot_id: String,
    pub bot_name: String,
    pub repo: String,
    pub number: u64,
    pub thread_id: String,
    pub author: Option<String>,
    pub head_branch: Option<String>,
    pub following: bool,
    pub working: bool,
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_tracked_pulls(
             bot_id TEXT NOT NULL,
             repo TEXT NOT NULL COLLATE NOCASE,
             number INTEGER NOT NULL,
             thread_id TEXT NOT NULL DEFAULT '',
             author TEXT,
             head_branch TEXT,
             updated_at TEXT NOT NULL,
             PRIMARY KEY(bot_id, repo, number)
         );
         CREATE INDEX IF NOT EXISTS idx_bot_tracked_pulls_repo ON bot_tracked_pulls(repo, number);",
    )
}

pub fn record(
    c: &Connection,
    bot_id: &str,
    repo: &str,
    number: u64,
    thread_id: &str,
    author: Option<&str>,
    head_branch: Option<&str>,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO bot_tracked_pulls(bot_id, repo, number, thread_id, author, head_branch, updated_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         ON CONFLICT(bot_id, repo, number) DO UPDATE SET
             repo = excluded.repo,
             thread_id = CASE WHEN excluded.thread_id <> '' THEN excluded.thread_id ELSE bot_tracked_pulls.thread_id END,
             author = COALESCE(excluded.author, bot_tracked_pulls.author),
             head_branch = COALESCE(excluded.head_branch, bot_tracked_pulls.head_branch),
             updated_at = excluded.updated_at",
        params![bot_id, repo, number as i64, thread_id, author, head_branch],
    )?;
    Ok(())
}

fn tracked_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TrackedPull> {
    Ok(TrackedPull {
        bot_id: r.get(0)?,
        bot_name: r.get(1)?,
        repo: r.get(2)?,
        number: r.get::<_, i64>(3)? as u64,
        thread_id: r.get(4)?,
        author: r.get(5)?,
        head_branch: r.get(6)?,
        following: r.get(7)?,
        working: r.get(8)?,
    })
}

const TRACKED_PULL_SELECT: &str = "SELECT p.bot_id,
                b.name,
                p.repo,
                p.number,
                p.thread_id,
                p.author,
                p.head_branch,
                f.bot_id IS NOT NULL,
                EXISTS(
                    SELECT 1 FROM tasks t
                    LEFT JOIN thread_tasks tt ON tt.task_id = t.id
                    WHERE t.bot_id = p.bot_id
                      AND t.status IN ('queued', 'running')
                      AND COALESCE(tt.thread_id, '') = p.thread_id
                )
         FROM bot_tracked_pulls p
         JOIN bots b ON b.id = p.bot_id
         LEFT JOIN bot_metadata m ON m.bot_id = p.bot_id
         LEFT JOIN bot_pull_follows f ON f.bot_id = p.bot_id";

#[cfg(test)]
pub fn tracked_for_pull(
    c: &Connection,
    repo: &str,
    number: u64,
) -> rusqlite::Result<Vec<TrackedPull>> {
    tracked_for_pulls(c, repo, &[number])
}

pub(crate) fn tracked_for_pulls(
    c: &Connection,
    repo: &str,
    numbers: &[u64],
) -> rusqlite::Result<Vec<TrackedPull>> {
    if numbers.is_empty() || !crate::schema::table_exists(c, "bot_tracked_pulls")? {
        return Ok(Vec::new());
    }
    let mut stmt = c.prepare_cached(&format!(
        "{TRACKED_PULL_SELECT}
         WHERE p.repo = ?1 COLLATE NOCASE
           AND p.number IN (SELECT value FROM json_each(?2))
           AND m.deleted_at IS NULL
           AND (p.thread_id = '' OR NOT EXISTS(SELECT 1 FROM closed_bot_threads cb WHERE cb.thread_id = p.thread_id))
         ORDER BY p.updated_at DESC, p.bot_id ASC"
    ))?;
    let rows = stmt
        .query_map(
            params![repo, serde_json::to_string(numbers).expect("PR numbers")],
            tracked_row,
        )?
        .collect();
    rows
}

pub fn latest_for_thread(
    c: &Connection,
    bot_id: &str,
    thread_id: &str,
) -> rusqlite::Result<Option<TrackedPull>> {
    if !crate::schema::table_exists(c, "bot_tracked_pulls")? {
        return Ok(None);
    }
    c.query_row(
        &format!(
            "{TRACKED_PULL_SELECT}
         WHERE p.bot_id = ?1
           AND p.thread_id = ?2
           AND m.deleted_at IS NULL
           AND (p.thread_id = '' OR NOT EXISTS(SELECT 1 FROM closed_bot_threads cb WHERE cb.thread_id = p.thread_id))
         ORDER BY p.updated_at DESC, p.rowid DESC
         LIMIT 1"
        ),
        params![bot_id, thread_id],
        tracked_row,
    )
    .optional()
}

fn purge_where<P: rusqlite::Params + Copy>(
    c: &Connection,
    predicate: &str,
    params: P,
) -> rusqlite::Result<usize> {
    if !crate::schema::table_exists(c, "bot_tracked_pulls")? {
        return Ok(0);
    }
    if crate::schema::table_exists(c, "bot_pull_marks")? {
        c.execute(
            &format!(
                "DELETE FROM bot_pull_marks
                 WHERE EXISTS(
                     SELECT 1 FROM bot_tracked_pulls p
                     WHERE p.bot_id = bot_pull_marks.bot_id
                       AND lower(p.repo) || '#' || p.number = bot_pull_marks.pull
                       AND ({predicate})
                 )"
            ),
            params,
        )?;
    }
    c.execute(
        &format!("DELETE FROM bot_tracked_pulls AS p WHERE {predicate}"),
        params,
    )
}

pub fn purge_thread(c: &Connection, bot_id: &str, thread_id: &str) -> rusqlite::Result<usize> {
    purge_where(
        c,
        "p.bot_id = ?1 AND p.thread_id = ?2",
        params![bot_id, thread_id],
    )
}

pub fn purge_thread_prefix(c: &Connection, prefix: &str) -> rusqlite::Result<usize> {
    purge_where(c, "substr(p.thread_id, 1, length(?1)) = ?1", [prefix])
}

pub fn purge_author(c: &Connection, author: &str) -> rusqlite::Result<usize> {
    purge_where(c, "p.author = ?1", [author])
}

pub fn thread_visible_for_pulls(a: &App, headers: &HeaderMap, bot: &str, thread: &str) -> bool {
    let policy = a.hooks.policy();
    if !policy.shared(a) {
        return true;
    }
    if !policy.central_bot_allowed(headers, bot) {
        return false;
    }
    if policy.admin(headers) {
        return true;
    }
    let Some((user, _)) = policy.author(a, headers) else {
        return !thread.starts_with("u-");
    };
    policy.central_thread_matches(
        thread,
        crate::hooks::CentralThreadQuery::MemberVisible {
            user: &user,
            bot,
            main: policy.central_main_header(headers),
            private: policy.central_private_enabled(headers),
        },
    )
}

/// Every `github.com/owner/repo/pull/N` in `text`, in order (`/pull/new/…` is not a PR).
pub fn links(text: &str) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices("github.com/") {
        let mut parts = text[at + 11..].splitn(4, '/');
        let (Some(owner), Some(repo), Some("pull"), Some(rest)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if part(owner, b"") && part(repo, b"._") {
            if let Some(number) = rest[..digits].parse().ok().filter(|&n: &u64| n > 0) {
                found.push((format!("{owner}/{repo}"), number));
            }
        }
    }
    found
}

/// The bot's PRs, newest mention first, without repeats.
#[cfg(test)]
fn mentioned(c: &rusqlite::Connection, bot: &str) -> rusqlite::Result<Vec<(String, u64)>> {
    // Known limit: LIKE scan of the bot's events; add a PR table filled at run time if it gets slow.
    let mut rows = c.prepare(
        "SELECT e.data FROM events e JOIN tasks t ON t.id=e.task_id
         WHERE t.bot_id=?1 AND e.data LIKE '%github.com/%/pull/%' ORDER BY e.id DESC",
    )?;
    let mut pulls: Vec<(String, u64)> = Vec::new();
    for data in rows.query_map([bot], |r| r.get::<_, String>(0))? {
        // A run's own text: last link first, like the rows.
        for pull in links(&data?).into_iter().rev() {
            if !pulls
                .iter()
                .any(|(repo, n)| *n == pull.1 && repo.eq_ignore_ascii_case(&pull.0))
            {
                pulls.push(pull);
                if pulls.len() == LIMIT {
                    return Ok(pulls);
                }
            }
        }
    }
    Ok(pulls)
}

/// `head` is asked for once, beside the PRs.
fn query(pulls: &[(String, u64)], asked: &str, head: &str) -> Value {
    let mut params = Vec::new();
    let mut fields = format!("{head}\n");
    let mut variables = serde_json::Map::new();
    for (i, (repo, number)) in pulls.iter().enumerate() {
        let (owner, name) = repo.split_once('/').expect("validated repository name");
        params.push(format!("$o{i}: String!, $n{i}: String!, $k{i}: Int!"));
        fields.push_str(&format!(
            "p{i}: repository(owner: $o{i}, name: $n{i}) {{ pullRequest(number: $k{i}) {{ {asked} }} }}\n"
        ));
        variables.insert(format!("o{i}"), json!(owner));
        variables.insert(format!("n{i}"), json!(name));
        variables.insert(format!("k{i}"), json!(number));
    }
    json!({
        "query": format!("query BotPulls({}) {{\n{fields}}}", params.join(", ")),
        "variables": variables,
    })
}

fn brief(repo: &str, number: u64, pull: &Value) -> Value {
    let mut row = json!({
        "repo": repo, "number": number,
        "url": format!("https://github.com/{repo}/pull/{number}"),
    });
    if !pull.is_object() {
        return row;
    }
    let state = match (pull["state"].as_str(), pull["isDraft"] == true) {
        (Some("OPEN"), true) => "draft",
        (Some("OPEN"), false) => "open",
        (Some("MERGED"), _) => "merged",
        (Some("CLOSED"), _) => "closed",
        _ => return row,
    };
    let open = matches!(state, "open" | "draft");
    row["state"] = json!(state);
    row["title"] = pull["title"].clone();
    row["branch"] = pull["headRefName"].clone();
    row["additions"] = pull["additions"].clone();
    row["deletions"] = pull["deletions"].clone();
    row["updated_at"] = pull["updatedAt"].clone();
    if open {
        row["checks"] = json!(match ci::status_context_status(
            pull["statusCheckRollup"]["state"].as_str(),
        ) {
            "unavailable" => "none",
            state => state,
        });
        row["conflict"] = json!(pull["mergeable"] == "CONFLICTING");
        row["changes_requested"] = json!(pull["reviewDecision"] == "CHANGES_REQUESTED");
    }
    row
}

async fn installed_pulls(
    a: &App,
    mut pulls: Vec<(String, u64)>,
) -> Result<Vec<(String, u64)>, String> {
    if !pulls.is_empty() && a.hooks.policy().shared(a) {
        let (repos, _) = a.connectors.github_project_repositories(a).await?;
        pulls.retain(|(name, _)| repos.iter().any(|repo| repo.eq_ignore_ascii_case(name)));
    }
    Ok(pulls)
}

#[derive(Deserialize)]
pub struct ListOptions {
    #[serde(default)]
    links_only: bool,
}

fn rows(pulls: &[(String, u64)], data: Option<&Value>) -> Vec<Value> {
    pulls
        .iter()
        .enumerate()
        .map(|(i, (repo, n))| {
            let pull = data.map_or(&Value::Null, |d| &d[format!("p{i}")]["pullRequest"]);
            brief(repo, *n, pull)
        })
        .collect()
}

fn push_unique_pull(pulls: &mut Vec<(String, u64)>, pull: (String, u64)) -> bool {
    if pulls
        .iter()
        .any(|(repo, n)| *n == pull.1 && repo.eq_ignore_ascii_case(&pull.0))
    {
        return false;
    }
    pulls.push(pull);
    pulls.len() >= LIMIT
}

/// The bot's PRs visible to the caller, newest first, without repeats.
fn visible_pulls(
    a: &App,
    c: &Connection,
    bot: &str,
    headers: &HeaderMap,
) -> rusqlite::Result<Vec<(String, u64)>> {
    let mut pulls: Vec<(String, u64)> = Vec::new();
    let has_closed = crate::schema::table_exists(c, "closed_bot_threads")?;
    if crate::schema::table_exists(c, "bot_tracked_pulls")? {
        let closed_clause = if has_closed {
            "AND (p.thread_id = '' OR NOT EXISTS(SELECT 1 FROM closed_bot_threads cb WHERE cb.thread_id = p.thread_id))"
        } else {
            ""
        };
        let mut stmt = c.prepare(&format!(
            "SELECT p.repo, p.number, p.thread_id
             FROM bot_tracked_pulls p
             WHERE p.bot_id = ?1 {closed_clause}
             ORDER BY p.updated_at DESC, p.rowid DESC"
        ))?;
        for row in stmt.query_map([bot], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (repo, number, thread_id) = row?;
            if number == 0 || !thread_visible_for_pulls(a, headers, bot, &thread_id) {
                continue;
            }
            if push_unique_pull(&mut pulls, (repo, number)) {
                return Ok(pulls);
            }
        }
    }
    let has_threads = crate::schema::table_exists(c, "thread_tasks")?;
    let has_forgotten = crate::schema::table_exists(c, "forgotten_turns")?;
    let (thread_col, thread_join) = if has_threads {
        (
            "COALESCE(tt.thread_id, '')",
            "LEFT JOIN thread_tasks tt ON tt.task_id = t.id",
        )
    } else {
        ("''", "")
    };
    let forgotten_clause = if has_threads && has_closed && has_forgotten {
        "AND NOT EXISTS(SELECT 1 FROM forgotten_turns f WHERE f.task_id = t.id)"
    } else {
        ""
    };
    let closed_clause = if has_threads && has_closed {
        "AND (tt.thread_id IS NULL OR NOT EXISTS(SELECT 1 FROM closed_bot_threads cb WHERE cb.thread_id = tt.thread_id))"
    } else {
        ""
    };
    let sql = format!(
        "SELECT e.data, {thread_col}
         FROM events e
         JOIN tasks t ON t.id = e.task_id
         {thread_join}
         WHERE t.bot_id = ?1
           AND e.data LIKE '%github.com/%/pull/%'
           {forgotten_clause}
           {closed_clause}
         ORDER BY e.id DESC"
    );
    let mut rows = c.prepare(&sql)?;
    for row in rows.query_map([bot], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (data, thread_id) = row?;
        if !thread_visible_for_pulls(a, headers, bot, &thread_id) {
            continue;
        }
        for pull in links(&data).into_iter().rev() {
            if push_unique_pull(&mut pulls, pull) {
                return Ok(pulls);
            }
        }
    }
    Ok(pulls)
}

pub async fn list(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Query(options): Query<ListOptions>,
) -> ApiResult {
    let db = a.clone();
    let pulls =
        tokio::task::spawn_blocking(move || visible_pulls(&db, &db.read_db(), &bot, &headers))
            .await
            .map_err(|_| crate::bad("没能读取 Bot 的 PR"))??;
    let Ok(pulls) = installed_pulls(&a, pulls).await else {
        return Ok(Json(json!({"pulls": [], "github": "unavailable"})));
    };
    if pulls.is_empty() {
        return Ok(Json(json!({"pulls": [], "github": "ok"})));
    }
    if options.links_only {
        return Ok(Json(
            json!({"pulls": rows(&pulls, None), "github": "pending"}),
        ));
    }
    let names: Vec<_> = pulls.iter().map(|(name, _)| name.as_str()).collect();
    let reply = a
        .connectors
        .github_repo_graphql(&a, &names, query(&pulls, FIELDS, ""))
        .await;
    let payload = match &reply {
        Ok(reply) if reply["status"] == 200 && reply["truncated"] == false => Some(&reply["data"]),
        _ => None,
    };
    let data = payload
        .and_then(|p| p.get("data"))
        .filter(|d| d.is_object());
    let rows = rows(&pulls, data);
    // GraphQL can return HTTP 200 for both complete failures and partial results.
    // Keep any readable PRs, but tell the card when some state could not be read.
    let complete = data.is_some()
        && !payload.is_some_and(|p| {
            p["errors"]
                .as_array()
                .is_some_and(|errors| !errors.is_empty())
        })
        && rows.iter().all(|row| row["state"].is_string());
    Ok(Json(json!({
        "pulls": rows,
        "github": if complete { "ok" } else { "unavailable" },
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_real_pulls_only() {
        let text = r#"remote: https://github.com/Org/app/pull/new/claude/x
            [PR #104](https://github.com/Org/app/pull/104)) and github.com/a/b.c/pull/7/files
            https://github.com/a/../pull/3 https://github.com/a/b/pull/0 https://github.com/a/b/issues/9"#;
        assert_eq!(
            links(text),
            vec![("Org/app".into(), 104), ("a/b.c".into(), 7)]
        );
    }

    #[test]
    fn newest_mention_first_without_repeats() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE tasks(id TEXT, bot_id TEXT);
             CREATE TABLE events(id INTEGER PRIMARY KEY, task_id TEXT, data TEXT);
             INSERT INTO tasks VALUES('t1','bot'),('t2','other');
             INSERT INTO events(task_id,data) VALUES
               ('t1','https://github.com/o/r/pull/1 then https://github.com/o/r/pull/2'),
               ('t2','https://github.com/o/r/pull/9'),
               ('t1','again https://github.com/O/R/pull/1');",
        )
        .unwrap();
        assert_eq!(
            mentioned(&c, "bot").unwrap(),
            vec![("O/R".into(), 1), ("o/r".into(), 2)]
        );
    }

    #[test]
    fn query_asks_for_each_pull_by_variables() {
        let q = query(&[("o/r".into(), 5), ("x/y.z".into(), 6)], FIELDS, "");
        assert!(q["query"]
            .as_str()
            .unwrap()
            .contains("p1: repository(owner: $o1, name: $n1)"));
        assert_eq!(q["variables"]["n1"], "y.z");
        assert_eq!(q["variables"]["k0"], 5);
    }

    #[test]
    fn brief_reads_github_state() {
        let open = brief(
            "o/r",
            3,
            &json!({"state": "OPEN", "isDraft": false, "title": "T", "headRefName": "claude/x",
                "additions": 12, "deletions": 4, "updatedAt": "2026-11-08T00:00:00Z",
                "mergeable": "CONFLICTING", "statusCheckRollup": {"state": "FAILURE"}}),
        );
        assert_eq!(open["state"], "open");
        assert_eq!(open["checks"], "failed");
        assert_eq!(open["conflict"], true);
        assert_eq!(open["branch"], "claude/x");
        let merged = brief("o/r", 4, &json!({"state": "MERGED", "title": "M"}));
        assert_eq!(merged["state"], "merged");
        assert!(merged.get("checks").is_none());
        let unknown = brief("o/r", 5, &Value::Null);
        assert_eq!(unknown["url"], "https://github.com/o/r/pull/5");
        assert!(unknown.get("state").is_none());
    }

    #[test]
    fn tracked_pulls_record_query_and_purge_case_insensitively() {
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        init(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES
                ('b1','Dev Bot','claude','/tmp'),
                ('b2','Deleted Bot','claude','/tmp');
             INSERT INTO bot_metadata(bot_id,deleted_at) VALUES
                ('b1',NULL),
                ('b2','2026-01-01T00:00:00Z');
             INSERT INTO bot_threads(id,bot_id) VALUES('u-alice-b1','b1'),('u-bob-b1','b1');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES
                ('t-run','b1','fix','running','k1');
             INSERT INTO thread_tasks(task_id,thread_id) VALUES('t-run','u-alice-b1');",
        )
        .unwrap();
        follow::set(&c, "b1", true).unwrap();
        record(
            &c,
            "b1",
            "Org/Repo",
            42,
            "u-alice-b1",
            Some("alice"),
            Some("feat/auth"),
        )
        .unwrap();
        // Upsert with different case preserves thread/author and updates branch.
        record(&c, "b1", "org/repo", 42, "", None, Some("feat/auth-v2")).unwrap();
        record(
            &c,
            "b2",
            "Org/Repo",
            42,
            "",
            Some("bob"),
            Some("feat/deleted"),
        )
        .unwrap();

        let rows = tracked_for_pull(&c, "ORG/REPO", 42).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0],
            TrackedPull {
                bot_id: "b1".into(),
                bot_name: "Dev Bot".into(),
                repo: "org/repo".into(),
                number: 42,
                thread_id: "u-alice-b1".into(),
                author: Some("alice".into()),
                head_branch: Some("feat/auth-v2".into()),
                following: true,
                working: true,
            }
        );

        let latest = latest_for_thread(&c, "b1", "u-alice-b1").unwrap().unwrap();
        assert_eq!(latest.number, 42);
        assert_eq!(latest_for_thread(&c, "b1", "u-bob-b1").unwrap(), None);

        c.execute(
            "INSERT INTO bot_pull_marks(bot_id,pull,mark) VALUES('b1','org/repo#42','{}')",
            [],
        )
        .unwrap();
        assert_eq!(purge_thread(&c, "b1", "u-alice-b1").unwrap(), 1);
        assert!(tracked_for_pull(&c, "org/repo", 42).unwrap().is_empty());
        let marks: i64 = c
            .query_row(
                "SELECT count(*) FROM bot_pull_marks WHERE bot_id='b1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(marks, 0);

        record(&c, "b1", "Org/Repo", 77, "u-bob-b1", Some("bob"), None).unwrap();
        assert_eq!(purge_author(&c, "bob").unwrap(), 2);
        assert!(tracked_for_pull(&c, "org/repo", 77).unwrap().is_empty());
    }
}
