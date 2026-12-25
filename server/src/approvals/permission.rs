//! A step the engine would otherwise refuse becomes a card, and the run waits for the answer, as
//! in the Claude Code and Codex apps: Claude asks through `--permission-prompt-tool`, the Codex
//! bridge through the same tool when its app server asks for an approval.
use super::*;
use crate::runner::Access;
use std::path::{Component, Path, PathBuf};

pub const CONNECTOR: &str = "permission";
pub const TOOL: &str = "permission_prompt";
/// How long a run waits for someone to answer before the step is refused: long enough for someone
/// away for hours, and half the run's 12 hours (`runner::RUN_LIMIT`), so a card asked midway still
/// expires before the run is ended. Claude waits as long for the tool (`runner::command::mcp_args`).
pub const WAIT: std::time::Duration = std::time::Duration::from_secs(6 * 3600);
/// How long past [`WAIT`] a card already answered may take to be carried out.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(60);

pub fn definition() -> Value {
    crate::bot_tools::tool(
        TOOL,
        "Genmubot 内部用：引擎要做权限外的一步时由它来问用户。不要自己调用。",
        json!({
            "type":"object",
            "required":["tool_name"],
            "properties":{"tool_name":{"type":"string"},"input":{"type":"object"}}
        }),
    )
}

/// Whether a turn's MCP tool list exposes `permission_prompt`.
pub fn in_tools(tools: &Value) -> bool {
    tools
        .as_array()
        .is_some_and(|list| list.iter().any(|tool| tool["name"].as_str() == Some(TOOL)))
}

/// Strict lexical normalization of an absolute path with no `..` components, used to key
/// remembered grants without traversal or empty-target collapse.
fn normalize_abs(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => return None,
            other => clean.push(other.as_os_str()),
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

fn parent_of_abs(raw: &str) -> Option<String> {
    let clean = normalize_abs(raw)?;
    let dir = clean.parent()?;
    (!dir.as_os_str().is_empty()).then(|| dir.display().to_string())
}

fn target_abs(raw: &str) -> Option<String> {
    let clean = normalize_abs(raw)?;
    // Refuse filesystem root (no parent) as a standing grant target.
    clean.parent()?;
    Some(clean.display().to_string())
}

const SEARCH_PATHS: &[&str] = &[
    "path",
    "Path",
    "directory",
    "DirectoryPath",
    "SearchPath",
    "file_path",
    "filePath",
    "filepath",
    "target_file",
    "TargetFile",
    "AbsolutePath",
];

fn first_path<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| input[*key].as_str().filter(|s| !s.is_empty()))
}

/// Whether a Glob pattern can name files outside the folder it starts from.
fn leaves_folder(pattern: &str) -> bool {
    pattern
        .split(['/', '\\', '{', '}', ','])
        .any(|part| part == "..")
        || pattern.starts_with('~')
        || Path::new(pattern).has_root()
        || pattern.contains("{/")
        || pattern.contains(",/")
}

/// The folder a Glob searches: its `path` and the pattern up to the first wildcard. The root when
/// the rest can still leave that folder.
fn glob_base(input: &Value) -> Option<String> {
    let pattern = input["pattern"].as_str().filter(|s| !s.is_empty())?;
    let (fixed, rest) =
        pattern.split_at(pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len()));
    if !rest.is_empty() && leaves_folder(rest) {
        return Some("/".into());
    }
    let folder = match fixed.rfind(['/', '\\']) {
        _ if rest.is_empty() => fixed,
        Some(at) => &fixed[..=at],
        None => "",
    };
    if folder.starts_with('~') {
        return Some(folder.into());
    }
    let path = first_path(input, SEARCH_PATHS).unwrap_or(".");
    Some(Path::new(path).join(folder).display().to_string())
}

fn has_at_windows_abs(cmd: &str) -> bool {
    if cmd.contains(r"@\\") {
        return true;
    }
    cmd.as_bytes().windows(4).any(|w| {
        w[0] == b'@' && w[1].is_ascii_alphabetic() && w[2] == b':' && matches!(w[3], b'\\' | b'/')
    })
}

