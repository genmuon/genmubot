//! Computer use. Bots read and drive desktop apps through a small helper on each machine.
//! The helpers only do what they are told; every rule lives here, in front of them.
use super::*;
use crate::bot_tools::tool;
use crate::connectors::Request as ConnectorRequest;
use crate::runner::Access;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch};

mod agent;
mod direct;
mod files;
mod helper;
#[cfg(target_os = "macos")]
mod macos_peer;
mod routes;
mod screen;
mod shell;
mod terminal;
mod tools;
#[cfg(any(windows, test))]
mod windows;
#[cfg(any(windows, test))]
mod windows_bot;
#[cfg(any(windows, test))]
mod windows_input;
#[cfg(any(windows, test))]
mod windows_stream;
#[cfg(windows)]
pub use windows::release_input;

pub use agent::{
    announce, close_sessions, hands, id as device_id, job_reply, name as device_name, owner_step,
    release, serve_with_relay,
};
pub use direct::{watch as watch_directly, ControlChannel as DirectControl, MAX_CONTROL_LINE};
pub(crate) use files::{account_dir, is_windows_reserved_name, TargetDir};
pub use routes::{control, control_status, finish, list, permissions, poll};
pub use screen::Input as ScreenInput;
pub use screen::TRANSPORT_HEADER;
pub use screen::{
    browser, clipboard, direct, displays, files_route, input, ping, power, relay_stream, screen,
    stream,
};
#[cfg(unix)]
pub use shell::withdraw_member as withdraw_member_device_grants;
pub use shell::{
    queue_device_run, routes as device_routes, withdraw as withdraw_device_grants, DeviceRun,
    COMMAND_WAIT, PATH as SHELL_PATH, RUN_COMMAND,
};
#[cfg(windows)]
pub use shell::{windows_device_shell, WINDOWS_DEVICE_SHELL};
pub use terminal::{bot_shells, close_bot_shell};
pub use terminal::{offered as offers_terminal, route as terminal};
pub use tools::definitions;

