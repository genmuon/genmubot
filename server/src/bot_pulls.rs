//! The GitHub PRs a bot has opened or linked in its own runs, and the query that reads their
//! state through the owner's GitHub connection.
use crate::App;
use axum::http::HeaderMap;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};

pub mod ci;
pub mod follow;
pub mod preview;
pub mod source;

const LIMIT: usize = 8;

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
    if numbers.is_empty() {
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
    // Also called on a database file no server of this version has opened yet.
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

/// A request that names nobody gets no member's private conversation.
pub fn thread_visible_for_pulls(a: &App, headers: &HeaderMap, bot: &str, thread: &str) -> bool {
    let policy = a.hooks.policy();
    !a.shared()
        || (policy.central_bot_allowed(headers, bot)
            && policy.central_can_see_thread(a, headers, thread)
            && (!thread.starts_with("u-")
                || policy.admin(headers)
                || policy.author(a, headers).is_some()))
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
    fn query_asks_for_each_pull_by_variables() {
        let q = query(&[("o/r".into(), 5), ("x/y.z".into(), 6)], "state", "");
        assert!(q["query"]
            .as_str()
            .unwrap()
            .contains("p1: repository(owner: $o1, name: $n1)"));
        assert_eq!(q["variables"]["n1"], "y.z");
        assert_eq!(q["variables"]["k0"], 5);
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