/// What a remembered yes covers: one command (distinguishing sandboxed vs unsandboxed and `cwd`),
/// the files of one normalized absolute folder, one site, or an unknown tool. Returns `None`
/// (allow-once only) when the target is missing, relative, traverses with `..`, or expands sandbox
/// permissions.
pub fn rule(tool: &str, input: &Value) -> Option<String> {
    match tool {
        "Bash" => {
            let cmd = input["command"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let unsandboxed = input["dangerouslyDisableSandbox"] == true;
            // Reject spoofing commands that collide with the `unsandboxed:` tag or `@<cwd>` boundary
            // so a standing rule stays strictly injective over `(unsandboxed, cmd, cwd)` (allow-once).
            if (!unsandboxed && cmd.starts_with("unsandboxed:"))
                || cmd.contains("@/")
                || has_at_windows_abs(cmd)
            {
                return None;
            }
            let cwd = match input.get("cwd") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(c)) if c.is_empty() => String::new(),
                Some(Value::String(c)) => format!("@{}", normalize_abs(c)?.display()),
                _ => return None,
            };
            let tag = if unsandboxed { "unsandboxed:" } else { "" };
            Some(format!("Bash({tag}{cmd}{cwd})"))
        }
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Read" => {
            let path = first_path(
                input,
                &[
                    "file_path",
                    "filePath",
                    "filepath",
                    "notebook_path",
                    "target_file",
                    "TargetFile",
                    "AbsolutePath",
                    "path",
                    "Path",
                ],
            )?;
            Some(format!("{tool}({})", parent_of_abs(path)?))
        }
        "Grep" | "Glob" | "LS" => {
            if tool == "Glob" && input["pattern"].as_str().is_some_and(leaves_folder) {
                return None;
            }
            let path = first_path(input, SEARCH_PATHS)?;
            Some(format!("{tool}({})", target_abs(path)?))
        }
        // Codex's file change: every folder it writes in.
        "Files" => {
            let items = input["files"]
                .as_array()
                .filter(|items| !items.is_empty())?;
            let mut dirs = items
                .iter()
                .map(|v| parent_of_abs(v.as_str()?))
                .collect::<Option<Vec<_>>>()?;
            if dirs.iter().any(|d| d.contains(',')) {
                return None;
            }
            dirs.sort();
            dirs.dedup();
            Some(format!("Files({})", dirs.join(",")))
        }
        "WebFetch" => {
            let host = input["url"]
                .as_str()
                .and_then(|url| reqwest::Url::parse(url).ok())
                .and_then(|url| url.host_str().map(str::to_owned))
                .filter(|host| !host.is_empty())?;
            Some(format!("WebFetch(domain:{host})"))
        }
        "Permissions" => None,
        _ => Some(tool.to_owned()),
    }
}

/// Resolves a candidate path against `project` (expanding leading `~` in the person's home,
/// normalizing `.`/`..`, and checking existing ancestors for symlinks to protected dirs).
fn resolve_candidate(raw: &str, project: &Path, home: &Path) -> Option<PathBuf> {
    let expanded = if let Some(relative) = raw.strip_prefix("~/").or((raw == "~").then_some("")) {
        if !home.is_absolute() {
            return None;
        }
        home.join(relative)
    } else {
        let p = Path::new(raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            project.join(p)
        }
    };
    let mut normalized = PathBuf::new();
    for part in expanded.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut existing = normalized.as_path();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut resolved = existing
        .canonicalize()
        .unwrap_or_else(|_| existing.to_path_buf());
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    Some(resolved)
}

fn collect_input_paths<'a>(tool: &str, input: &'a Value, out: &mut Vec<&'a str>) {
    // A connected service's own tool may name a place in that service (`"path": "/"`).
    let local = !tool.starts_with("mcp__");
    let searched = SEARCH_PATHS.iter().filter(|_| local);
    for key in ["file_path", "notebook_path", "grant_root", "cwd"]
        .iter()
        .chain(searched)
    {
        if let Some(p) = input[*key].as_str().filter(|s| !s.is_empty()) {
            out.push(p);
        }
    }
    let lists: &[&str] = if local {
        &["files", "paths", "directories"]
    } else {
        &["files"]
    };
    for key in lists {
        if let Some(items) = input[*key].as_array() {
            for item in items {
                if let Some(p) = item.as_str().filter(|s| !s.is_empty()) {
                    out.push(p);
                }
            }
        }
    }
    if let Some(fs) = input["permissions"]["fileSystem"].as_object() {
        for key in ["read", "write"] {
            if let Some(list) = fs.get(key).and_then(Value::as_array) {
                for item in list {
                    if let Some(p) = item.as_str().filter(|s| !s.is_empty()) {
                        out.push(p);
                    }
                }
            }
        }
    }
}