/// Approvals to use an app share the connector action table under this name.
pub const CONNECTOR: &str = "computer";
const LOCAL: &str = "mac";
const CALL_SECONDS: u64 = 90;
const POLL_SECONDS: u64 = 25;
const ONLINE_SECONDS: u64 = 45;
const ONCE_SECONDS: i64 = 3600;
/// A window screenshot plus its element tree, base64-encoded.
pub const RESULT_LIMIT: usize = 32 * 1024 * 1024;
/// Names the helpers take after `computer_`. `list_apps` is the only one that names no app.
const TOOLS: [&str; 11] = [
    "list_apps",
    "get_app_state",
    "click",
    "drag",
    "type_text",
    "paste",
    "press_key",
    "scroll",
    "set_value",
    "select_text",
    "perform_secondary_action",
];
/// Whole apps no bot may touch, even with the owner's yes: anything that runs commands,
/// holds passwords, changes the system, or is another agent or Genmubot itself.
/// Lowercase bundle IDs (macOS) and process names (Windows). A trailing `.` is a prefix.
const BLOCKED: &[&str] = &[
    // Terminals and shells
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "dev.warp.warp",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "co.zeit.hyper",
    "org.tabby",
    "cmd",
    "powershell",
    "pwsh",
    "powershell_ise",
    "windowsterminal",
    "wt",
    "conhost",
    "openconsole",
    "wsl",
    "wslhost",
    "bash",
    "mintty",
    // System settings, scripting and security prompts
    "com.apple.systempreferences",
    "com.apple.keychainaccess",
    "com.apple.passwords",
    "com.apple.scripteditor2",
    "com.apple.automator",
    "com.apple.shortcuts",
    "com.apple.activitymonitor",
    "com.apple.securityagent",
    "com.apple.installer",
    "com.apple.localauthentication.",
    "regedit",
    "mmc",
    "taskmgr",
    "systemsettings",
    "applicationframehost/settings",
    "applicationframehost/设置",
    "applicationframehost/windows security",
    "applicationframehost/windows 安全中心",
    "applicationframehost/設定",
    "applicationframehost/windows セキュリティ",
    "control",
    "consent",
    "credentialuibroker",
    // Password managers
    "com.1password.",
    "com.agilebits.",
    "com.bitwarden.",
    "com.lastpass.",
    "com.dashlane.",
    "com.nordsec.",
    "me.proton.pass",
    "1password",
    "bitwarden",
    "lastpass",
    "dashlane",
    "nordpass",
    "proton pass",
    // Agents, which could be talked into anything, and this helper
    "com.openai.chat",
    "com.openai.codex",
    "com.anthropic.claudefordesktop",
    "com.todesktop.230313mzl4w4u92",
    "com.genmubot.",
    "com.genmuon.genmubot",
    "com.genmuon.genmubot.",
    // Genmubot's own Windows processes, whichever of its windows is in front.
    "genmubotrune",
    "genmubot",
    "genmubotsetup",
    "genmubotuninstall",
    "chatgpt",
    "codex",
    "claude",
    "cursor",
];
/// Allowed, but a grant reaches further than the app's name suggests.
const REACHES_FURTHER: &[&str] = &[
    "com.apple.finder",
    "com.apple.safari",
    "com.google.chrome",
    "com.microsoft.edgemac",
    "org.mozilla.firefox",
    "company.thebrowser.browser",
    "explorer",
    "chrome",
    "msedge",
    "firefox",
];
fn listed(list: &[&str], id: &str) -> bool {
    let id = id.to_lowercase();
    list.iter()
        .any(|entry| id == *entry || (entry.ends_with('.') && id.starts_with(entry)))
}
/// How a window reads while Genmubot itself is in it: the page's title, or the installed app's.
const OWN_TITLE: &str = "genmubot ·";
const OWN_APP: &str = "genmubot";
/// Validate only numeric controls; text and values may themselves contain large numbers.
fn in_range(arguments: &Value) -> Result<(), String> {
    for (key, value) in arguments.as_object().into_iter().flatten() {
        let (min, max, integer) = match key.as_str() {
            "click_count" => (1.0, 3.0, true),
            "pages" => (f64::MIN_POSITIVE, 20.0, false),
            "text_limit" | "max_tree_nodes" | "max_tree_depth" => (1.0, 100_000.0, true),
            "x" | "y" | "from_x" | "from_y" | "to_x" | "to_y" => (-100_000.0, 100_000.0, false),
            _ => continue,
        };
        let number = value
            .as_f64()
            .ok_or_else(|| format!("{key} must be a number"))?;
        if !number.is_finite() || number < min || number > max || (integer && number.fract() != 0.0)
        {
            return Err(format!("{key} is out of range"));
        }
    }
    Ok(())
}
/// Why a call must not go ahead, whatever the owner has granted.
fn refused(id: &str, name: &str, title: &str) -> Option<String> {
    if listed(BLOCKED, id) {
        return Some(format!(
            "{name} 不允许由 bot 操作：终端、系统设置、密码管理器和其它 AI 工具一律由用户自己用。"
        ));
    }
    // A browser pointed at Genmubot could approve its own requests.
    let title = title.trim().to_lowercase();
    (title.contains(OWN_TITLE) || title == OWN_APP)
        .then(|| "不能操作 Genmubot 自己的页面：批准和设置只能由用户本人来做。".to_string())
}

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS computer_grants(bot_id TEXT NOT NULL REFERENCES bots(id),computer TEXT NOT NULL,app TEXT NOT NULL,name TEXT NOT NULL,expires_at INTEGER,PRIMARY KEY(bot_id,computer,app));")
}
fn granted(c: &Connection, bot: &str, computer: &str, app: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT count(*) FROM computer_grants WHERE bot_id=?1 AND computer=?2 AND app=?3 AND (expires_at IS NULL OR expires_at>?4)",
        params![bot, computer, app, crate::time_util::now()],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
}
/// A delegated run cannot borrow app grants from a more trusted bot. A job-specific
/// approval can cover this lineage for an hour without changing any bot's standing grants.
fn task_granted(
    c: &Connection,
    bot: &str,
    task: &str,
    computer: &str,
    app: &str,
) -> rusqlite::Result<bool> {
    let lineage = fleet::lineage(c, task)?;
    let mut ordinary = true;
    for (ancestor, source) in &lineage {
        ordinary &= granted(c, source, computer, app)?;
        let temporary: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM connector_actions WHERE task_id=?1 AND connector=?2 AND status='executed' AND json_extract(request,'$.body.task_only')=1 AND json_extract(request,'$.body.computer')=?3 AND json_extract(request,'$.body.app')=?4 AND json_extract(result,'$.expires_at')>?5 AND bot_id=?6)",
            params![ancestor, CONNECTOR, computer, app, crate::time_util::now(), bot], |r| r.get(0),
        )?;
        if temporary {
            return Ok(true);
        }
    }
    Ok(!lineage.is_empty() && ordinary)
}
fn read_grants(c: &Connection, bot: Option<&str>) -> rusqlite::Result<HashMap<String, Vec<Value>>> {
    let filter = if bot.is_some() { "bot_id=?2 AND" } else { "" };
    let mut q = c.prepare_cached(&format!(
        "SELECT bot_id,computer,app,name,expires_at FROM computer_grants
         WHERE {filter} (expires_at IS NULL OR expires_at>?1) ORDER BY bot_id,name",
    ))?;
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    let now = crate::time_util::now();
    let mut rows = match bot {
        Some(id) => q.query(params![now, id])?,
        None => q.query([now])?,
    };
    while let Some(r) = rows.next()? {
        out.entry(r.get(0)?).or_default().push(json!({
            "computer": r.get::<_, String>(1)?,
            "app": r.get::<_, String>(2)?,
            "name": r.get::<_, String>(3)?,
            "expires_at": r.get::<_, Option<i64>>(4)?,
        }));
    }
    Ok(out)
}

pub fn grants(c: &Connection, bot: &str) -> rusqlite::Result<Vec<Value>> {
    Ok(read_grants(c, Some(bot))?.remove(bot).unwrap_or_default())
}

pub fn grants_all(c: &Connection) -> rusqlite::Result<HashMap<String, Vec<Value>>> {
    read_grants(c, None)
}

pub fn retain_member_grants(grants: &mut Value, member: &str) {
    if let Some(grants) = grants.as_array_mut() {
        let app = shell::member_app(member);
        grants.retain(|grant| grant["app"] == app);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revoke {
    computer: String,
    app: String,
}
pub async fn revoke(
    State(a): State<App>,
    Path(bot): Path<String>,
    headers: HeaderMap,
    Json(r): Json<Revoke>,
) -> ApiResult {
    crate::memory::check_bot_allowed(&a, &headers, &bot)?;
    let member = a
        .hooks
        .policy()
        .author(&a, &headers)
        .filter(|_| !a.hooks.policy().admin(&headers));
    if let Some((member, _)) = &member {
        if r.app != shell::member_app(member) {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "只能撤销自己的电脑授权。".into(),
            ));
        }
    }
    let c = a.db.lock().unwrap();
    bot_workbench::require_live_bot(&a, &c, &bot)?;
    c.execute(
        "DELETE FROM computer_grants WHERE bot_id=?1 AND computer=?2 AND app=?3",
        params![bot, r.computer, r.app],
    )?;
    a.sync.bump_bots();
    a.sync.bump_chat(&bot);
    let mut grants = json!(grants(&c, &bot)?);
    if let Some((member, _)) = &member {
        retain_member_grants(&mut grants, member);
    }
    Ok(Json(json!({"grants":grants})))
}
fn ask(
    a: &crate::App,
    c: &Connection,
    bot: &str,
    task: &str,
    computer: &str,
    id: &str,
    name: &str,
) -> rusqlite::Result<Value> {
    use rusqlite::OptionalExtension;
    // Retrying this task should not pile up cards; a different delegated task is a new scope.
    let waiting: Option<String> = c
        .query_row(
            "SELECT id FROM connector_actions WHERE bot_id=?1 AND connector=?2 AND status='pending' AND json_extract(request,'$.body.computer')=?3 AND json_extract(request,'$.body.app')=?4 AND task_id=?5",
            params![bot, CONNECTOR, computer, id, task],
            |r| r.get(0),
        )
        .optional()?;
    let action = match waiting {
        Some(id) => json!(id),
        None => {
            let request = ConnectorRequest {
                connector: CONNECTOR.into(),
                method: "USE".into(),
                path: format!("/{name}"),
                query: Default::default(),
                body: Some(json!({
                    "computer":computer,
                    "app":id,
                    "name":name,
                    "computer_name":a.computers.desktop(computer).map(|(name, _)| name),
                    "task_only":fleet::delegated(c, task),
                    "reaches_further":listed(REACHES_FURTHER, id)
                })),
            };
            let tx = c.unchecked_transaction()?;
            let id = approvals::create(a, &tx, bot, task, &request)?["id"].clone();
            let room = crate::rooms::room_of(&tx, task);
            let thread = crate::effective_task_thread(a, &tx, task);
            tx.commit()?;
            approvals::bump_created(a, bot, room.as_deref(), &thread);
            id
        }
    };
    Ok(json!({
        "status":"pending_approval",
        "action_id":action,
        "message":format!("批准你操作 {name} 的卡片已经显示给用户。不要复述、总结或补充说明，也不要写「已提交」「请批准」这类话。有别的工作就继续，没有就不再输出任何文字、直接结束这一轮；批准后会有新消息告诉你。")
    }))
}
/// Runs when the owner approves. The stored request is the only source of what was asked for.
pub fn allow(
    a: &App,
    bot: &str,
    request: &ConnectorRequest,
    always: bool,
) -> Result<Value, String> {
    let body = request.body.as_ref().ok_or("Stored action is invalid")?;
    if body["app"] == shell::APP && !a.hooks.policy().own_computer(a) {
        return Err(crate::hooks::TEAM_OWN_COMPUTER_OFF.into());
    }
    if body["task_only"] == true {
        return Ok(json!({"status":200,"expires_at":crate::time_util::now() + ONCE_SECONDS}));
    }
    let text = |key: &str| body[key].as_str().unwrap_or("");
    let expires = (!always).then(|| crate::time_util::now() + ONCE_SECONDS);
    a.db.lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO computer_grants(bot_id,computer,app,name,expires_at) VALUES(?1,?2,?3,?4,?5)",
            params![bot, text("computer"), text("app"), text("name"), expires],
        )
        .map_err(|_| "Could not save the grant".to_string())?;
    Ok(json!({"status":200}))
}
pub fn allowed_message(request: &ConnectorRequest, always: bool) -> String {
    let name = request.path.trim_start_matches('/');
    let task_only = request
        .body
        .as_ref()
        .is_some_and(|body| body["task_only"] == true);
    let span = if task_only {
        "仅限本次派工及其续跑，接下来一小时可以用"
    } else if always {
        "以后可以一直用"
    } else {
        "接下来一小时可以用"
    };
    let next = if request
        .body
        .as_ref()
        .is_some_and(|body| body["app"].as_str().is_some_and(shell::is_app))
    {
        "请继续刚才的工作，重新提交刚才的命令或文件操作。"
    } else {
        "请继续刚才的工作：先用 computer_get_app_state 看窗口，再动手。"
    };
    format!("用户已批准你操作 {name}，{span}。{next}")
}