/// Hard server-side wall enforcement: protected paths (server data, credentials, other Bots) and
/// network permission expansions are never allowed via card, grant, or Never ask mode.
fn hits_wall(a: &App, c: &Connection, bot: &str, tool: &str, input: &Value) -> bool {
    if tool == "Permissions" && !input["permissions"]["network"].is_null() {
        return true;
    }
    let mut candidates = Vec::new();
    collect_input_paths(tool, input, &mut candidates);
    let searched = (tool == "Glob").then(|| glob_base(input)).flatten();
    candidates.extend(searched.as_deref());
    if candidates.is_empty() {
        return false;
    }
    let Ok(project) = c.query_row("SELECT project FROM bots WHERE id=?1", [bot], |r| {
        r.get::<_, String>(0)
    }) else {
        return true;
    };
    let project_canon = Path::new(&project)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&project));
    let project_path = project_canon.as_path();
    let data_dir = a.data_dir();
    let Ok(protected) = crate::runner::protected_paths(&data_dir, &a.workspace_root, project_path)
    else {
        return true;
    };
    candidates.into_iter().any(|raw| {
        resolve_candidate(raw, project_path, &a.profile.home).is_none_or(|resolved| {
            protected
                .iter()
                .any(|wall| resolved.starts_with(wall) || wall.starts_with(&resolved))
        })
    })
}

fn allow(input: Value) -> Value {
    json!({"behavior":"allow","updatedInput":input})
}
fn deny(message: &str) -> Value {
    json!({"behavior":"deny","message":message})
}
/// The scope a yes is kept under: the Bot for good, or one tab of its chat.
fn scope(c: &Connection, task: &str, thread: bool) -> rusqlite::Result<String> {
    Ok(if thread {
        format!("{CONNECTOR}@{}", bot_workbench::thread_of(c, task)?)
    } else {
        CONNECTOR.to_owned()
    })
}
fn held(a: &App, c: &Connection, task: &str, rule: Option<&str>) -> rusqlite::Result<bool> {
    if !standing_allowed(a, c, task, CONNECTOR)? {
        return Ok(false);
    }
    let Some(rule) = rule.filter(|r| !r.is_empty()) else {
        return Ok(false);
    };
    for thread in [false, true] {
        let request = ConnectorRequest {
            connector: scope(c, task, thread)?,
            method: "TOOL".into(),
            path: rule.into(),
            query: Default::default(),
            body: None,
        };
        if granted(c, task, &request, "")? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn bump_permission_sync(
    a: &App,
    bot: &str,
    room: Option<&str>,
    thread: &str,
    source_bot: Option<&str>,
) {
    bump_created(a, bot, room, thread);
    if let Some(source) = source_bot.filter(|s| *s != bot) {
        a.sync.bump_chat(source);
    }
}

/// Cancels a pending permission card if the waiting future is dropped before a decision lands.
struct PendingCardGuard {
    app: App,
    id: String,
    bot: String,
    task: String,
    room: Option<String>,
    thread: String,
    source_bot: Option<String>,
    active: bool,
}

impl PendingCardGuard {
    fn cancel_now(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let cancelled = {
            let c = self.app.db.lock().unwrap();
            let changed = c
                .execute(
                    "UPDATE connector_actions SET status='cancelled' WHERE id=?1 AND status='pending'",
                    [&self.id],
                )
                .unwrap_or(0);
            if changed == 1 {
                let _ = action_event(
                    &c,
                    &self.task,
                    "connector_action_finished",
                    json!({"action_id": self.id, "status": "cancelled"}),
                );
            }
            changed == 1
        };
        if cancelled {
            bump_permission_sync(
                &self.app,
                &self.bot,
                self.room.as_deref(),
                &self.thread,
                self.source_bot.as_deref(),
            );
        }
    }
}

impl Drop for PendingCardGuard {
    fn drop(&mut self) {
        self.cancel_now();
    }
}

fn live_team_write(a: &App, bot: &str, task: &str) -> bool {
    crate::actor_file_access(a, bot, task).is_ok_and(|access| access >= Access::Workspace)
}

type PermissionWaiterMap =
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<tokio::sync::Notify>>>;

fn permission_waiters() -> &'static PermissionWaiterMap {
    static WAITERS: std::sync::OnceLock<PermissionWaiterMap> = std::sync::OnceLock::new();
    WAITERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

struct PermissionWaiterGuard {
    id: String,
    notify: std::sync::Arc<tokio::sync::Notify>,
}

impl Drop for PermissionWaiterGuard {
    fn drop(&mut self) {
        let mut map = permission_waiters()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.id)
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|live| std::sync::Arc::ptr_eq(&live, &self.notify))
        {
            map.remove(&self.id);
        }
    }
}

fn register_waiter(id: &str) -> (std::sync::Arc<tokio::sync::Notify>, PermissionWaiterGuard) {
    let notify = std::sync::Arc::new(tokio::sync::Notify::new());
    permission_waiters()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_owned(), std::sync::Arc::downgrade(&notify));
    (
        notify.clone(),
        PermissionWaiterGuard {
            id: id.to_owned(),
            notify,
        },
    )
}

pub(crate) fn wake(id: &str) {
    let waiter = permission_waiters()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .and_then(std::sync::Weak::upgrade);
    if let Some(notify) = waiter {
        notify.notify_waiters();
    }
}