/// A bot's call. Runs behind the per-bot switch, and looks at the app itself on every call,
/// so a window that changes to something off limits is caught at the next step.
pub async fn call(
    a: &App,
    bot: &str,
    task: &str,
    access: Access,
    name: &str,
    mut arguments: Value,
) -> Result<Value, String> {
    if !bot_config::computer_use(&a.read_db(), bot) {
        return Err("用户已关闭这个 bot 的电脑操作。".into());
    }
    // Commands and files need nobody at the screen; the pointer and keyboard do.
    let hands = !matches!(
        name,
        "computer_list" | RUN_COMMAND | "computer_read_file" | "computer_write_file"
    );
    if hands && crate::outlive::unwatched(a).await {
        return Err(
            "用户已退出 Genmubot，现在没人能看到或接手屏幕操作。先做不需要操作屏幕的部分，并告诉用户重新打开 Genmubot 后再继续。"
                .into(),
        );
    }
    if name == "computer_list" {
        let mut computers = a.computers.list(a).await;
        // A Linux computer takes no app's hands, but its commands and files, like the others.
        computers.retain(|computer| computer["owner_only"] != true || computer["id"] != LOCAL);
        let commands = a.hooks.policy().own_computer(a);
        for computer in &mut computers {
            computer["apps"] = json!(
                computer["owner_only"] != true
                    && (computer["id"] == LOCAL || computer["online"] == true)
            );
            computer["commands"] = json!(
                commands
                    && computer["id"] != LOCAL
                    && computer["work_online"] == true
                    && computer["id"]
                        .as_str()
                        .is_none_or(|id| !a.computers.primary(id))
            );
        }
        // A team Bot's private turn also lists its author's own computers, for commands only.
        if let Some((_, member)) = a
            .shared()
            .then(|| shell::author_workbench(a, bot, task).ok())
            .flatten()
        {
            let commands = member.hooks.policy().own_computer(&member);
            for mut computer in member.computers.list(&member).await {
                if computer["id"] == LOCAL {
                    continue;
                }
                computer["apps"] = false.into();
                computer["commands"] = json!(
                    commands
                        && computer["work_online"] == true
                        && computer["id"]
                            .as_str()
                            .is_none_or(|id| !member.computers.primary(id))
                );
                computers.retain(|listed| listed["id"] != computer["id"]);
                computers.push(computer);
            }
        }
        return Ok(json!({"computers":computers}));
    }
    if shell::TOOLS.contains(&name) {
        return shell::call(a, bot, task, access, name, arguments).await;
    }
    in_range(&arguments)?;
    let tool = name
        .strip_prefix("computer_")
        .filter(|tool| TOOLS.contains(tool))
        .ok_or("Unknown tool")?;
    let computer = arguments
        .as_object_mut()
        .and_then(|fields| fields.remove("computer"))
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| LOCAL.into());
    if a.computers.owner_only(a, &computer) {
        return Err("这台电脑只能由用户本人远程查看和操作。".into());
    }
    if let Some(missing) = a.computers.missing_permission(&computer) {
        return Err(missing);
    }
    let control = a.computers.control(a, &computer)?;
    let mut changed = control.held.subscribe();
    if *changed.borrow() {
        return Err("用户正在接管这台电脑，bot 操作已取消。".into());
    }
    let queued = changed.clone();
    let operation = async {
        // Serialize whole calls, including target checks, across all bots on this computer.
        let _turn = control.turn.lock().await;
        if queued.has_changed().unwrap_or(true) {
            return Err("电脑控制权已变化，请重新查看窗口后再操作。".into());
        }
        if tool == "list_apps" {
            return a
                .computers
                .run(&computer, tool, json!({}))
                .await
                .and_then(content);
        }
        if access == Access::ReadOnly && tool != "get_app_state" {
            return Err(
            "这个 bot 是只读权限，只能看应用窗口，不能操作。告诉用户需要做什么，由用户调高权限。"
                .into(),
        );
        }
        let app = arguments["app"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Give the app")?;
        let found = a
            .computers
            .run(&computer, "resolve_app", json!({"app":app}))
            .await?;
        let target: Value = text_of(&found)
            .and_then(|text| serde_json::from_str(text).ok())
            .ok_or("无法读取电脑操作助手的回复。")?;
        let id = target["id"].as_str().filter(|s| !s.is_empty());
        let id = id.ok_or_else(|| format!("找不到应用 {app}"))?;
        let label = target["name"].as_str().unwrap_or(app);
        if let Some(reason) = refused(id, label, target["title"].as_str().unwrap_or("")) {
            return Err(reason);
        }
        {
            let c = a.db.lock().unwrap();
            let fail = |_| "Could not check the grant".to_string();
            if !task_granted(&c, bot, task, &computer, id).map_err(fail)? {
                return ask(a, &c, bot, task, &computer, id, label)
                    .map_err(|_| "Could not ask the owner".into());
            }
        }
        // Act on what was checked, not on a name that could match something else by now.
        arguments["app"] = target.get("handle").cloned().unwrap_or_else(|| json!(id));
        a.computers
            .run(&computer, tool, arguments)
            .await
            .and_then(content)
    };
    tokio::select! {
        biased;
        _ = changed.changed() => Err("用户正在接管这台电脑，bot 操作已取消。".into()),
        result = operation => result,
    }
}
fn text_of(reply: &Value) -> Option<&str> {
    reply["content"]
        .as_array()?
        .iter()
        .find_map(|item| item["text"].as_str())
}
/// Screenshots stay out of events and chat: they go to the bot and nowhere else.
fn content(reply: Value) -> Result<Value, String> {
    if reply["isError"] == true {
        return Err(text_of(&reply).unwrap_or("The helper failed").to_owned());
    }
    Ok(json!({"mcp_content":reply["content"]}))
}

struct Control {
    held: watch::Sender<bool>,
    turn: tokio::sync::Mutex<()>,
    looked: std::sync::Mutex<Option<ScreenLease>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScreenLease {
    Watching(Instant),
    Returning(Instant),
}

struct Remote {
    /// Full authenticated key; the display ID alone is not a device identity.
    device: Option<Vec<u8>>,
    name: String,
    os: String,
    pid: u32,
    helper_seen: Option<Instant>,
    work_seen: Option<Instant>,
    work_reconnected_at: Option<i64>,
    /// It also serves its owner's personal primary (`RunPoll::isolated_primary`).
    primary: bool,
    held: bool,
    /// It can show the owner its screen and take their input.
    screen: bool,
    /// A Linux computer: it gives the owner its shell instead.
    terminal: bool,
    /// A Mac's system permissions, as its helper last read them.
    permissions: Option<Permissions>,
    /// The bot's action it is running.
    active: Option<String>,
    jobs: mpsc::UnboundedSender<Value>,
    inbox: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>>,
}
impl Remote {
    fn new(device: Option<Vec<u8>>) -> Self {
        let (jobs, inbox) = mpsc::unbounded_channel();
        Self {
            device,
            name: String::new(),
            os: String::new(),
            pid: 0,
            helper_seen: None,
            work_seen: None,
            work_reconnected_at: None,
            primary: false,
            held: false,
            screen: false,
            terminal: false,
            permissions: None,
            active: None,
            jobs,
            inbox: Arc::new(tokio::sync::Mutex::new(inbox)),
        }
    }