/// Asks whoever decides this Bot's cards, and waits up to `wait`. Read-only stays read-only:
/// that refusal has no card. Protected paths and network expansions are also refused without a
/// card, and sandbox exits never bypass the card under Never ask mode.
pub async fn ask(
    a: &App,
    bot: &str,
    task: &str,
    access: Access,
    arguments: Value,
    wait: std::time::Duration,
) -> Result<Value, String> {
    let tool = arguments["tool_name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .ok_or("Give tool_name")?
        .to_owned();
    let input = arguments.get("input").cloned().unwrap_or(json!({}));
    if a.hooks.policy().capped(a, access) == Access::ReadOnly || !live_team_write(a, bot, task) {
        return Ok(deny("这个 Bot 是只读权限，不能改文件或运行会写东西的命令。告诉用户需要做什么；要 Bot 自己做，请用户在 Bot 设置里把「文件」调高。"));
    }
    let rule = rule(&tool, &input);
    let escapes_sandbox =
        (tool == "Bash" && input["dangerouslyDisableSandbox"] == true) || tool == "Permissions";
    let storage = |_| "Could not save the permission card".to_string();
    let (id, until, room, thread, source_bot) = {
        let c = a.db.lock().unwrap();
        if hits_wall(a, &c, bot, &tool, &input) {
            return Ok(deny("这个位置或网络权限受系统保护，不能放行。"));
        }
        if held(a, &c, task, rule.as_deref()).map_err(storage)?
            || (!escapes_sandbox && never_asks(a, &c, task).map_err(storage)?)
        {
            return Ok(allow(input));
        }
        let request = ConnectorRequest {
            connector: CONNECTOR.into(),
            method: "TOOL".into(),
            path: format!("/{tool}"),
            query: Default::default(),
            body: Some(json!({"input":input,"rule":rule.as_deref().unwrap_or("")})),
        };
        let action = create(a, &c, bot, task, &request).map_err(storage)?;
        let id = action["id"].as_str().unwrap_or_default().to_owned();
        let source_bot = action["source"]["bot_id"].as_str().map(str::to_owned);
        let room = rooms::room_of(&c, task);
        let thread = crate::effective_task_thread(a, &c, task);
        // The card says how long it waits.
        let until = now() + wait.as_secs() as i64;
        c.execute(
            "UPDATE connector_actions SET expires_at=?2 WHERE id=?1",
            params![id, until],
        )
        .map_err(storage)?;
        (id, until, room, thread, source_bot)
    };
    bump_permission_sync(a, bot, room.as_deref(), &thread, source_bot.as_deref());
    let mut stop = a.stops.lock().unwrap().get(task).map(|tx| tx.subscribe());
    let mut guard = PendingCardGuard {
        app: a.clone(),
        id: id.clone(),
        bot: bot.to_owned(),
        task: task.to_owned(),
        room: room.clone(),
        thread: thread.clone(),
        source_bot: source_bot.clone(),
        active: true,
    };
    let (notify, _waiter_guard) = register_waiter(&id);
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        if a.shutting_down.load(Ordering::SeqCst) || stop.as_ref().is_some_and(|rx| *rx.borrow()) {
            guard.cancel_now();
            return Ok(deny("任务已停止，这一步没有做。"));
        }
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let status: String = a
            .read_db()
            .query_row(
                "SELECT status FROM connector_actions WHERE id=?1",
                [&id],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let now_ts = now();
        let now_inst = tokio::time::Instant::now();
        // An answer given just before the card closed is still being carried out.
        let answered = status == "approved";
        let closes = if answered {
            deadline + SETTLE
        } else {
            deadline
        };
        if (answered || (status == "pending" && now_ts < until)) && now_inst < closes {
            let sleep_dur = (closes - now_inst).min(std::time::Duration::from_secs(5));
            tokio::select! {
                _ = &mut notified => continue,
                _ = tokio::time::sleep(sleep_dur) => continue,
                _ = async {
                    match &mut stop {
                        Some(rx) => {
                            let _ = rx.changed().await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    if stop.as_ref().is_some_and(|rx| *rx.borrow()) {
                        guard.cancel_now();
                        return Ok(deny("任务已停止，这一步没有做。"));
                    }
                    continue;
                }
            }
        }
        let (expired_now, outcome) = match status.as_str() {
            "pending" | "approved" | "expired" => {
                let mut transitioned = false;
                if matches!(status.as_str(), "pending" | "approved") {
                    let c = a.db.lock().unwrap();
                    let cur: String = c
                        .query_row(
                            "SELECT status FROM connector_actions WHERE id=?1",
                            [&id],
                            |r| r.get(0),
                        )
                        .map_err(storage)?;
                    if cur == "executed" {
                        drop(c);
                        let res = if live_team_write(a, bot, task) {
                            allow(input)
                        } else {
                            deny("任务权限已撤销，这一步没有执行。")
                        };
                        guard.active = false;
                        return Ok(res);
                    }
                    if cur == "approved" && status == "pending" {
                        continue;
                    }
                    if matches!(cur.as_str(), "pending" | "approved") {
                        close_question(&c, &id, task, "expired").map_err(storage)?;
                        transitioned = true;
                    }
                }
                let minutes = wait.as_secs() / 60;
                let waited = if minutes >= 60 {
                    format!("{} 小时", minutes / 60)
                } else {
                    format!("{minutes} 分钟")
                };
                (
                    transitioned,
                    deny(&format!(
                        "权限卡片等了 {waited}没人回答，已经过期，这一步没有做。告诉用户卡在哪一步、需要什么权限，用户回来后可以再让你做。"
                    )),
                )
            }
            "executed" => {
                let res = if live_team_write(a, bot, task) {
                    allow(input)
                } else {
                    deny("任务权限已撤销，这一步没有执行。")
                };
                (false, res)
            }
            _ => (
                false,
                deny("用户没有允许这一步。换个不需要它的做法，或者问用户怎么办。"),
            ),
        };
        if expired_now {
            bump_permission_sync(a, bot, room.as_deref(), &thread, source_bot.as_deref());
        }
        guard.active = false;
        return Ok(outcome);
    }
}

/// A yes: the waiting run goes on, and Allow for this conversation or Always allow is kept for
/// the rule. Like Always allow on an MCP tool, only a Bot's own run keeps one: a run handed out
/// gets this one step.
pub(super) fn decided(a: &App, action: &Value, always: bool, thread: bool) -> Result<(), ApiError> {
    let id = action["id"].as_str().unwrap_or_default();
    let bot = action["bot_id"].as_str().unwrap_or_default();
    let task = action["task_id"].as_str().unwrap_or_default();
    let allowed = live_team_write(a, bot, task);
    {
        let c = a.db.lock().unwrap();
        let tx = c.unchecked_transaction()?;
        if !allowed {
            tx.execute(
                "UPDATE connector_actions SET status='cancelled' WHERE id=?1 AND status='approved'",
                [id],
            )?;
            action_event(
                &tx,
                task,
                "connector_action_finished",
                json!({"action_id":id,"status":"cancelled"}),
            )?;
            tx.commit()?;
        } else {
            let rule = action["request"]["body"]["rule"]
                .as_str()
                .unwrap_or_default();
            if (always || thread)
                && !rule.is_empty()
                && standing_allowed(a, &tx, task, CONNECTOR)?
                && own_run(&tx, task, bot)?
            {
                tx.execute(
                    "INSERT OR REPLACE INTO connector_grants(bot_id,connector,tool,mark) VALUES(?1,?2,?3,'')",
                    params![bot, scope(&tx, task, !always)?, rule],
                )?;
            }
            tx.execute(
                "UPDATE connector_actions SET status='executed' WHERE id=?1 AND status='approved'",
                [id],
            )?;
            action_event(
                &tx,
                task,
                "connector_action_finished",
                json!({"action_id":id,"status":"executed"}),
            )?;
            tx.commit()?;
        }
    }
    wake(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_covers_one_command_one_folder_or_one_site() {
        assert_eq!(
            rule("Bash", &json!({"command":"npm i"})).as_deref(),
            Some("Bash(npm i)")
        );
        assert_eq!(
            rule(
                "Bash",
                &json!({"command":"npm i","dangerouslyDisableSandbox":true,"cwd":"/home/a"})
            )
            .as_deref(),
            Some("Bash(unsandboxed:npm i@/home/a)")
        );
        assert_eq!(
            rule(
                "Write",
                &json!({"file_path":"/home/a/x.txt","content":"hi"})
            )
            .as_deref(),
            Some("Write(/home/a)")
        );
        // Relative paths, traversal, empty file lists and sandbox permission expansions are allow-once only.
        assert!(rule("Write", &json!({"file_path":"x.txt"})).is_none());
        assert!(rule("Write", &json!({"file_path":"/home/a/../etc/passwd"})).is_none());
        assert!(rule("Files", &json!({"files":[]})).is_none());
        assert!(rule("Permissions", &json!({"permissions":{}})).is_none());
        assert_eq!(
            rule("Files", &json!({"files":["/b/2","/a/1","/b/3"]})).as_deref(),
            Some("Files(/a,/b)")
        );
        assert_eq!(
            rule("WebFetch", &json!({"url":"https://example.com/a?b"})).as_deref(),
            Some("WebFetch(domain:example.com)")
        );
        assert!(rule("WebFetch", &json!({"url":"not a url"})).is_none());
        assert_eq!(rule("mcp__x__y", &json!({})).as_deref(), Some("mcp__x__y"));
        assert!(rule("Bash", &json!({"command": "ls@/work"})).is_none());
        assert!(rule("Bash", &json!({"command": r"ls@C:\work"})).is_none());
        assert!(rule("Bash", &json!({"command": "ls@c:/work"})).is_none());
        assert!(rule("Bash", &json!({"command": r"ls@\\server\share"})).is_none());
        assert_eq!(
            rule(
                "Bash",
                &json!({"command": "git clone git@github.com:org/repo"})
            )
            .as_deref(),
            Some("Bash(git clone git@github.com:org/repo)")
        );
    }

    proptest::proptest! {
        #[test]
        fn normalize_abs_is_idempotent_and_rejects_relative_or_parent_traversal(
            segs in proptest::collection::vec("[a-zA-Z0-9._-]{1,10}", 0..6),
            leading_slash in proptest::bool::ANY,
            inject_parent in proptest::bool::ANY,
        ) {
            let mut parts: Vec<String> = segs;
            if inject_parent {
                parts.push("..".into());
            }
            let abs_root = if cfg!(windows) { "C:\\" } else { "/" };
            let sep = if cfg!(windows) { "\\" } else { "/" };
            let raw = if leading_slash {
                format!("{abs_root}{}", parts.join(sep))
            } else {
                parts.join(sep)
            };
            let out = normalize_abs(&raw);
            let has_parent = Path::new(&raw)
                .components()
                .any(|c| matches!(c, Component::ParentDir));
            if raw.is_empty() || !leading_slash || has_parent {
                proptest::prop_assert!(out.is_none(), "raw={raw:?} out={out:?}");
            } else if let Some(clean) = out {
                proptest::prop_assert!(clean.is_absolute());
                proptest::prop_assert!(!clean.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)));
                let again = normalize_abs(&clean.to_string_lossy());
                proptest::prop_assert_eq!(again.as_ref(), Some(&clean));
            }
        }

        #[test]
        fn bash_and_files_permission_rules_are_injective_and_separate_sandbox_escapes(
            cmd1 in "[a-zA-Z0-9 _.:/@\\\\-]{1,24}",
            cmd2 in "[a-zA-Z0-9 _.:/@\\\\-]{1,24}",
            u1 in proptest::bool::ANY,
            u2 in proptest::bool::ANY,
            cwd1 in proptest::option::of("[a-z]{1,6}"),
            cwd2 in proptest::option::of("[a-z]{1,6}"),
            files in proptest::collection::vec(("[a-z0-9,-]{1,6}", "[a-z0-9]{1,6}"), 1..5),
        ) {
            let abs_root = if cfg!(windows) { "C:\\" } else { "/" };
            let sep = if cfg!(windows) { "\\" } else { "/" };
            let cwd1 = cwd1.map(|s| format!("{abs_root}work{sep}{s}"));
            let cwd2 = cwd2.map(|s| format!("{abs_root}work{sep}{s}"));
            let files: Vec<String> = files
                .into_iter()
                .map(|(d, f)| format!("{abs_root}{d}{sep}{f}"))
                .collect();
            let in1 = json!({"command": cmd1, "dangerouslyDisableSandbox": u1, "cwd": cwd1});
            let in2 = json!({"command": cmd2, "dangerouslyDisableSandbox": u2, "cwd": cwd2});
            let r1 = rule("Bash", &in1);
            let r2 = rule("Bash", &in2);
            if let (Some(a), Some(b)) = (&r1, &r2) {
                if a == b {
                    proptest::prop_assert_eq!(u1, u2, "sandbox escape collision: {} vs {}", in1, in2);
                    proptest::prop_assert_eq!(cmd1.trim(), cmd2.trim());
                    proptest::prop_assert_eq!(cwd1, cwd2);
                }
            }
            // Specific regression: sandboxed command prefixed with `unsandboxed:` never collides with unsandboxed.
            let spoof = rule("Bash", &json!({"command": format!("unsandboxed:{}", cmd1.trim()), "dangerouslyDisableSandbox": false}));
            let real_unsandboxed = rule("Bash", &json!({"command": cmd1.trim(), "dangerouslyDisableSandbox": true}));
            if spoof.is_some() {
                proptest::prop_assert_ne!(spoof, real_unsandboxed);
            }
            // Files rule is permutation/duplicate invariant and rejects comma-bearing directories.
            let mut rev = files.clone();
            rev.reverse();
            let mut dup = files.clone();
            dup.extend(files.iter().cloned());
            let f1 = rule("Files", &json!({"files": files}));
            let f2 = rule("Files", &json!({"files": rev}));
            let f3 = rule("Files", &json!({"files": dup}));
            proptest::prop_assert_eq!(&f1, &f2);
            proptest::prop_assert_eq!(&f1, &f3);
            if files.iter().any(|p| p.contains(',')) {
                proptest::prop_assert!(f1.is_none());
            }
            // Permissions expansion is always allow-once only.
            let perm_none = rule(
                "Permissions",
                &json!({"permissions": {"network": {"hosts": ["example.com"]}}}),
            )
            .is_none();
            proptest::prop_assert!(perm_none);
        }
    }

    #[test]
    fn read_grep_glob_ls_rules_are_folder_scoped_and_reject_unsafe_targets() {
        assert_eq!(
            rule("Read", &json!({"file_path": "/home/a/x.txt"})).as_deref(),
            Some("Read(/home/a)")
        );
        assert_eq!(
            rule("Read", &json!({"filePath": "/home/b/y.txt"})).as_deref(),
            Some("Read(/home/b)")
        );
        assert_eq!(
            rule("Read", &json!({"AbsolutePath": "/home/a/z.txt"})).as_deref(),
            Some("Read(/home/a)")
        );
        assert!(rule("Read", &json!({})).is_none());
        assert!(rule("Read", &json!({"file_path": "relative.txt"})).is_none());
        assert!(rule("Read", &json!({"file_path": "/home/a/../etc/passwd"})).is_none());

        assert_eq!(
            rule("Grep", &json!({"path": "/home/a", "pattern": "foo"})).as_deref(),
            Some("Grep(/home/a)")
        );
        assert_eq!(
            rule("Grep", &json!({"SearchPath": "/home/b/"})).as_deref(),
            Some("Grep(/home/b)")
        );
        assert_eq!(
            rule("Glob", &json!({"path": "/home/a/", "pattern": "*.rs"})).as_deref(),
            Some("Glob(/home/a)")
        );
        assert_eq!(
            rule("LS", &json!({"directory": "/home/a"})).as_deref(),
            Some("LS(/home/a)")
        );
        assert_eq!(
            rule("LS", &json!({"DirectoryPath": "/home/a"})).as_deref(),
            Some("LS(/home/a)")
        );
        // Missing, relative, traversal, or root paths stay allow-once only.
        for tool in ["Grep", "Glob", "LS"] {
            assert!(rule(tool, &json!({})).is_none(), "{tool}");
            assert!(rule(tool, &json!({"path": "src"})).is_none(), "{tool}");
            assert!(
                rule(tool, &json!({"path": "/home/a/../secret"})).is_none(),
                "{tool}"
            );
            assert!(rule(tool, &json!({"path": "/"})).is_none(), "{tool}");
        }
        // The card names one folder, so a pattern that leaves it is allowed once only.
        for pattern in [
            "/etc/*",
            "~/*",
            "../*",
            "a/../../*",
            "{/etc,b}/*",
            "{a,/etc}/*",
            "{..,b}/*",
        ] {
            let input = json!({"path": "/home/a", "pattern": pattern});
            assert!(rule("Glob", &input).is_none(), "{pattern}");
        }
        for pattern in ["*.rs", "src/**/*.rs", "{a,b}/*", "a..b/*"] {
            let input = json!({"path": "/home/a", "pattern": pattern});
            assert_eq!(
                rule("Glob", &input).as_deref(),
                Some("Glob(/home/a)"),
                "{pattern}"
            );
        }
    }

    #[tokio::test]
    async fn grep_glob_ls_and_read_hit_wall_and_scope_standing_grants() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let ws_root = dir.path().join("workspaces");
        let bot_ws = ws_root.join("bot-a");
        let other_ws = ws_root.join("bot-b");
        let safe_a = dir.path().join("safe-a");
        let safe_b = dir.path().join("safe-b");
        for p in [&data_dir, &bot_ws, &other_ws, &safe_a, &safe_b] {
            std::fs::create_dir_all(p).unwrap();
        }
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Bot','claude',?1)",
            [bot_ws.to_str().unwrap()],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','hi','running','k')",
            [],
        )
        .unwrap();
        let mut a = crate::app(c);
        a.data = std::sync::Arc::new(data_dir.clone());
        a.workspace_root = std::sync::Arc::new(ws_root.clone());
        std::sync::Arc::make_mut(&mut a.profile).home = dir.path().to_path_buf();

        // 1. Even in Never-ask mode, Grep/Glob/LS/Read targeting protected paths hit the wall.
        set_mode(&a.db(), "b", "never").unwrap();
        let protected_cases = [
            (
                "Grep",
                json!({"path": data_dir.to_str().unwrap(), "pattern": "token"}),
            ),
            (
                "Grep",
                json!({"SearchPath": other_ws.to_str().unwrap(), "pattern": "secret"}),
            ),
            (
                "Glob",
                json!({"path": data_dir.to_str().unwrap(), "pattern": "*"}),
            ),
            // The pattern names the folder, whatever `path` says.
            (
                "Glob",
                json!({"path": safe_a.to_str().unwrap(), "pattern": format!("{}/**", data_dir.display())}),
            ),
            (
                "Glob",
                json!({"path": safe_a.to_str().unwrap(), "pattern": "../data/*"}),
            ),
            (
                "Glob",
                json!({"path": safe_a.to_str().unwrap(), "pattern": "{b,../data}/*"}),
            ),
            (
                "Glob",
                json!({"pattern": format!("{}/**", data_dir.display())}),
            ),
            ("LS", json!({"directory": other_ws.to_str().unwrap()})),
            ("LS", json!({"DirectoryPath": data_dir.to_str().unwrap()})),
            (
                "Read",
                json!({"filePath": data_dir.join("credentials.json").to_str().unwrap()}),
            ),
            (
                "Read",
                json!({"AbsolutePath": other_ws.join("notes.md").to_str().unwrap()}),
            ),
        ];
        for (tool, input) in protected_cases {
            let reply = ask(
                &a,
                "b",
                "t",
                Access::Workspace,
                json!({"tool_name": tool, "input": input}),
                std::time::Duration::from_secs(1),
            )
            .await
            .unwrap();
            assert_eq!(reply["behavior"], "deny", "{tool} {input}");
        }
        assert!(waiting_actions(&a, &a.db()).unwrap().is_empty());

        // A place in a connected service is not a folder here; a file's path still is.
        let other_file = other_ws.join("notes.md");
        for (tool, input, behavior) in [
            (
                "mcp__github__get_file_contents",
                json!({"path": "/"}),
                "allow",
            ),
            (
                "mcp__box__list",
                json!({"directory": "/", "paths": ["/"]}),
                "allow",
            ),
            ("mcp__local__read", json!({"file_path": other_file}), "deny"),
            (
                "Glob",
                json!({"path": safe_a, "pattern": "**/*.rs"}),
                "allow",
            ),
        ] {
            let reply = ask(
                &a,
                "b",
                "t",
                Access::Workspace,
                json!({"tool_name": tool, "input": input}),
                std::time::Duration::from_secs(1),
            )
            .await
            .unwrap();
            assert_eq!(reply["behavior"], behavior, "{tool} {input}");
        }

        // 2. Standing grants for Read/Grep/Glob are scoped to one folder and never cover another.
        set_mode(&a.db(), "b", "ask").unwrap();
        let read_rule = rule(
            "Read",
            &json!({"file_path": safe_a.join("one.txt").to_str().unwrap()}),
        )
        .unwrap();
        let grep_rule = rule("Grep", &json!({"path": safe_a.to_str().unwrap()})).unwrap();
        {
            let c = a.db();
            for granted_rule in [&read_rule, &grep_rule] {
                c.execute(
                    "INSERT INTO connector_grants(bot_id,connector,tool,mark) VALUES('b',?1,?2,'')",
                    params![CONNECTOR, granted_rule],
                )
                .unwrap();
            }
        }
        // Same folder is auto-allowed by the standing grant.
        let ok_read = ask(
            &a,
            "b",
            "t",
            Access::Workspace,
            json!({"tool_name": "Read", "input": {"file_path": safe_a.join("two.txt").to_str().unwrap()}}),
            std::time::Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(ok_read["behavior"], "allow");
        let ok_grep = ask(
            &a,
            "b",
            "t",
            Access::Workspace,
            json!({"tool_name": "Grep", "input": {"path": safe_a.to_str().unwrap(), "pattern": "x"}}),
            std::time::Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(ok_grep["behavior"], "allow");
        assert!(waiting_actions(&a, &a.db()).unwrap().is_empty());

        // Different folder is NOT covered by safe_a's grant and asks on a card.
        let other_read = tokio::spawn({
            let a = a.clone();
            let path = safe_b.join("other.txt").to_str().unwrap().to_owned();
            async move {
                ask(
                    &a,
                    "b",
                    "t",
                    Access::Workspace,
                    json!({"tool_name": "Read", "input": {"file_path": path}}),
                    std::time::Duration::from_secs(3),
                )
                .await
                .unwrap()
            }
        });
        let mut saw_card = None;
        // A busy machine can take over a second to put the card up.
        for _ in 0..400 {
            let pending = waiting_actions(&a, &a.db()).unwrap();
            if let Some(card) = pending.into_iter().next() {
                saw_card = Some(card);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let card = saw_card.expect("expected a permission card for different folder");
        assert_eq!(
            card["request"]["body"]["rule"],
            format!("Read({})", safe_b.display())
        );
        assert_eq!(other_read.await.unwrap()["behavior"], "deny");
    }
}