    fn online(&self) -> bool {
        self.helper_seen
            .is_some_and(|seen| seen.elapsed() < Duration::from_secs(ONLINE_SECONDS))
    }

    fn work_online(&self) -> bool {
        // Screen control and work polling are independent, including on wake.
        self.work_seen
            .is_some_and(|seen| seen.elapsed() < Duration::from_secs(ONLINE_SECONDS))
    }
    fn record_work_poll(&mut self) -> bool {
        let arrived = !self.work_online();
        if arrived && self.work_seen.is_some() {
            self.work_reconnected_at = Some(crate::time_util::now());
        }
        self.work_seen = Some(Instant::now());
        arrived
    }
    /// A Linux computer of the owner's gives them its shell; no bot's hands work there, only its
    /// commands and files (`shell`). Their other Macs and Windows PCs run bots' calls (`agent`),
    /// under the same rules as this Mac.
    fn owner_only(&self) -> bool {
        self.device.is_some() && self.os != "windows" && self.os != "macos"
    }
}

#[derive(Deserialize, serde::Serialize)]
pub struct WorkDesktop {
    pub name: String,
    pub os: String,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && !name.chars().any(char::is_control)
}

fn desktop_os(os: &str) -> bool {
    matches!(os, "windows" | "macos" | "linux")
}
#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    accessibility: bool,
    screen_recording: bool,
}
struct Pending {
    device: Option<Vec<u8>>,
    claimed: bool,
    result: oneshot::Sender<Value>,
}
struct RelayStreamSlot {
    computer_id: String,
    created: Instant,
    sender: mpsc::Sender<axum::body::Bytes>,
    ready: oneshot::Sender<()>,
}
/// This Mac's helper uses a Unix socket. The owner's other desktops dial in and fetch their work
/// (`agent`), so they need no open port. Who is connected lives in memory:
/// a helper announces itself within seconds of the server coming back.
pub struct Hub {
    dir: PathBuf,
    #[cfg(unix)]
    desktop_socket: Option<PathBuf>,
    #[cfg(target_os = "macos")]
    desktop_helper: Option<macos_peer::Identity>,
    remotes: Mutex<HashMap<String, Remote>>,
    waiting: Mutex<HashMap<String, Pending>>,
    controls: Mutex<HashMap<String, Arc<Control>>>,
    /// True when this secondary desktop holds an active remote-takeover lease from the primary.
    remote_held: AtomicBool,
    /// Active P2P QUIC control channels per remote computer ID.
    direct_controls: Mutex<HashMap<String, direct::ControlChannel>>,
    /// The tokens of the videos other computers send straight to a viewer, by computer and the
    /// viewer's device (`screen::note_offer`).
    direct_offers: Mutex<HashMap<(String, String), Vec<String>>>,
    /// One-time relay video rendezvous slots for secondary desktops behind symmetric NAT.
    relay_streams: Mutex<HashMap<String, RelayStreamSlot>>,
    /// Commands and file calls still going on each computer (`shell::Running`).
    commands: Mutex<HashMap<String, usize>>,
    /// Commands this workbench's desktop has received, including ones that have yet to start.
    device_runs: Mutex<BTreeMap<String, shell::DeviceRunState>>,
    /// Last-known local helper permissions, reused by passive status polls when the helper is idle.
    last_local_permissions: Mutex<Option<Value>>,
    /// When the local helper was last probed for permissions, to rate-limit passive reprobes.
    last_permission_probe: Mutex<Option<Instant>>,
}

#[test]
fn work_readiness_tracks_the_executor_independently_of_screen_control() {
    let mut remote = Remote::new(Some(vec![]));
    let now = Instant::now();
    let stale = now - Duration::from_secs(ONLINE_SECONDS + 1);
    let states = [None, Some(stale), Some(now)];
    for helper in states {
        for worker in states {
            remote.helper_seen = helper;
            remote.work_seen = worker;
            assert_eq!(remote.online(), helper == Some(now));
            assert_eq!(remote.work_online(), worker == Some(now));
        }
    }
    remote.work_seen = None;
    assert!(remote.record_work_poll());
    assert_eq!(remote.work_reconnected_at, None);
    remote.work_seen = Some(stale);
    assert!(remote.record_work_poll());
    let recovered = remote.work_reconnected_at.unwrap();
    assert!(!remote.record_work_poll());
    assert_eq!(remote.work_reconnected_at, Some(recovered));
}

#[test]
fn genmubot_itself_is_refused_in_every_edition() {
    let personal = include_str!("../../scripts/package-personal.py")
        .split_once("\"CFBundleIdentifier\": \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .unwrap()
        .0;
    for (id, own) in [
        ("com.genmuon.genmubot", true),
        (personal, true),
        ("com.genmubot.computeruse", true),
        ("GenmubotRune", true),
        ("com.apple.TextEdit", false),
    ] {
        assert_eq!(refused(id, "App", "Bot settings").is_some(), own, "{id}");
    }
}
