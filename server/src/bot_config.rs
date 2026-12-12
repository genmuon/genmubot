//! Observed bot presentation metadata and server-owned default workspaces.
use super::*;
use std::path::{Path as FsPath, PathBuf};
#[cfg(not(windows))]
use std::process::Stdio;
pub fn emoji() -> String {
    "🤖".into()
}
pub fn valid_emoji(value: &str) -> bool {
    static ALLOWED: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    value.len() <= 256
        && ALLOWED
            .get_or_init(|| {
                serde_json::from_str(include_str!("../../shared/emoji-allowed.json"))
                    .expect("Bundled Unicode emoji allowlist must be valid")
            })
            .contains(value)
}
pub fn shape() -> String {
    "shape_05".into()
}
/// Degrees a default robot leans by, as in the company's logo.
pub const ANGLE: i64 = -20;
pub fn angle() -> i64 {
    ANGLE
}
pub fn valid_angle(v: i64) -> bool {
    (-45..=45).contains(&v)
}
/// `#RRGGBB`.
pub fn hex_color(v: &str) -> bool {
    v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit())
}
/// A robot's chosen colour: empty leaves it to the default, which follows the theme.
pub fn valid_tint(v: &str) -> bool {
    v.is_empty() || hex_color(v)
}
/// Robot materials, fixed pictures and portraits that follow the current AI.
pub fn valid_material(v: &str) -> bool {
    let portrait = v
        .strip_prefix("portrait-auto-")
        .or_else(|| v.strip_prefix("portrait-"));
    matches!(v, "" | "glass" | "felt" | "meme-man" | "milk-frog")
        || matches!(
            portrait,
            Some(
                "deepseek"
                    | "claude"
                    | "gpt"
                    | "gemini"
                    | "glm"
                    | "kimi"
                    | "qwen"
                    | "grok"
                    | "minimax"
                    | "doubao"
            )
        )
}
/// `shape_13` is the cat's, and nobody picks that.
pub fn valid_shape(v: &str) -> bool {
    (1..=30).any(|i| i != 13 && v == format!("shape_{i:02}"))
}
pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS bot_groups(id TEXT PRIMARY KEY,name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS bot_metadata(bot_id TEXT PRIMARY KEY REFERENCES bots(id),avatar_shape TEXT NOT NULL DEFAULT 'shape_05',pinned INTEGER NOT NULL DEFAULT 0,group_id TEXT REFERENCES bot_groups(id),unread INTEGER NOT NULL DEFAULT 0,hidden INTEGER NOT NULL DEFAULT 0,avatar_emoji TEXT,access TEXT,connectors TEXT,deleted_at TEXT,avatar_angle INTEGER NOT NULL DEFAULT -20,avatar_body TEXT NOT NULL DEFAULT '',avatar_face TEXT NOT NULL DEFAULT '',avatar_material TEXT NOT NULL DEFAULT '',computer_use INTEGER NOT NULL DEFAULT 0,is_main INTEGER NOT NULL DEFAULT 0,model TEXT,effort TEXT,speed TEXT,vendor TEXT,daily_tokens INTEGER,widgets_enabled INTEGER NOT NULL DEFAULT 1);
CREATE TABLE IF NOT EXISTS bot_vendor_nodes(bot_id TEXT PRIMARY KEY REFERENCES bots(id),computer TEXT NOT NULL,vendor TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS managed_bot_workspaces(bot_id TEXT PRIMARY KEY REFERENCES bots(id),project TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS bot_backups(bot_id TEXT NOT NULL REFERENCES bots(id),rank INTEGER NOT NULL,provider TEXT NOT NULL,PRIMARY KEY(bot_id,rank));
CREATE TABLE IF NOT EXISTS bot_github_repos(bot_id TEXT PRIMARY KEY REFERENCES bots(id),repos TEXT NOT NULL);")?;
    c.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS one_main_bot ON bot_metadata(is_main) WHERE is_main=1;",
    )?;
    backgrounds::init(c)
}
/// The GitHub repositories a Bot may use, `owner/name`; `None` is every one its GitHub connection
/// reaches.
pub fn github_repos(c: &Connection, bot: &str) -> Option<Vec<String>> {
    c.prepare_cached("SELECT repos FROM bot_github_repos WHERE bot_id=?1")
        .and_then(|mut q| q.query_row([bot], |r| r.get::<_, String>(0)))
        .ok()
        .and_then(|repos| serde_json::from_str(&repos).ok())
}

/// GitHub's `owner/name`, as the widget and project updates accept it.
pub fn valid_repo(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(owner, name)| {
        repo.len() <= 140
            && !owner.is_empty()
            && !name.is_empty()
            && !matches!(name, "." | "..")
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    })
}

// Only the confirmed Windows settings mutation writes this value. Import writes plain "full".
pub const WINDOWS_CONFIRMED_FULL: &str = "windows_confirmed_full";

fn parse_access(access: Option<&str>) -> runner::Access {
    if cfg!(windows) {
        match access {
            Some(WINDOWS_CONFIRMED_FULL) => runner::Access::Full,
            Some("workspace") => runner::Access::Workspace,
            _ => runner::Access::ReadOnly,
        }
    } else {
        access
            .and_then(runner::Access::parse)
            .unwrap_or(runner::Access::Full)
    }
}

/// What a run may do, read when it starts. Windows requires a separate explicit Full choice.
pub fn run_settings(
    c: &Connection,
    bot: &str,
) -> rusqlite::Result<(runner::Access, Option<Vec<String>>)> {
    use rusqlite::OptionalExtension;
    let row: Option<(Option<String>, Option<String>)> = c
        .prepare_cached("SELECT access,connectors FROM bot_metadata WHERE bot_id=?1")?
        .query_row([bot], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let (access, connectors) = row.unwrap_or_default();
    Ok((
        parse_access(access.as_deref()),
        // Only an unset value grants all connectors. Invalid stored selections grant none.
        connectors.map(|raw| serde_json::from_str(&raw).unwrap_or_default()),
    ))
}
pub fn connector_selection(a: &App, connectors: Option<Vec<String>>) -> Option<Vec<String>> {
    if a.hooks.policy().shared(a) {
        return Some(connectors.unwrap_or_default());
    }
    connectors
}

pub fn widgets_enabled(c: &Connection, bot: &str) -> bool {
    use rusqlite::OptionalExtension;
    c.prepare_cached("SELECT widgets_enabled FROM bot_metadata WHERE bot_id=?1")
        .and_then(|mut q| q.query_row([bot], |r| r.get::<_, bool>(0)).optional())
        .is_ok_and(|enabled| enabled.unwrap_or(true))
}

/// Off until the owner turns it on, per bot.
pub fn computer_use(c: &Connection, bot: &str) -> bool {
    c.prepare_cached("SELECT computer_use FROM bot_metadata WHERE bot_id=?1")
        .and_then(|mut q| q.query_row([bot], |r| r.get::<_, bool>(0)))
        .unwrap_or(false)
}
/// The engines that take over in turn when the bot's own one is out of usage, first to last.
pub fn backups(c: &Connection, bot: &str) -> Vec<String> {
    c.prepare_cached("SELECT provider FROM bot_backups WHERE bot_id=?1 ORDER BY rank")
        .and_then(|mut q| q.query_map([bot], |r| r.get(0))?.collect())
        .unwrap_or_default()
}
/// What the owner picked in the composer. None leaves it to the CLI's own default.
#[derive(Clone, Default)]
pub struct ModelChoice {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub vendor: Option<String>,
}
pub fn model_choice(c: &Connection, bot: &str) -> ModelChoice {
    c.prepare_cached("SELECT model,effort,speed,vendor FROM bot_metadata WHERE bot_id=?1")
        .and_then(|mut q| {
            q.query_row([bot], |r| {
                Ok(ModelChoice {
                    model: r.get(0)?,
                    effort: r.get(1)?,
                    speed: r.get(2)?,
                    vendor: r.get(3)?,
                })
            })
        })
        .unwrap_or_default()
}
pub fn vendor_selected_on(
    c: &Connection,
    bot: &str,
    computer: &str,
    vendor: &str,
) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_vendor_nodes WHERE bot_id=?1 AND computer=?2 AND vendor=?3)",
        params![bot, computer, vendor],
        |row| row.get(0),
    )
}
/// These end up on a CLI's command line, so they must never read as a flag or break out of quotes.
pub fn valid_choice(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/@[]-~".contains(&b))
}
/// Where the server sends what only the owner can act on, such as a CLI's sign-in link.
/// Everyone has one from the first start: it can be renamed and handed over, never removed.
pub fn main_bot(c: &Connection) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    c.query_row(
        "SELECT bot_id FROM bot_metadata WHERE is_main=1 AND deleted_at IS NULL",
        [],
        |r| r.get(0),
    )
    .optional()
}
pub fn display_text(v: &Value) -> Option<String> {
    // A line cut at the size limit is half a JSON event, never words for the owner.
    if v["truncated"] == true {
        return None;
    }
    for key in ["result", "text"] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            if !s.is_empty() {
                return Some(s.into());
            }
        }
    }
    if let Some(s) = v.pointer("/item/text").and_then(Value::as_str) {
        if !s.is_empty() {
            return Some(s.into());
        }
    }
    if let Some(a) = v.pointer("/message/content").and_then(Value::as_array) {
        let text = a
            .iter()
            .filter_map(|v| v.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

#[cfg(unix)]
type SoulStamp = (std::time::SystemTime, u64, u64, u64, i64, i64);
#[cfg(not(unix))]
type SoulStamp = (std::time::SystemTime, u64);

type SoulCacheMap = HashMap<PathBuf, (SoulStamp, Option<&'static str>)>;

fn soul_cache() -> &'static Mutex<SoulCacheMap> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<SoulCacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn invalidate_soul_cache(path: &FsPath) {
    soul_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(path);
}

fn cached_personality(path: &FsPath) -> Option<&'static str> {
    if crate::attachments::workspace_files::shared_fs() {
        let soul = crate::memory::read(path);
        return crate::personality::current(&soul);
    }
    let cache = soul_cache();
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        cache.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
        return None;
    };
    if !meta.is_file() {
        cache.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
        return None;
    }
    let len = meta.len();
    let Ok(mtime) = meta.modified() else {
        let soul = crate::memory::read(path);
        return crate::personality::current(&soul);
    };
    #[cfg(unix)]
    let stamp: SoulStamp = {
        use std::os::unix::fs::MetadataExt;
        (
            mtime,
            len,
            meta.dev(),
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec(),
        )
    };
    #[cfg(not(unix))]
    let stamp: SoulStamp = (mtime, len);
    {
        let map = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_stamp, personality)) = map.get(path) {
            if *cached_stamp == stamp {
                return *personality;
            }
        }
    }
    let soul = crate::memory::read(path);
    let personality = crate::personality::current(&soul);
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= 256 {
        map.clear();
    }
    map.insert(path.to_path_buf(), (stamp, personality));
    personality
}

/// Consolidated `bot_metadata` columns read in a single query (or `LEFT JOIN`) instead of six
/// separate lookups per bot.
pub struct BotMeta {
    avatar_shape: String,
    pinned: bool,
    group_id: Option<String>,
    unread: bool,
    hidden: bool,
    avatar_emoji: String,
    avatar_angle: i64,
    avatar_body: String,
    avatar_face: String,
    main: bool,
    avatar_material: String,
    access: Option<String>,
    connectors: Option<String>,
    widgets_enabled: bool,
    computer_use: bool,
    daily_tokens: Option<i64>,
    model: Option<String>,
    effort: Option<String>,
    speed: Option<String>,
    vendor: Option<String>,
}

impl Default for BotMeta {
    fn default() -> Self {
        Self {
            avatar_shape: shape(),
            pinned: false,
            group_id: None,
            unread: false,
            hidden: false,
            avatar_emoji: emoji(),
            avatar_angle: ANGLE,
            avatar_body: String::new(),
            avatar_face: String::new(),
            main: false,
            avatar_material: String::new(),
            access: None,
            connectors: None,
            widgets_enabled: true,
            computer_use: false,
            daily_tokens: None,
            model: None,
            effort: None,
            speed: None,
            vendor: None,
        }
    }
}

impl BotMeta {
    /// Column list matching `from_joined_row` for queries that `LEFT JOIN bot_metadata m`.
    pub const JOINED_COLUMNS: &'static str = "m.bot_id IS NOT NULL,m.avatar_shape,m.pinned,m.group_id,m.unread,m.hidden,COALESCE(m.avatar_emoji,'🤖'),m.avatar_angle,m.avatar_body,m.avatar_face,(m.is_main=1 AND m.deleted_at IS NULL),m.avatar_material,m.access,m.connectors,m.widgets_enabled,m.computer_use,m.daily_tokens,m.model,m.effort,m.speed,m.vendor";

    pub fn from_joined_row(r: &rusqlite::Row, offset: usize) -> rusqlite::Result<Self> {
        let has_meta: bool = r.get(offset)?;
        if !has_meta {
            return Ok(Self::default());
        }
        Ok(Self {
            avatar_shape: r.get(offset + 1)?,
            pinned: r.get(offset + 2)?,
            group_id: r.get(offset + 3)?,
            unread: r.get(offset + 4)?,
            hidden: r.get(offset + 5)?,
            avatar_emoji: r.get(offset + 6)?,
            avatar_angle: r.get(offset + 7)?,
            avatar_body: r.get(offset + 8)?,
            avatar_face: r.get(offset + 9)?,
            main: r.get(offset + 10)?,
            avatar_material: r.get(offset + 11)?,
            access: r.get(offset + 12)?,
            connectors: r.get(offset + 13)?,
            widgets_enabled: r.get(offset + 14)?,
            computer_use: r.get(offset + 15)?,
            daily_tokens: r.get(offset + 16)?,
            model: r.get(offset + 17)?,
            effort: r.get(offset + 18)?,
            speed: r.get(offset + 19)?,
            vendor: r.get(offset + 20)?,
        })
    }

    fn load(c: &Connection, id: &str) -> rusqlite::Result<Self> {
        use rusqlite::OptionalExtension;
        let sql = format!(
            "SELECT {} FROM bot_metadata m WHERE m.bot_id=?1",
            Self::JOINED_COLUMNS
        );
        c.prepare_cached(&sql)?
            .query_row([id], |r| Self::from_joined_row(r, 0))
            .optional()
            .map(Option::unwrap_or_default)
    }
}

/// Preloaded per-bot maps for `GET /api/bots` so listing N bots executes O(1) aggregate queries
/// instead of per-bot N+1 lookups across metadata, receipts, grants, and task context tables.
pub struct BatchData {
    queued_counts: HashMap<String, i64>,
    running_counts: HashMap<String, i64>,
    used_counts: HashMap<String, i64>,
    pending_actions: HashMap<String, i64>,
    github_repos: HashMap<String, Vec<String>>,
    backups: HashMap<String, Vec<String>>,
    unread_cursors: HashMap<String, i64>,
    unread_notices: HashMap<i64, Value>,
    chosen_computers: HashMap<String, String>,
    moving_bots: std::collections::HashSet<String>,
    move_statuses: HashMap<String, Value>,
    approval_modes: HashMap<String, String>,
    follow_pulls: std::collections::HashSet<String>,
    cat_bot: Option<String>,
    system_bot: Option<String>,
    managed_workspaces: HashMap<String, String>,
    canonical_workspace_root: Option<PathBuf>,
    computer_grants: HashMap<String, Vec<Value>>,
    tool_grants: HashMap<String, Vec<Value>>,
    thread_grants: HashMap<String, Vec<Value>>,
    market_summaries: HashMap<String, Value>,
    backgrounds: HashMap<String, String>,
    room_members: HashMap<String, Vec<String>>,
    room_modes: HashMap<String, String>,
    closed_threads: std::collections::HashSet<String>,
    cleaning_up_bots: std::collections::HashSet<String>,
    team_model_prefs: Option<hooks::ModelBatch>,
}

impl BatchData {
    pub fn load(a: &crate::App, c: &Connection) -> rusqlite::Result<Self> {
        use rusqlite::OptionalExtension;
        let mut queued_counts = HashMap::new();
        let mut running_counts = HashMap::new();
        {
            let mut stmt = c.prepare_cached(
                "SELECT bot_id, status, count(*) FROM tasks WHERE status IN ('queued','running') GROUP BY bot_id, status",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let bot_id: String = r.get(0)?;
                let status: String = r.get(1)?;
                let count: i64 = r.get(2)?;
                if status == "queued" {
                    queued_counts.insert(bot_id, count);
                } else {
                    running_counts.insert(bot_id, count);
                }
            }
        }
        let mut used_counts = HashMap::new();
        {
            let mut stmt = c.prepare_cached(
                "SELECT bot_id, count(*) FROM bot_messages
                 WHERE origin='user' AND created_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','-30 days')
                 GROUP BY bot_id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                used_counts.insert(r.get::<_, String>(0)?, r.get::<_, i64>(1)?);
            }
        }
        let pending_actions = approvals::pending_counts(c)?;
        let mut github_repos = HashMap::new();
        {
            let mut stmt = c.prepare_cached("SELECT bot_id, repos FROM bot_github_repos")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let bot_id: String = r.get(0)?;
                let raw: String = r.get(1)?;
                if let Ok(parsed) = serde_json::from_str::<Vec<String>>(&raw) {
                    github_repos.insert(bot_id, parsed);
                }
            }
        }
        let mut backups: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut stmt =
                c.prepare_cached("SELECT bot_id, provider FROM bot_backups ORDER BY bot_id, rank")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let bot_id: String = r.get(0)?;
                let provider: String = r.get(1)?;
                backups.entry(bot_id).or_default().push(provider);
            }
        }
        let unread_cursors = if !a.hooks.policy().shared(a) {
            bot_workbench::receipts::latest_all(c)?
        } else {
            HashMap::new()
        };
        let unread_notices = if !unread_cursors.is_empty() {
            let cursors: Vec<i64> = unread_cursors
                .values()
                .copied()
                .filter(|&v| v > 0)
                .collect();
            bot_workbench::receipts::notices_batch(c, &cursors)?
        } else {
            HashMap::new()
        };
        let chosen_computers = a.hooks.execution().chosen_all(a, c)?;
        let moving_bots = a.hooks.execution().moving_all(a);
        let move_statuses = a.hooks.execution().move_statuses_all(c, &moving_bots)?;
        let approval_modes = crate::approvals::saved_modes_all(c)?;
        let mut follow_pulls = std::collections::HashSet::new();
        {
            let mut stmt = c.prepare_cached("SELECT bot_id FROM bot_pull_follows")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                follow_pulls.insert(r.get::<_, String>(0)?);
            }
        }
        let cat_bot = crate::cat::id(c)?;
        let system_bot: Option<String> = c
            .prepare_cached("SELECT bot_id FROM workbench_system_bot LIMIT 1")?
            .query_row([], |r| r.get(0))
            .optional()?;
        let mut managed_workspaces = HashMap::new();
        {
            let mut stmt =
                c.prepare_cached("SELECT bot_id, project FROM managed_bot_workspaces")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                managed_workspaces.insert(r.get::<_, String>(0)?, r.get::<_, String>(1)?);
            }
        }
        let canonical_workspace_root = a.workspace_root.canonicalize().ok();
        let computer_grants = computer::grants_all(c)?;
        let tool_grants = approvals::grants_all(c)?;
        let thread_grants = approvals::thread_grants_all(c)?;
        let market_summaries = market::summaries_all(c)?;
        let backgrounds = backgrounds::versions_all(c)?;
        let room_members = rooms::members_all(c)?;
        let room_modes = rooms::modes_all(c)?;
        let mut closed_threads = std::collections::HashSet::new();
        {
            let mut stmt = c.prepare_cached("SELECT thread_id FROM closed_bot_threads")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                closed_threads.insert(r.get::<_, String>(0)?);
            }
        }
        let cleaning_up_bots = {
            let stop_tasks: Vec<String> = a.stops.lock().unwrap().keys().cloned().collect();
            let mut set = std::collections::HashSet::new();
            if !stop_tasks.is_empty() {
                let mut stmt = c.prepare_cached(
                    "SELECT DISTINCT bot_id FROM tasks WHERE id IN (SELECT value FROM json_each(?1))",
                )?;
                let mut rows = stmt.query([json!(stop_tasks).to_string()])?;
                while let Some(r) = rows.next()? {
                    set.insert(r.get::<_, String>(0)?);
                }
            }
            set
        };
        let team_model_prefs = a.hooks.enrichment().load_model_batch(a, c)?;
        Ok(Self {
            queued_counts,
            running_counts,
            used_counts,
            pending_actions,
            github_repos,
            backups,
            unread_cursors,
            unread_notices,
            chosen_computers,
            moving_bots,
            move_statuses,
            approval_modes,
            follow_pulls,
            cat_bot,
            system_bot,
            managed_workspaces,
            canonical_workspace_root,
            computer_grants,
            tool_grants,
            thread_grants,
            market_summaries,
            backgrounds,
            room_members,
            room_modes,
            closed_threads,
            cleaning_up_bots,
            team_model_prefs,
        })
    }

    pub fn chosen_computer(&self, bot: &str) -> Option<&str> {
        self.chosen_computers.get(bot).map(String::as_str)
    }

    pub fn is_moving(&self, bot: &str) -> bool {
        self.moving_bots.contains(bot)
    }

    pub fn move_status(&self, bot: &str) -> Option<Value> {
        self.move_statuses.get(bot).cloned()
    }

    pub fn has_active_tasks(&self, bot: &str) -> bool {
        self.queued_counts.get(bot).copied().unwrap_or(0) > 0
            || self.running_counts.get(bot).copied().unwrap_or(0) > 0
    }

    pub fn is_running(&self, bot: &str) -> bool {
        self.running_counts.get(bot).copied().unwrap_or(0) > 0
            || self.cleaning_up_bots.contains(bot)
    }

    pub fn is_cleaning_up(&self, bot: &str) -> bool {
        self.cleaning_up_bots.contains(bot)
    }

    pub fn managed_project(&self, bot: &str, project: &str) -> Option<PathBuf> {
        let registered = self.managed_workspaces.get(bot)?;
        if registered != project {
            return None;
        }
        let root = self.canonical_workspace_root.as_deref()?;
        let canonical = FsPath::new(project).canonicalize().ok()?;
        if canonical == FsPath::new(project) && canonical.parent() == Some(root) {
            Some(canonical)
        } else {
            None
        }
    }

    pub fn team_model_prefs(&self) -> Option<&hooks::ModelBatch> {
        self.team_model_prefs.as_ref()
    }
}

#[cfg(test)]
pub fn enrich(
    a: &crate::App,
    c: &Connection,
    bot: Value,
    shared_main: Option<&str>,
) -> rusqlite::Result<Value> {
    enrich_batched(a, c, bot, shared_main, None, None, false).map(|(bot, _)| bot)
}

pub fn enrich_batched(
    a: &crate::App,
    c: &Connection,
    mut bot: Value,
    shared_main: Option<&str>,
    meta: Option<BotMeta>,
    batch: Option<&BatchData>,
    compute_latest_msg: bool,
) -> rusqlite::Result<(Value, Option<String>)> {
    let id = bot["id"].as_str().unwrap().to_string();
    let meta = match meta {
        Some(meta) => meta,
        None => BotMeta::load(c, &id)?,
    };
    let access = parse_access(meta.access.as_deref());
    let connectors = meta
        .connectors
        .map(|raw| serde_json::from_str(&raw).unwrap_or_default());
    let obj = bot.as_object_mut().expect("bot object");
    obj.insert("avatar_shape".into(), json!(meta.avatar_shape));
    obj.insert("pinned".into(), json!(meta.pinned));
    obj.insert("group_id".into(), json!(meta.group_id));
    obj.insert("unread".into(), json!(meta.unread));
    obj.insert("hidden".into(), json!(meta.hidden));
    obj.insert("avatar_emoji".into(), json!(meta.avatar_emoji));
    obj.insert("avatar_angle".into(), json!(meta.avatar_angle));
    obj.insert("avatar_body".into(), json!(meta.avatar_body));
    obj.insert("avatar_face".into(), json!(meta.avatar_face));
    obj.insert("main".into(), json!(meta.main));
    obj.insert("avatar_material".into(), json!(meta.avatar_material));
    if !a.hooks.policy().shared(a) {
        let cursor = match batch {
            Some(b) => b.unread_cursors.get(&id).copied().unwrap_or(0),
            None => bot_workbench::receipts::latest(c, &id)?,
        };
        bot["unread_cursor"] = json!(cursor);
        if cursor == 0 {
            bot["unread_tab"] = Value::Null;
            bot["unread_preview"] = json!("");
            bot["unread_failed"] = json!(false);
            bot["unread_routine_alert"] = Value::Null;
        } else {
            let notice = match batch.and_then(|b| b.unread_notices.get(&cursor)) {
                Some(cached) => cached.clone(),
                None => bot_workbench::receipts::notice(c, cursor)?,
            };
            bot["unread_tab"] = notice["tab"].clone();
            bot["unread_preview"] = notice["preview"].clone();
            bot["unread_failed"] = notice["failed"].clone();
            bot["unread_routine_alert"] = notice["routine_alert"].clone();
        }
        bot["unread"] = json!(cursor > 0 || bot["unread"] == true);
    }
    bot["computer"] = match batch {
        Some(b) => json!(b.chosen_computers.get(&id)),
        None => json!(a.hooks.execution().chosen(a, c, &id)),
    };
    bot["access"] = json!(access.as_str());
    if a.hooks.policy().shared(a) {
        let limit = a.hooks.policy().capped(a, runner::Access::Workspace);
        bot["file_access_limit"] = json!(limit.as_str());
    }
    bot["connectors"] = json!(connector_selection(a, connectors));
    bot["widgets_enabled"] = json!(meta.widgets_enabled);
    bot["computer_use"] = json!(meta.computer_use);
    let saved_approval = batch.map(|b| b.approval_modes.get(&id).map(String::as_str).unwrap_or(""));
    bot["approval_by_operation"] = match saved_approval {
        Some(saved) => crate::approvals::team_modes_from_saved(saved),
        None => crate::approvals::team_modes(c, &id),
    };
    if !a.hooks.policy().shared(a) {
        bot["approval"] = match saved_approval {
            Some(saved) => json!(crate::approvals::mode_from_saved(saved)),
            None => json!(crate::approvals::mode(c, &id)),
        };
    }
    match batch {
        Some(b) => {
            if b.cat_bot.as_deref() != Some(id.as_str()) && !b.market_summaries.contains_key(&id) {
                if let Some(project) = b.managed_workspaces.get(&id) {
                    let path = PathBuf::from(project).join("AGENTS.md");
                    bot["personality"] = json!(cached_personality(&path));
                }
            }
        }
        None => {
            if let Ok(path) = crate::memory::hidden(c, &id, true) {
                bot["personality"] = json!(cached_personality(&path));
            }
        }
    }
    bot["follow_pulls"] = match batch {
        Some(b) => json!(b.follow_pulls.contains(&id)),
        None => json!(crate::bot_pulls::follow::on(c, &id)),
    };
    bot["github_repos"] = match batch {
        Some(b) => json!(b.github_repos.get(&id)),
        None => json!(github_repos(c, &id)),
    };
    bot["backups"] = match batch {
        Some(b) => json!(b.backups.get(&id).map(Vec::as_slice).unwrap_or(&[])),
        None => json!(backups(c, &id)),
    };
    bot["daily_tokens"] = json!(meta.daily_tokens);
    bot["special"] = match batch {
        Some(b) => json!((b.cat_bot.as_deref() == Some(id.as_str())).then_some("cat")),
        None => json!(special::kind(c, &id)?),
    };
    bot["quota_builtin"] = match batch {
        Some(b) => json!(
            b.cat_bot.as_deref() == Some(id.as_str())
                || b.system_bot.as_deref() == Some(id.as_str())
        ),
        None => json!(quota::builtin(c, &id)?),
    };
    bot["model"] = json!(meta.model);
    bot["effort"] = json!(meta.effort);
    bot["speed"] = json!(meta.speed);
    bot["vendor"] = json!(meta.vendor);
    bot["computer_grants"] = match batch {
        Some(b) => json!(b.computer_grants.get(&id).map(Vec::as_slice).unwrap_or(&[])),
        None => json!(computer::grants(c, &id)?),
    };
    bot["tool_grants"] = match batch {
        Some(b) => json!(b.tool_grants.get(&id).map(Vec::as_slice).unwrap_or(&[])),
        None => json!(approvals::grants(c, &id)?),
    };
    bot["thread_grants"] = match batch {
        Some(b) => json!(b.thread_grants.get(&id).map(Vec::as_slice).unwrap_or(&[])),
        None => json!(approvals::thread_grants(c, &id)?),
    };
    bot["market"] = match batch {
        Some(b) => b.market_summaries.get(&id).cloned().unwrap_or(Value::Null),
        None => market::summary(c, &id)?,
    };
    bot["queued_count"] = match batch {
        Some(b) => json!(b.queued_counts.get(&id).copied().unwrap_or(0)),
        None => json!(c
            .prepare_cached("SELECT count(*) FROM tasks WHERE bot_id=?1 AND status='queued'")?
            .query_row([&id], |r| r.get::<_, i64>(0))?),
    };
    bot["pending_actions"] = match batch {
        Some(b) => json!(b.pending_actions.get(&id).copied().unwrap_or(0)),
        None => json!(approvals::pending_count(c, &id)?),
    };
    bot["background"] = match batch {
        Some(b) => json!(b.backgrounds.get(&id)),
        None => json!(backgrounds::version(c, &id)?),
    };
    bot["used"] = match batch {
        Some(b) => json!(b.used_counts.get(&id).copied().unwrap_or(0)),
        None => json!(c
            .prepare_cached("SELECT count(*) FROM bot_messages WHERE bot_id=?1 AND origin='user' AND created_at>=strftime('%Y-%m-%dT%H:%M:%fZ','now','-30 days')")?
            .query_row([&id], |r| r.get::<_, i64>(0))?),
    };
    bot["last_preview"] = json!("");
    bot["last_failed"] = json!(false);
    bot["last_message_at"] = Value::Null;
    if bot["provider"] == rooms::PROVIDER {
        match batch {
            Some(b) => {
                bot["members"] = json!(b.room_members.get(&id).map(Vec::as_slice).unwrap_or(&[]));
                bot["room_mode"] = json!(b
                    .room_modes
                    .get(&id)
                    .map(String::as_str)
                    .unwrap_or(rooms::MODE_AUTO));
            }
            None => {
                let members = rooms::members(c, &id)?;
                bot["members"] = json!(members.iter().map(|m| &m.0).collect::<Vec<_>>());
                bot["room_mode"] = json!(rooms::mode(c, &id)?);
            }
        }
    }
    let latest_msg = if compute_latest_msg && shared_main.is_none() {
        let mut q = if batch.is_some() {
            c.prepare_cached(
                "SELECT ce.kind,ce.content,e.kind,e.data,ce.created_at,
                        COALESCE(m.origin,'user'),
                        json_extract(m.payload,'$.hidden') IS NULL,
                        NULLIF(TRIM(COALESCE(json_extract(m.payload,'$.display_content'),ce.content)),''),
                        COALESCE(x.thread_id,''),
                        0
                 FROM bot_chat_entries ce
                 LEFT JOIN events e ON e.id=ce.event_id
                 LEFT JOIN bot_messages m ON m.task_id=ce.task_id
                 LEFT JOIN thread_tasks x ON x.task_id=ce.task_id
                 WHERE ce.bot_id=?1 AND json_extract(e.data,'$.type') IS NOT 'stream_event'
                 ORDER BY ce.id DESC LIMIT 50",
            )?
        } else {
            c.prepare_cached(
                "SELECT ce.kind,ce.content,e.kind,e.data,ce.created_at,
                        COALESCE(m.origin,'user'),
                        json_extract(m.payload,'$.hidden') IS NULL,
                        NULLIF(TRIM(COALESCE(json_extract(m.payload,'$.display_content'),ce.content)),''),
                        COALESCE(x.thread_id,''),
                        EXISTS(SELECT 1 FROM closed_bot_threads WHERE thread_id=x.thread_id)
                 FROM bot_chat_entries ce
                 LEFT JOIN events e ON e.id=ce.event_id
                 LEFT JOIN bot_messages m ON m.task_id=ce.task_id
                 LEFT JOIN thread_tasks x ON x.task_id=ce.task_id
                 WHERE ce.bot_id=?1 AND json_extract(e.data,'$.type') IS NOT 'stream_event'
                 ORDER BY ce.id DESC LIMIT 50",
            )?
        };
        let mut rows = q.query([&id])?;
        let mut preview_done = false;
        let mut latest_msg: Option<String> = None;
        let mut latest_unresolved = false;
        let mut seen_rows = 0usize;
        while let Some(r) = rows.next()? {
            seen_rows += 1;
            let kind: String = r.get(0)?;
            let content: Option<String> = r.get(1)?;
            let event_kind: Option<String> = r.get(2)?;
            let data: Option<String> = r.get(3)?;
            let time: String = r.get(4)?;
            let value = if matches!(
                event_kind.as_deref(),
                Some("output" | "failed" | "bot_file")
            ) {
                data.and_then(|s| serde_json::from_str::<Value>(&s).ok())
            } else {
                None
            };
            if !preview_done {
                let text = if kind == "user_message" {
                    content
                } else {
                    match (event_kind.as_deref(), value.as_ref()) {
                        (Some("output"), Some(v)) => display_text(v).map(|text| plain(&text)),
                        // The runner's own words mean nothing to the owner; the page says it in theirs.
                        (Some("failed"), Some(v)) => {
                            bot["last_failed"] = json!(true);
                            bot["last_message_at"] = json!(time);
                            if let Some(alert) = v["routine_alert"].as_bool() {
                                bot["routine_alert"] = json!(alert);
                                bot["last_preview"] = json!(v["message"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .replace(['\r', '\n'], " ")
                                    .chars()
                                    .take(160)
                                    .collect::<String>());
                            }
                            preview_done = true;
                            None
                        }
                        _ => None,
                    }
                };
                if !preview_done {
                    if let Some(text) = text.filter(|s| !s.is_empty()) {
                        bot["last_preview"] = json!(text
                            .replace(['\r', '\n'], " ")
                            .chars()
                            .take(160)
                            .collect::<String>());
                        bot["last_message_at"] = json!(time);
                        preview_done = true;
                    }
                }
            }
            if latest_msg.is_none() && !latest_unresolved {
                let not_hidden: bool = r.get(6)?;
                let thread_id: String = r.get(8)?;
                let thread_closed: bool = match batch {
                    Some(b) => !thread_id.is_empty() && b.closed_threads.contains(&thread_id),
                    None => r.get(9)?,
                };
                if not_hidden && !thread_id.starts_with("bg:") && !thread_closed {
                    if kind == "user_message" {
                        let origin: String = r.get(5)?;
                        if matches!(origin.as_str(), "user" | "notice" | "room") {
                            let display_or_content: Option<String> = r.get(7)?;
                            match display_or_content
                                .as_deref()
                                .and_then(bot_workbench::preview::preview_text_line)
                            {
                                Some(text) => latest_msg = Some(text),
                                None => latest_unresolved = true,
                            }
                        }
                    } else if event_kind.as_deref() == Some("bot_file") {
                        if let Some(text) = value
                            .as_ref()
                            .and_then(|v| v["file"]["filename"].as_str())
                            .and_then(bot_workbench::preview::preview_text_line)
                        {
                            latest_msg = Some(text);
                        }
                    } else if event_kind.as_deref() == Some("output") {
                        if let Some(line) = value
                            .as_ref()
                            .and_then(bot_workbench::preview::preview_output_line)
                        {
                            latest_msg = Some(line);
                        }
                    }
                }
            }
            if preview_done && (latest_msg.is_some() || latest_unresolved) {
                break;
            }
        }
        if latest_msg.is_some() {
            latest_msg
        } else if !latest_unresolved && seen_rows < 50 {
            Some(String::new())
        } else {
            None
        }
    } else {
        let mut q = c.prepare_cached(
            "SELECT ce.kind,ce.content,e.kind,e.data,ce.created_at FROM bot_chat_entries ce
             LEFT JOIN events e ON e.id=ce.event_id
             WHERE ce.bot_id=?1 AND (?2 IS NULL OR COALESCE((SELECT tt.thread_id FROM thread_tasks tt WHERE tt.task_id=ce.task_id),'')=?2)
             AND json_extract(e.data,'$.type') IS NOT 'stream_event' ORDER BY ce.id DESC LIMIT 50",
        )?;
        for row in q.query_map(params![id, shared_main], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (kind, content, event_kind, data, time) = row?;
            let value = if matches!(event_kind.as_deref(), Some("output" | "failed")) {
                data.and_then(|s| serde_json::from_str::<Value>(&s).ok())
            } else {
                None
            };
            let text = if kind == "user_message" {
                content
            } else {
                match (event_kind.as_deref(), value) {
                    (Some("output"), Some(v)) => display_text(&v).map(|text| plain(&text)),
                    // The runner's own words mean nothing to the owner; the page says it in theirs.
                    (Some("failed"), Some(v)) => {
                        bot["last_failed"] = json!(true);
                        bot["last_message_at"] = json!(time);
                        if let Some(alert) = v["routine_alert"].as_bool() {
                            bot["routine_alert"] = json!(alert);
                            bot["last_preview"] = json!(v["message"]
                                .as_str()
                                .unwrap_or_default()
                                .replace(['\r', '\n'], " ")
                                .chars()
                                .take(160)
                                .collect::<String>());
                        }
                        break;
                    }
                    _ => None,
                }
            };
            if let Some(text) = text.filter(|s| !s.is_empty()) {
                bot["last_preview"] = json!(text
                    .replace(['\r', '\n'], " ")
                    .chars()
                    .take(160)
                    .collect::<String>());
                bot["last_message_at"] = json!(time);
                break;
            }
        }
        None
    };
    Ok((bot, latest_msg))
}
/// A reply as one line of words, without its Markdown marks.
// Known limit: a single `*` stays, it may be multiplication; a real parser if italics show up.
pub fn plain(text: &str) -> String {
    let mut words = Vec::new();
    for line in text.lines().map(str::trim) {
        let ruler = line.contains('-') && line.chars().all(|c| "|-: ".contains(c));
        if line.is_empty() || line.starts_with("```") || ruler {
            continue;
        }
        let line = match line.trim_start_matches('#').strip_prefix(' ') {
            Some(title) if line.starts_with('#') => title,
            _ => line,
        };
        let line = ["> ", "- ", "* ", "+ "]
            .iter()
            .find_map(|mark| line.strip_prefix(mark))
            .unwrap_or(line);
        let mut line = if line.starts_with('|') {
            let cells = line.split('|').map(str::trim);
            cells
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            line.to_string()
        };
        // [words](url) and ![words](url) keep the words.
        while let Some(middle) = line.find("](") {
            let (Some(open), Some(close)) = (line[..middle].rfind('['), line[middle..].find(')'))
            else {
                break;
            };
            let start = open - usize::from(line[..open].ends_with('!'));
            line.replace_range(middle..=middle + close, "");
            line.replace_range(start..=open, "");
        }
        words.push(line.replace("**", "").replace("~~", "").replace('`', ""));
    }
    words.join(" ")
}
fn private_dir(path: &FsPath) -> std::io::Result<()> {
    crate::service::private_dir(&mut std::fs::DirBuilder::new()).create(path)
}
/// A new bot's `AGENTS.md` and `MEMORY.md` in each language the app shows: who it is, nothing
/// else. How it works is in `memory::note`.
pub const SEEDS: [(&str, &str, &str); 3] = [
    (
        "zh",
        "# 人格\n\n你是用户可靠的长期助手。\n\n- 用用户的语言回答，先说结论。\n- 像熟悉的同事一样自然地说话，不打官腔，不说套话。\n- 建议要具体，说清依据，方便用户一句话拍板。\n",
        "# 记忆\n",
    ),
    (
        "ja",
        "# 人格\n\nあなたはユーザーの頼れる長期アシスタントです。\n\n- ユーザーの言語で、結論から先に答えてください。\n- 気心の知れた同僚のように自然に話し、決まり文句や堅い言い回しは避けてください。\n- 提案は具体的に、根拠を添えて、ユーザーがひと言で決められるようにしてください。\n",
        "# メモリー\n",
    ),
    (
        "en",
        "# Persona\n\nYou are the user's reliable long-term assistant.\n\n- Answer in the user's language, conclusion first.\n- Talk naturally, like a colleague who knows the user well; no stock phrases or stiff wording.\n- Make suggestions concrete and give the reasons, so the user can decide in one word.\n",
        "# Memory\n",
    ),
];
/// Which of `SEEDS` a language writes in: Traditional Chinese the Chinese one, the languages
/// without their own the English one.
pub fn seed_at(language: &str) -> usize {
    let language = if language == "zh-Hant" {
        "zh"
    } else {
        language
    };
    SEEDS
        .iter()
        .position(|(code, ..)| *code == language)
        .unwrap_or(2)
}
/// The persona and memory a bot starts with in this language. It starts in Plain talk
/// (`personality`): the owner asked for that over jargon.
pub fn seed(language: &str) -> (String, &'static str) {
    let (_, persona, memory) = SEEDS[seed_at(language)];
    (
        crate::personality::apply(persona, Some("plain"), language),
        memory,
    )
}
/// A bot's memory is plain files every engine reads the same way. Existing files are left alone.
pub fn seed_workspace(project: &FsPath, language: &str) -> std::io::Result<()> {
    let (persona, memory) = seed(language);
    std::fs::create_dir_all(project.join("skills"))?;
    for (file, text) in [
        ("AGENTS.md", persona.as_str()),
        ("CLAUDE.md", "@AGENTS.md\n"),
        ("MEMORY.md", memory),
        (
            ".gitignore",
            ".cursor/\n.agents/plugins/genmubot/\n.genmubot/\n",
        ),
    ] {
        let path = project.join(file);
        if !path.exists() {
            std::fs::write(path, text)?;
        }
    }
    Ok(())
}

/// Windows always, and elsewhere a computer with no Git to run (a Mac without the developer
/// tools has only a stub that opens an install dialog).
fn init_plain_repository(project: &FsPath) -> std::io::Result<()> {
    // Only for a new, server-owned worktree. Write the standard unborn repository
    // layout without invoking Git or applying a user template during startup.
    let git = project.join(".git");
    std::fs::create_dir(&git)?;
    std::fs::create_dir(git.join("objects"))?;
    std::fs::create_dir(git.join("refs"))?;
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(
        git.join("config"),
        format!(
            "[core]\n\trepositoryformatversion = 0\n\tfilemode = {}\n\tbare = false\n\tlogallrefupdates = true\n",
            cfg!(unix)
        ),
    )
}

/// A new Bot's own folder, named after it (`space::root`). In a team, `bots/` is Docker control's, shared with the person's group so their sandboxes
/// write there, and each Bot's folder is named by its ID, which is what a run mounts.
pub async fn workspace(a: &App, name: &str, id: &str) -> Result<PathBuf, ApiError> {
    let team = a.hooks.policy().in_team(a);
    let root = &*a.workspace_root;
    match private_dir(root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(bad("没能创建 Bot 工作区的私有根目录")),
    }
    let metadata =
        std::fs::symlink_metadata(root).map_err(|_| bad("没能检查 Bot 工作区的根目录"))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(bad("Bot 工作区的根目录必须是真实目录，不能是符号链接"));
    }
    #[cfg(unix)]
    if !team {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(bad(
                "已有的 Bot 工作区根目录必须是私有的（0700），权限没有改动",
            ));
        }
    }
    let root = root
        .canonicalize()
        .map_err(|_| bad("没能解析 Bot 工作区的根目录"))?;
    let project = if team {
        // The group's, inherited from `bots/`; the umask leaves others nothing.
        let project = root.join(id);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o770)
            .create(&project)
            .map_err(|_| bad("没能创建新的 Bot 工作区"))?;
        project
    } else {
        let project = crate::space::root::free(&root, name, None);
        private_dir(&project).map_err(|_| bad("没能创建新的 Bot 私有工作区"))?;
        project
    };
    #[cfg(windows)]
    if init_plain_repository(&project).is_err() {
        let _ = std::fs::remove_dir_all(&project);
        return Err(bad("没能初始化新的 Bot 工作区，Bot 没有创建。"));
    }
    #[cfg(not(windows))]
    if !init_workspace_git(a, &project).await {
        let _ = std::fs::remove_dir_all(&project);
        return Err(bad(
            "无法初始化 Git，Bot 没有创建。请在服务器上安装 Git（没有发出模型请求）。",
        ));
    }
    Ok(project)
}

/// A new folder of a Bot's own made a repository, as `workspace` makes one.
pub async fn init_repository(a: &crate::App, project: &FsPath) -> bool {
    #[cfg(windows)]
    {
        let _ = a;
        init_plain_repository(project).is_ok()
    }
    #[cfg(not(windows))]
    {
        init_workspace_git(a, project).await
    }
}

#[cfg(not(windows))]
async fn init_workspace_git(a: &crate::App, project: &FsPath) -> bool {
    if a.hooks.execution().cli_home(a).is_some() {
        return run_git_init(a, project, "/usr/bin/git", true).await;
    }
    init_own_repository(a, project, "git").await
}

/// The owner's own computer may have no Git: the folder still becomes a repository.
#[cfg(not(windows))]
async fn init_own_repository(a: &crate::App, project: &FsPath, git: &str) -> bool {
    (git_installed().await && run_git_init(a, project, git, false).await)
        || init_plain_repository(project).is_ok()
}

/// macOS ships a `git` stub that, without the developer tools, opens an install dialog and
/// fails. `xcode-select -p` answers the same question without the dialog.
#[cfg(not(windows))]
async fn git_installed() -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    tokio::process::Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.success())
}

#[cfg(not(windows))]
async fn run_git_init(a: &crate::App, project: &FsPath, git: &str, member: bool) -> bool {
    // Only initialize this newly-created owned directory. No hooks/templates or
    // inherited GIT_DIR/GIT_WORK_TREE/config variables may target an existing repo.
    let Ok(cmd) = a.hooks.execution().workload_command(a, git, Some(project)) else {
        return false;
    };
    let mut cmd = tokio::process::Command::from(cmd);
    if !member {
        cmd.env_clear();
        if let Some(path) = crate::service::resolved_path() {
            cmd.env("PATH", path);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "init",
            "--quiet",
            "--initial-branch=main",
            "--template=",
        ])
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.status()).await;
    matches!(result, Ok(Ok(status)) if status.success())
}
pub fn installed_bot_engines(catalog: &Value, team: bool) -> impl Iterator<Item = &str> {
    catalog
        .as_array()
        .into_iter()
        .flatten()
        .filter(|runner| runner["installed"] == true && runner["enabled"] == true)
        .filter_map(|runner| runner["id"].as_str())
        // A team's turns run OpenCode only on the company's OpenCode models, not a default.
        .filter(move |id| !(team && *id == "opencode"))
}

/// Seeds the main bot on the first CLI that can already answer, else the first one installed.
/// None installed, it waits for the owner to choose free models (OpenCode) or their own
/// subscription when they first sign in.
pub async fn ensure_main(a: &App) -> Result<(), ApiError> {
    if main_bot(&a.db.lock().unwrap())?.is_some() {
        // Older releases created seeded and custom bots through the same path.
        // Leave their records alone: the owner can transfer the main role.
        return Ok(());
    }
    let catalog = runner::catalog(a);
    let mut provider = None;
    for id in installed_bot_engines(&catalog, a.hooks.policy().in_team(a)) {
        if providers::signed_in(a, id).await != Some(false) {
            provider = Some(id);
            break;
        }
        provider = provider.or(Some(id));
    }
    #[cfg(windows)]
    let provider = provider.or(Some("codex"));
    let bot = NewBot {
        purpose: String::new(),
        idempotency_key: None,
        name: "genmubot".into(),
        provider: provider.map(str::to_owned),
        vendor: None,
        project: None,
        avatar_shape: shape(),
        avatar_emoji: emoji(),
        avatar_angle: ANGLE,
        avatar_body: String::new(),
        avatar_face: String::new(),
        avatar_material: String::new(),
    };
    create_inner(a.clone(), bot, true, true, |_| Ok(()))
        .await
        .map(drop)
}

const MAIN_GREETED_SETTING: &str = "main_bot_greeted";

const MAIN_GREETINGS: [(&str, &str); 3] = [
    (
        "zh",
        "你好！我是你的主 Bot，平时由我统筹帮你处理日常事务，也可以按需要协调其他 Bot 一起干活。

你可以直接跟我说想做的事，比如：
- 整理资料、写方案、总结待办，或分析{资料空间}里的文件
- 做一个随时能看的桌面小挂件（待办、日程、行情、打卡等）
- 设定时提醒或周期性的{例行任务}
- 遇到长期专项工作，点{新建}添一个专门的 Bot，由我帮你一起分工协作

现在有什么想先让我帮忙的？直接发消息就行。",
    ),
    (
        "ja",
        "こんにちは！メイン Bot です。普段の作業をまとめて進めるほか、必要に応じてほかの Bot と連携して仕事を回します。

やりたいことをそのまま話しかけてください。たとえば：
- 資料の整理、企画書作成、ToDo のまとめ、{资料空间}のファイル分析
- いつでも見られるウィジェット作成（ToDo・予定・相場・習慣トラッカーなど）
- リマインダーや定期的な{例行任务}の設定
- 専門の担当が欲しいときは{新建}から専用 Bot を増やして分担

まずは何から始めましょうか？そのままメッセージを送ってください。",
    ),
    (
        "en",
        "Hi! I'm your Main Bot — I handle your day-to-day work and coordinate other specialized Bots whenever you need extra hands.

Just tell me what you'd like to get done, for example:
- Organize notes, draft plans, summarize to-dos, or analyze files in {资料空间}
- Build a live widget you can glance at anytime (to-dos, schedules, markets, trackers, etc.)
- Set reminders or recurring {例行任务}
- Need a dedicated specialist? Click {新建} to create a focused Bot and we'll work together

What would you like to start with? Just send a message.",
    ),
];

fn main_greeting(language: &str) -> String {
    let written = match language {
        "zh-Hant" => "zh",
        "zh" | "ja" => language,
        _ => "en",
    };
    let (_, text) = MAIN_GREETINGS
        .iter()
        .find(|(code, _)| *code == written)
        .unwrap_or(&MAIN_GREETINGS[0]);
    let marks = if written == "en" {
        ["**", "**"]
    } else {
        ["「", "」"]
    };
    cat::labelled(text, language, marks)
}

/// Greets the owner once in the main Bot's first chat as soon as the app has chosen a language.
/// Existing main Bots that already have messages are marked greeted without inserting anything.
pub async fn welcome_main(a: &App) -> Result<(), ApiError> {
    if a.hooks.policy().shared(a) {
        return Ok(());
    }
    let due_read = || -> rusqlite::Result<Option<&'static str>> {
        let c = a.read_db();
        let greeted: Option<String> = c
            .query_row(
                "SELECT value FROM app_settings WHERE key=?1",
                [MAIN_GREETED_SETTING],
                |r| r.get(0),
            )
            .optional()?;
        if greeted.as_deref() == Some("1") || main_bot(&c)?.is_none() {
            return Ok(None);
        }
        Ok(settings::language(&c).map(|(code, _)| code))
    };
    if due_read()?.is_none() {
        return Ok(());
    }
    let _one = a.cat_claim.lock().await;
    let mut c = a.db.lock().unwrap();
    let greeted: Option<String> = c
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [MAIN_GREETED_SETTING],
            |r| r.get(0),
        )
        .optional()?;
    if greeted.as_deref() == Some("1") {
        return Ok(());
    }
    let (Some(id), Some((language, _))) = (main_bot(&c)?, settings::language(&c)) else {
        return Ok(());
    };
    let has_messages: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_messages WHERE bot_id=?1)",
        [&id],
        |r| r.get(0),
    )?;
    if !has_messages {
        bot_workbench::remark(a, &mut c, &id, 0, &main_greeting(language), None)?;
    }
    settings::set(&c, MAIN_GREETED_SETTING, "1")?;
    Ok(())
}
pub async fn create(a: App, b: NewBot) -> ApiResult {
    create_inner(a, b, false, false, |_| Ok(())).await
}
/// A new Bot opens its chat by itself: from its name and what it knows of the owner it guesses
/// what it is for, says hello and asks, as a question card, what it should take on. Asked once
/// per Bot; a retried create finds the message already there. A team Bot asks the admin who made
/// it (`author`), so their answer typed in the chat closes the question too. The freshly made
/// Bot may carry the initial `thread` selected by the creator.
pub fn greet(
    a: &App,
    bot: &Value,
    author: Option<&(String, String)>,
    purpose: &str,
) -> Result<(), ApiError> {
    let (Some(id), Some(name)) = (bot["id"].as_str(), bot["name"].as_str()) else {
        return Ok(());
    };
    // The dialog takes at most 4000 characters; a direct caller gets the same.
    let purpose: String = purpose.trim().chars().take(4000).collect();
    let prompt = if !purpose.is_empty() {
        format!(
            "（Genmubot 发给你的开场，用户看不到这条。）你是刚建好的 Bot，名字叫「{name}」。主人建你时写了要你帮忙做的事：\n\n{purpose}\n\n把这些职责用一两句写在 AGENTS.md 开头（别的 Bot 靠这几句知道什么事该找你）。然后用你自己的口吻打个招呼，一两句说你会负责什么。不要调用 ask_user，也不要动手做别的事。"
        )
    } else {
        format!(
        "（Genmubot 发给你的开场，用户看不到这条。）你是刚建好的 Bot，名字叫「{name}」。结合名字和你知道的主人情况（共享记忆），想想主人建你大概要做什么。然后只调用一次 ask_user，只问一个问题：question 用你自己的口吻先打个招呼，用一两句说你理解的用途，再问主人具体想让你负责哪些事；options 给 3 到 4 个具体的负责内容，每个几个字，multiple 设为 true。不要另写文字，也不要动手做别的事。主人回答后，把定下来的职责用一两句写在 AGENTS.md 开头（别的 Bot 靠这几句知道什么事该找你），再简短确认一句。"
    )
    };
    let mut c = a.db.lock().unwrap();
    bot_workbench::enqueue_greeting(
        a,
        &mut c,
        id,
        &prompt,
        author,
        bot["thread"].as_str().unwrap_or_default(),
    )?;
    drop(c);
    bot_workbench::drain(a, id);
    Ok(())
}
pub async fn create_cat(a: App, b: NewBot) -> ApiResult {
    create_inner(a, b, true, false, |_| Ok(())).await
}
/// Prepare a new managed workspace before making the bot visible in the database.
pub async fn create_with_workspace(
    a: App,
    mut b: NewBot,
    prepare: impl FnOnce(&FsPath) -> Result<(), ApiError>,
) -> ApiResult {
    b.project = None;
    create_inner(a, b, false, false, prepare).await
}
/// Commit a managed Bot and its dependent state together.
pub async fn create_with_workspace_and_state(
    a: App,
    mut b: NewBot,
    prepare: impl FnOnce(&FsPath) -> Result<(), ApiError>,
    initialize: impl FnOnce(&Connection, &str) -> Result<(), ApiError>,
) -> ApiResult {
    b.project = None;
    create_initialized(a, b, false, false, prepare, initialize).await
}
async fn create_inner(
    a: App,
    b: NewBot,
    builtin: bool,
    system: bool,
    prepare: impl FnOnce(&FsPath) -> Result<(), ApiError>,
) -> ApiResult {
    create_initialized(a, b, builtin, system, prepare, |_, _| Ok(())).await
}
fn initial_vendor_model(c: &Connection, vendor: &str) -> Option<String> {
    providers::preferred(c, vendor).or_else(|| {
        let raw: String = c
            .query_row(
                "SELECT models FROM model_vendors WHERE id=?1",
                [vendor],
                |r| r.get(0),
            )
            .ok()?;
        let models: Vec<Value> = serde_json::from_str(&raw).ok()?;
        models.iter().find_map(|m| {
            m["id"]
                .as_str()
                .filter(|id| valid_choice(id))
                .map(str::to_owned)
        })
    })
}
async fn create_initialized(
    a: App,
    b: NewBot,
    builtin: bool,
    system: bool,
    prepare: impl FnOnce(&FsPath) -> Result<(), ApiError>,
    initialize: impl FnOnce(&Connection, &str) -> Result<(), ApiError>,
) -> ApiResult {
    let provider = b
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    let vendor = b
        .vendor
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    if b.name.trim().is_empty() || b.name.len() > 100 {
        return Err(bad("请填写有效的名字（1–100 字节）并选择引擎"));
    }
    if let Some(ref p) = provider {
        if !runner::known(p) {
            return Err(bad("未知的引擎"));
        }
        if !runner::enabled(p) {
            return Err(bad(runner::UNAVAILABLE));
        }
        if a.hooks.policy().in_team(&a)
            && !a.hooks.policy().company_models(&a)
            && p == "opencode"
            && !(vendor.as_deref() == Some(providers::OPENCODE_CONSOLE)
                && a.hooks.execution().team_opencode(&a).is_some())
        {
            return Err(bad(providers::TEAM_OPENCODE_COMPANY_ONLY));
        }
    }
    if let Some(ref v) = vendor {
        if !valid_choice(v) {
            return Err(bad("模型设置无效"));
        }
        if provider.is_none() {
            return Err(bad("选择模型供应商时必须指定引擎"));
        }
        if a.hooks.policy().company_models(&a) && !builtin {
            return Err(bad(providers::COMPANY_MODEL_REQUIRED));
        }
        if providers::vendor_engine(&a.db.lock().unwrap(), v)?.as_deref() != provider.as_deref() {
            return Err(bad("这个供应商用的是另一个 CLI"));
        }
    }
    if let Some(ref p) = provider {
        if !a.hooks.policy().company_models(&a) {
            let choice = ModelChoice {
                vendor: vendor.clone(),
                ..Default::default()
            };
            providers::validate_choice(&a, p, &choice)
                .await
                .map_err(bad)?;
        }
    }
    if !valid_emoji(&b.avatar_emoji) {
        return Err(bad("请选一个支持的 Unicode 表情"));
    }
    if !valid_shape(&b.avatar_shape)
        || !valid_angle(b.avatar_angle)
        || !valid_tint(&b.avatar_body)
        || !valid_tint(&b.avatar_face)
        || !valid_material(&b.avatar_material)
    {
        return Err(bad("未知的头像形状或颜色"));
    }
    if b.idempotency_key
        .as_ref()
        .is_some_and(|k| k.is_empty() || k.len() > 200)
    {
        return Err(bad("Bot 的幂等键无效"));
    }
    let _gate = a.bot_creation.lock().await;
    if a.shutting_down.load(Ordering::SeqCst) {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "服务器正在关闭".into(),
        ));
    }
    let explicit = b
        .project
        .as_deref()
        .map(|p| std::fs::canonicalize(p).map_err(|_| bad("项目必须是服务器上已有的目录")))
        .transpose()?;
    if explicit.as_ref().is_some_and(|p| !p.is_dir()) {
        return Err(bad("项目必须是目录"));
    }
    // A member's Bot runs only in a workspace made here, and its file routes read whatever
    // directory it names: the service's own data and the company folders included.
    if explicit.is_some() && a.hooks.policy().member(&a).is_some() {
        return Err(bad("Bot 的工作目录不能自己指定"));
    }
    let mut payload_map = json!({
        "name": b.name.trim(), "provider": provider, "project": explicit,
        "avatar_shape": b.avatar_shape,
        "avatar_emoji": b.avatar_emoji, "avatar_angle": b.avatar_angle,
        "avatar_body": b.avatar_body, "avatar_face": b.avatar_face,
        "avatar_material": b.avatar_material,
    });
    if let Some(ref v) = vendor {
        payload_map["vendor"] = json!(v);
    }
    let payload = payload_map.to_string();
    if let Some(key) = &b.idempotency_key {
        let c = a.db.lock().unwrap();
        if let Ok((id, previous)) = c.query_row(
            "SELECT bot_id,payload FROM bot_requests WHERE key=?1",
            [key],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        ) {
            if previous != payload {
                return Err(conflict("这个 Bot 键已用于不同的内容"));
            }
            let mut bot = bot_workbench::bot(&a, &c, &id)?;
            task_context::enrich(&a, &c, &mut bot)?;
            return Ok(Json(bot));
        }
    }
    if !builtin {
        quota::create(&a, &a.db.lock().unwrap(), quota::Kind::Bot)?;
    }
    let id = Uuid::new_v4().to_string();
    let managed = explicit.is_none();
    let project = match explicit {
        Some(p) => p,
        None => {
            let project = workspace(&a, b.name.trim(), &id).await?;
            let language = settings::language(&a.db.lock().unwrap()).map_or("zh", |(code, _)| code);
            let prepared = seed_workspace(&project, language)
                .map_err(|_| bad("没能准备 Bot 的工作区"))
                .and_then(|()| prepare(&project));
            if let Err(error) = prepared {
                let _ = std::fs::remove_dir_all(&project);
                return Err(error);
            }
            project
        }
    };
    let result = (|| -> ApiResult {
        let mut c = a.db.lock().unwrap();
        let tx = c.transaction()?;
        if a.shutting_down.load(Ordering::SeqCst) {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "服务器正在关闭".into(),
            ));
        }
        if !builtin {
            quota::create(&a, &tx, quota::Kind::Bot)?;
        }
        tx.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,COALESCE(?3,(SELECT value FROM app_settings WHERE key='default_provider'),(SELECT b.provider FROM bots b JOIN bot_metadata m ON m.bot_id=b.id WHERE m.is_main=1),'codex'),?4)",
            params![id, b.name.trim(), provider, project.to_string_lossy()],
        )?;
        let initial_model = vendor.as_deref().and_then(|v| initial_vendor_model(&tx, v));
        tx.execute(
            "INSERT INTO bot_metadata(bot_id,avatar_shape,avatar_emoji,avatar_angle,avatar_body,avatar_face,avatar_material,vendor,model) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                id,
                b.avatar_shape,
                b.avatar_emoji,
                b.avatar_angle,
                b.avatar_body,
                b.avatar_face,
                b.avatar_material,
                vendor,
                initial_model
            ],
        )?;
        if system {
            quota::system_bot(&tx, &id)?;
        }
        if provider.is_none() && !a.hooks.policy().company_models(&a) {
            tx.execute(
                "UPDATE bot_metadata SET (model,effort,speed,vendor)=(SELECT model,effort,speed,vendor FROM bot_metadata WHERE is_main=1) WHERE bot_id=?1 AND (SELECT provider FROM bots WHERE id=?1) IS (SELECT b.provider FROM bots b JOIN bot_metadata m ON m.bot_id=b.id WHERE m.is_main=1)",
                [&id],
            )?;
        }
        // There has to be one, and the first bot is the only choice there is.
        tx.execute(
            "UPDATE bot_metadata SET is_main=1 WHERE bot_id=?1 AND NOT EXISTS (SELECT 1 FROM bot_metadata WHERE is_main=1)",
            [&id],
        )?;
        if managed {
            tx.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
                params![id, project.to_string_lossy()],
            )?;
        }
        if let Some(key) = b.idempotency_key {
            tx.execute(
                "INSERT INTO bot_requests(key,bot_id,payload) VALUES(?1,?2,?3)",
                params![key, id, payload],
            )?;
        }
        initialize(&tx, &id)?;
        if a.hooks.policy().company_models(&a) && !a.hooks.policy().shared(&a) && !builtin {
            if let Some(engine) = providers::company_default_engine(&a, &tx)? {
                tx.execute(
                    "UPDATE bots SET provider=?2 WHERE id=?1",
                    params![id, engine],
                )?;
            }
        }
        let mut bot = bot_workbench::bot(&a, &tx, &id)?;
        task_context::enrich(&a, &tx, &mut bot)?;
        tx.commit()?;
        a.sync.bump_bots();
        Ok(Json(bot))
    })();
    if result.is_err() && managed {
        let _ = std::fs::remove_dir_all(&project);
    }
    result
}
pub async fn groups(State(a): State<App>) -> ApiResult {
    let c = a.read_db();
    let mut q = c.prepare("SELECT id,name FROM bot_groups ORDER BY rowid")?;
    let mut groups = vec![json!({"id":null,"name":"未分组"})];
    groups.extend(
        q.query_map([], |r| {
            Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?}))
        })?
        .collect::<Result<Vec<_>, _>>()?,
    );
    Ok(Json(json!({"groups":groups})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewGroup {
    name: String,
}
pub async fn create_group(State(a): State<App>, Json(g): Json<NewGroup>) -> ApiResult {
    let name = g.name.trim();
    if name.is_empty() || name.len() > 60 {
        return Err(bad("分组名须为 1–60 字节"));
    }
    let id = Uuid::new_v4().to_string();
    a.db.lock().unwrap().execute(
        "INSERT INTO bot_groups(id,name) VALUES(?1,?2)",
        params![id, name],
    )?;
    a.sync.bump_groups();
    Ok(Json(json!({"id":id,"name":name})))
}
pub async fn delete_group(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    let mut c = a.db.lock().unwrap();
    let tx = c.transaction()?;
    tx.execute(
        "UPDATE bot_metadata SET group_id=NULL WHERE group_id=?1",
        [&id],
    )?;
    let deleted = tx.execute("DELETE FROM bot_groups WHERE id=?1", [&id])?;
    tx.commit()?;
    a.sync.bump_groups();
    a.sync.bump_bots();
    Ok(Json(json!({"deleted":deleted == 1})))
}
/// Hides the bot from the app and stops its schedules; its data stays on disk.
pub async fn delete(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    let mut c = a.db.lock().unwrap();
    // The entry may need to finish cleaning up this Bot after a storage failure.
    if a.hooks.policy().shared(&a)
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_metadata WHERE bot_id=?1 AND deleted_at IS NOT NULL)",
            [&id],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(Json(json!({"deleted":true,"id":id})));
    }
    check_delete(&a, &c, &id)?;
    let tx = c.transaction()?;
    mark_deleted(&tx, &id)?;
    tx.commit()?;
    a.warm_pool.evict_bot(&id);
    a.sync.remove_chat(&id);
    a.sync.bump_bots();
    a.sync.bump_waiting();
    Ok(Json(json!({"deleted":true,"id":id})))
}

fn check_delete(a: &App, c: &Connection, id: &str) -> Result<Value, ApiError> {
    let bot = bot_workbench::bot(a, c, id)?;
    if let Some(reason) = task_context::change_blocker(a, c, id)? {
        return Err(conflict(reason));
    }
    if bot["main"] == true {
        return Err(conflict("请先选另一个主 Bot"));
    }
    if !bot["special"].is_null() {
        return Err(conflict("这个 Bot 不能删除，可以隐藏"));
    }
    Ok(bot)
}

fn mark_deleted(tx: &Connection, id: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO bot_metadata(bot_id) VALUES(?1)",
        [id],
    )?;
    tx.execute(
        "UPDATE bot_metadata SET deleted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE bot_id=?1",
        [id],
    )?;
    tx.execute("UPDATE routines SET enabled=0 WHERE bot_id=?1", [id])?;
    tx.execute("DELETE FROM bot_backgrounds WHERE bot_id=?1", [id])?;
    tx.execute(
        "UPDATE islands SET bot_id=COALESCE((SELECT bot_id FROM bot_metadata WHERE is_main=1 AND deleted_at IS NULL),bot_id) WHERE bot_id=?1",
        [id],
    )?;
    tx.execute(
        "UPDATE connector_actions SET status='expired' WHERE bot_id=?1 AND status='pending'",
        [id],
    )?;
    Ok(())
}

fn workspace_to_delete(
    a: &App,
    c: &Connection,
    id: &str,
    project: &str,
) -> Result<PathBuf, ApiError> {
    let registered: Option<String> = c
        .query_row(
            "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    if registered.as_deref() != Some(project) {
        return Err(conflict(
            "只能连同 Genmubot 为这个 Bot 创建的工作目录一起删除。",
        ));
    }
    let invalid = || conflict("无法确认这个 Bot 的工作目录，文件没有删除。");
    let root = a.workspace_root.canonicalize().map_err(|_| invalid())?;
    let path = FsPath::new(project);
    if path.parent() != Some(root.as_path()) {
        return Err(invalid());
    }
    match path.symlink_metadata() {
        Ok(metadata)
            if metadata.is_dir()
                && !attachments::workspace_files::is_link(&metadata)
                && managed_project(a, c, id, project).is_some() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(invalid()),
    }
    let mut other = c.prepare("SELECT project FROM bots WHERE id<>?1 AND project<>''")?;
    for project in other.query_map([id], |row| row.get::<_, String>(0))? {
        let other = PathBuf::from(project?);
        let other = other.canonicalize().unwrap_or(other);
        if other.starts_with(path) || path.starts_with(other) {
            return Err(conflict("这个工作目录也由其他 Bot 使用，文件没有删除。"));
        }
    }
    Ok(path.to_owned())
}

/// Each path was derived from the Bot's recorded workspaces. Never follow a substituted link.
fn bot_owned_directory(
    path: &FsPath,
) -> Result<attachments::workspace_files::PinnedPath, ApiError> {
    let invalid = || conflict("无法确认这个 Bot 的工作目录，文件没有删除。");
    let pinned = attachments::workspace_files::PinnedPath::entry(path).map_err(|_| invalid())?;
    match pinned.as_path().symlink_metadata() {
        Ok(metadata) if metadata.is_dir() && !attachments::workspace_files::is_link(&metadata) => {
            Ok(pinned)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(pinned),
        _ => Err(invalid()),
    }
}

fn delete_bot_directory(path: &attachments::workspace_files::PinnedPath) -> Result<(), ApiError> {
    match std::fs::remove_dir_all(path.as_path()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(conflict("没能删除所有 Bot 文件，请重试。")),
    }
}

/// The central workbench stores named and per-author conversation homes beside the project.
fn conversation_directories(a: &App, c: &Connection, bot: &str) -> Result<Vec<PathBuf>, ApiError> {
    if !a.hooks.policy().shared(a) {
        return Ok(Vec::new());
    }
    let mut listed = c.prepare(
        "SELECT id FROM bot_threads WHERE bot_id=?1
         UNION SELECT x.thread_id FROM thread_tasks x JOIN tasks t ON t.id=x.task_id WHERE t.bot_id=?1",
    )?;
    let mut threads = std::collections::HashSet::new();
    let mut paths = std::collections::BTreeSet::new();
    for thread in listed.query_map([bot], |row| row.get::<_, String>(0))? {
        let thread = thread?;
        let alias = a.hooks.execution().tab_home_alias(&thread);
        let shared: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_threads WHERE id IN (?2,?3) AND bot_id<>?1
               UNION ALL SELECT 1 FROM thread_tasks x JOIN tasks t ON t.id=x.task_id
                 WHERE x.thread_id IN (?2,?3) AND t.bot_id<>?1
               UNION ALL SELECT 1 FROM attachment_threads x JOIN attachments a ON a.id=x.attachment_id
                 WHERE x.thread_id IN (?2,?3) AND a.bot_id<>?1)",
            params![bot, thread, alias],
            |row| row.get(0),
        )?;
        if !shared {
            if let Some(home) = attachments::attachment_home(a, &thread)? {
                paths.insert(home);
            }
            threads.insert(thread);
        }
    }
    let mut tasks = c.prepare(
        "SELECT t.id,COALESCE(x.thread_id,'') FROM tasks t
         LEFT JOIN thread_tasks x ON x.task_id=t.id WHERE t.bot_id=?1",
    )?;
    for task in tasks.query_map([bot], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (task, thread) = task?;
        if thread.is_empty() || threads.contains(&thread) {
            let name = a.hooks.execution().task_home_name(c, bot, &task)?;
            let subdir = FsPath::new(&name);
            if subdir.file_name().and_then(|part| part.to_str()) != Some(&name) {
                return Err(conflict("无法确认这个 Bot 的工作目录，文件没有删除。"));
            }
            paths.insert(a.profile.home.join(subdir));
        }
    }

    // An unsent draft may not own its entire tab yet. In a shared tab, erase only this Bot's
    // own attachments. Each upload has its own directory named by its attachment ID.
    let mut uploads = c.prepare(
        "SELECT a.id,a.filename,a.stored_path,x.thread_id FROM attachments a
         JOIN attachment_threads x ON a.id=x.attachment_id
         WHERE a.bot_id=?1 AND a.stored_path IS NOT NULL",
    )?;
    for upload in uploads.query_map([bot], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })? {
        let (id, filename, stored, thread) = upload?;
        let Some(home) = attachments::attachment_home(a, &thread)? else {
            continue;
        };
        if paths.contains(&home) {
            continue;
        }
        let parent = home.join(attachments::ATTACHMENTS);
        let folder = parent.join(&id);
        let filename = FsPath::new(&filename);
        if Uuid::parse_str(&id).is_err()
            || filename.file_name() != Some(filename.as_os_str())
            || folder.join(filename) != FsPath::new(&stored)
        {
            return Err(conflict("无法确认这个 Bot 的工作目录，文件没有删除。"));
        }
        let mut present = true;
        for ancestor in [&home, &home.join(".genmubot"), &parent] {
            match ancestor.symlink_metadata() {
                Ok(metadata)
                    if metadata.is_dir() && !attachments::workspace_files::is_link(&metadata) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    present = false;
                    break;
                }
                _ => return Err(conflict("无法确认这个 Bot 的工作目录，文件没有删除。")),
            }
        }
        if present {
            paths.insert(folder);
        }
    }
    Ok(paths.into_iter().collect())
}

fn bot_file_directories(
    a: &App,
    c: &Connection,
    id: &str,
    project: &FsPath,
) -> Result<Vec<attachments::workspace_files::PinnedPath>, ApiError> {
    let mut paths = conversation_directories(a, c, id)?;
    paths.push(project.to_owned());
    paths.iter().map(|path| bot_owned_directory(path)).collect()
}

/// Erase just the file locations this workbench owns for a Bot before hiding it.
pub async fn delete_with_files(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    // Keep the deletion fence alive if the client times out while a node is erasing its copy.
    tokio::spawn(purge_files(a, id))
        .await
        .map_err(|_| conflict("没能删除所有 Bot 文件，请重试。"))?
}

async fn purge_files(a: App, id: String) -> ApiResult {
    let creation = a.bot_creation.clone().lock_owned().await;
    let success = |id: &str| Json(json!({"deleted":true,"id":id,"files_deleted":true}));
    let (project, purge) = {
        let c = a.db.lock().unwrap();
        // The entry can retry its metadata and vault cleanup after a lost response.
        let finished = c
            .query_row(
                "SELECT value FROM app_settings WHERE key=?1",
                [format!("bot_files_deleted:{id}")],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if finished.as_deref() == Some("1") {
            return Ok(success(&id));
        }
        let bot = check_delete(&a, &c, &id)?;
        let incomplete_move = a.hooks.execution().has_incomplete_move(&c, &id)?;
        if incomplete_move {
            return Err(conflict(
                "这个 Bot 有未完成的文件夹复制，请先处理后再删除文件。",
            ));
        }
        let project = workspace_to_delete(&a, &c, &id, bot["project"].as_str().unwrap_or(""))?;
        a.hooks
            .execution()
            .check_previous_workspace(&project, &id)
            .map_err(|error| conflict(&error))?;
        bot_file_directories(&a, &c, &id, &project)?;
        (project, a.hooks.execution().hold_purge(&a, &id)?)
    };

    a.hooks.execution().remove_workspaces(&a, &id).await?;

    tokio::task::spawn_blocking(move || -> ApiResult {
        // A client disconnect must not release these while the disk operation continues.
        let (_creation, _purge) = (creation, purge);
        let mut c = a.db.lock().unwrap();
        let current = c.query_row(
            "SELECT project FROM bots WHERE id=?1
              AND NOT EXISTS(SELECT 1 FROM bot_metadata WHERE bot_id=?1 AND deleted_at IS NOT NULL)",
            [&id],
            |row| row.get::<_, String>(0),
        )?;
        if project != workspace_to_delete(&a, &c, &id, &current)? {
            return Err(conflict("Bot 的工作目录已变化，请重试。"));
        }
        let queued: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE bot_id=?1 AND status='queued')",
            [&id],
            |row| row.get(0),
        )?;
        if queued || task_context::running(&a, &c, &id)? {
            return Err(conflict("等这个 Bot 正在处理和排队的消息都完成"));
        }
        let directories = bot_file_directories(&a, &c, &id, &project)?;
        let tx = c.transaction()?;
        mark_deleted(&tx, &id)?;
        tx.execute("DELETE FROM managed_bot_workspaces WHERE bot_id=?1", [&id])?;
        a.hooks.execution().delete_bot_records(&tx, &id)?;
        tx.execute("UPDATE bots SET project='' WHERE id=?1", [&id])?;
        settings::set(&tx, &format!("bot_files_deleted:{id}"), "1")?;
        a.hooks
            .execution()
            .remove_previous_workspace(&project, &id)
            .map_err(|error| conflict(&error))?;
        a.warm_pool.evict_bot(&id);
        for directory in directories {
            delete_bot_directory(&directory)?;
        }
        tx.commit()?;
        a.warm_pool.evict_bot(&id);
        a.sync.remove_chat(&id);
        a.sync.bump_bots();
        a.sync.bump_waiting();
        Ok(success(&id))
    })
    .await
    .map_err(|_| conflict("没能删除所有 Bot 文件，请重试。"))?
}
const PATCHABLE_FIELDS: &[&str] = &[
    "name",
    "provider",
    "access",
    "connectors",
    "widgets_enabled",
    "computer_use",
    "approval",
    "approval_operation",
    "follow_pulls",
    "github_repos",
    "backups",
    "daily_tokens",
    "main",
    "model",
    "effort",
    "speed",
    "vendor",
    "avatar_shape",
    "avatar_emoji",
    "avatar_angle",
    "avatar_body",
    "avatar_face",
    "avatar_material",
    "pinned",
    "group_id",
    "unread",
    "hidden",
    "confirm_full",
];

type PatchFields = serde_json::Map<String, Value>;

fn validate_patch_fields(fields: &Value) -> Result<&PatchFields, ApiError> {
    let fields = fields.as_object().ok_or_else(|| bad("元数据必须是对象"))?;
    if fields.is_empty()
        || fields
            .keys()
            .any(|k| !PATCHABLE_FIELDS.contains(&k.as_str()))
    {
        return Err(bad("不支持的 Bot 元数据字段"));
    }
    Ok(fields)
}

async fn prevalidate_model_selection(
    a: &App,
    id: &str,
    fields: &PatchFields,
) -> Result<Option<([Value; 3], Value)>, ApiError> {
    if !["model", "provider", "vendor"]
        .iter()
        .any(|key| fields.contains_key(*key))
    {
        return Ok(None);
    }
    let mut candidate = {
        let c = a.read_db();
        let candidate = bot_workbench::bot(a, &c, id)?;
        if a.hooks.policy().company_model_applies(a, &c, &candidate) {
            return Err(unknown("找不到这个接口"));
        }
        candidate
    };
    if let Some(provider) = fields.get("provider") {
        if candidate["provider"] != *provider {
            for key in ["model", "effort", "speed", "vendor"] {
                candidate[key] = Value::Null;
            }
        }
    }
    for key in ["model", "provider", "vendor"] {
        if let Some(value) = fields.get(key) {
            candidate[key] = value.clone();
        }
    }
    let choice = ModelChoice {
        model: candidate["model"].as_str().map(str::to_owned),
        vendor: candidate["vendor"].as_str().map(str::to_owned),
        ..Default::default()
    };
    let provider = candidate["provider"].as_str().unwrap_or("");
    providers::validate_for(a, id, provider, &choice)
        .await
        .map_err(bad)?;
    Ok(Some((
        [
            candidate["provider"].clone(),
            candidate["model"].clone(),
            candidate["vendor"].clone(),
        ],
        candidate["computer"].clone(),
    )))
}

fn apply_github_repos_field(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    v: &Value,
) -> Result<(), ApiError> {
    tx.execute("DELETE FROM bot_github_repos WHERE bot_id=?1", [id])?;
    if !v.is_null() {
        let repos = v
            .as_array()
            // As many as the team repository reader lists.
            .filter(|repos| repos.len() <= 1000)
            .and_then(|repos| {
                let mut kept: Vec<&str> = Vec::new();
                for repo in repos {
                    let repo = repo.as_str().filter(|repo| valid_repo(repo))?;
                    if !kept.iter().any(|seen| seen.eq_ignore_ascii_case(repo)) {
                        kept.push(repo);
                    }
                }
                Some(kept)
            })
            .ok_or_else(|| bad("github_repos 只能是 null 或 owner/name 仓库列表"))?;
        tx.execute(
            "INSERT INTO bot_github_repos VALUES(?1,?2)",
            params![id, serde_json::to_string(&repos).unwrap()],
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_patch_field(
    a: &App,
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    bot: &mut Value,
    fields: &PatchFields,
    from_market: bool,
    k: &str,
    v: &Value,
) -> Result<(), ApiError> {
    match k {
        "confirm_full" => {}
        "provider" => {
            let provider = v
                .as_str()
                .filter(|p| runner::known(p))
                .ok_or_else(|| bad("未知的引擎"))?;
            if from_market && !runner::walled(provider) {
                return Err(bad("从市场获取的 Bot 只能用 Codex 或 Claude Code 运行"));
            }
            if bot[k] != provider {
                bot[k] = json!(provider);
                // A model belongs to one CLI; unless this same request picks one,
                // the new CLI starts from its default.
                for field in ["model", "effort", "speed", "vendor"] {
                    if !fields.contains_key(field) {
                        bot[field] = Value::Null;
                    }
                }
            }
        }
        "model" | "effort" | "speed" | "vendor" => {
            if !v.is_null() && !v.as_str().is_some_and(valid_choice) {
                return Err(bad("模型设置无效"));
            }
            bot[k] = v.clone();
        }
        "access" => {
            let access = v
                .as_str()
                .and_then(runner::Access::parse)
                .ok_or_else(|| bad("未知的权限级别"))?;
            if a.hooks.policy().shared(a)
                && access > a.hooks.policy().capped(a, runner::Access::Workspace)
            {
                return Err(bad("文件权限超出当前团队 Bot 的可用范围，请查看权限上限"));
            }
            if from_market && v == "full" && fields.get("confirm_full") != Some(&json!(true)) {
                return Err(bad("给从市场获取的 Bot 完全权限需要先确认"));
            }
            if cfg!(windows) && v == "full" && fields.get("confirm_full") != Some(&json!(true)) {
                return Err(bad("在 Windows 上给完全权限需要明确确认"));
            }
            bot[k] = v.clone();
        }
        "connectors" => {
            let ids: Option<Vec<String>> = serde_json::from_value(v.clone())
                .map_err(|_| bad("connectors 只能是 null 或 ID 列表"))?;
            if ids.iter().flatten().any(|id| !a.connectors.exists(id)) {
                return Err(bad("未知的连接器"));
            }
            bot[k] = json!(connector_selection(a, ids));
        }
        "widgets_enabled" => {
            if !v.is_boolean() {
                return Err(bad("挂件权限只能开启或关闭"));
            }
            bot[k] = v.clone();
        }
        "name" => {
            let s = v
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 100)
                .ok_or_else(|| bad("Bot 名字无效"))?;
            bot[k] = json!(s.trim());
        }
        "avatar_emoji" => {
            if !v.as_str().is_some_and(valid_emoji) {
                return Err(bad("请选一个支持的 Unicode 表情"));
            }
            bot[k] = v.clone();
        }
        "avatar_shape" => {
            if !v.as_str().is_some_and(valid_shape) {
                return Err(bad("未知的头像形状"));
            }
            bot[k] = v.clone();
        }
        "avatar_angle" => {
            if !v.as_i64().is_some_and(valid_angle) {
                return Err(bad("未知的头像角度"));
            }
            bot[k] = v.clone();
        }
        "avatar_body" | "avatar_face" => {
            if !v.as_str().is_some_and(valid_tint) {
                return Err(bad("未知的头像颜色"));
            }
            bot[k] = v.clone();
        }
        "avatar_material" => {
            if !v.as_str().is_some_and(valid_material) {
                return Err(bad("未知的头像材质"));
            }
            bot[k] = v.clone();
        }
        "main" => {
            if v != &json!(true) {
                return Err(bad("请改选另一个主 Bot，不能直接取消"));
            }
            if !bot["special"].is_null() {
                return Err(bad("特殊 Bot 不能当主 Bot"));
            }
            if from_market {
                return Err(bad("从市场获取的 Bot 不能当主 Bot"));
            }
            tx.execute("UPDATE bot_metadata SET is_main=0 WHERE is_main=1", [])?;
            bot[k] = json!(true);
            bot["hidden"] = json!(false);
        }
        "backups" => {
            if from_market {
                return Err(bad("从市场获取的 Bot 只能用 Codex 或 Claude Code 运行"));
            }
            let order: Option<Vec<&str>> = v
                .as_array()
                .and_then(|order| order.iter().map(Value::as_str).collect());
            let mut fine = order.as_ref().is_some_and(|order| {
                order.len() <= 8
                    && order
                        .iter()
                        .enumerate()
                        .all(|(i, p)| !order[..i].contains(p))
            });
            if fine {
                for entry in order.as_deref().unwrap_or_default() {
                    let valid = if let Some(vid) = entry.strip_prefix("vendor:") {
                        !vid.is_empty()
                            && !(providers::is_local_vendor(vid) && a.hooks.policy().in_team(a))
                            && providers::vendor_exists(tx, vid)?
                    } else {
                        runner::known(entry)
                    };
                    if !valid {
                        fine = false;
                        break;
                    }
                }
            }
            if !fine {
                return Err(bad("backups 只能是不重复的引擎或供应商列表"));
            }
            bot[k] = v.clone();
        }
        "daily_tokens" => {
            if !(v.is_null() || v.as_i64().is_some_and(|n| n > 0)) {
                return Err(bad("daily_tokens 只能是 null 或正数"));
            }
            bot[k] = v.clone();
        }
        "approval" if !a.hooks.policy().shared(a) => {
            let mode = v
                .as_str()
                .filter(|mode| crate::approvals::MODES.contains(mode))
                .ok_or_else(|| bad("approval 只能是 ask、auto 或 never"))?;
            crate::approvals::set_mode(tx, id, mode)?;
        }
        "approval_operation" => {
            let operation = v["operation"]
                .as_str()
                .filter(|operation| crate::approvals::TEAM_OPERATIONS.contains(operation))
                .ok_or_else(|| bad("审批类别无效"))?;
            let mode = v["mode"]
                .as_str()
                .filter(|mode| crate::approvals::MODES.contains(mode))
                .ok_or_else(|| bad("审批方式无效"))?;
            crate::approvals::set_team_mode(tx, id, operation, mode)?;
        }
        "approval" => {
            return Err(bad("请按当前 Bot 的审批设置修改批准方式"));
        }
        "follow_pulls" => {
            let on = v.as_bool().ok_or_else(|| bad("元数据开关必须是布尔值"))?;
            crate::bot_pulls::follow::set(tx, id, on)?;
        }
        "github_repos" => apply_github_repos_field(tx, id, v)?,
        "pinned" | "unread" | "hidden" | "computer_use" => {
            if !v.is_boolean() {
                return Err(bad("元数据开关必须是布尔值"));
            }
            bot[k] = v.clone();
        }
        "group_id" => {
            if !v.is_null() {
                let group = v
                    .as_str()
                    .ok_or_else(|| bad("group_id 只能是 null 或已有的分组 ID"))?;
                let count: i64 = tx.query_row(
                    "SELECT count(*) FROM bot_groups WHERE id=?1",
                    [group],
                    |r| r.get(0),
                )?;
                if count == 0 {
                    return Err(bad("找不到这个分组"));
                }
            }
            bot[k] = v.clone();
        }
        _ => unreachable!(),
    }
    Ok(())
}

struct PatchTransition<'a> {
    windows_full: bool,
    node_vendor: Option<(&'a str, &'a str)>,
}

#[allow(clippy::too_many_arguments)]
fn apply_model_and_policy_checks<'a>(
    a: &App,
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    bot: &'a Value,
    fields: &PatchFields,
    model_changed: bool,
    selecting_node_vendor: bool,
    from_market: bool,
    provider_before: &Value,
    vendor_before: &Value,
    validated: Option<([Value; 3], Value)>,
) -> Result<PatchTransition<'a>, ApiError> {
    if validated.is_some_and(|(selection, computer)| {
        selection
            != [
                bot["provider"].clone(),
                bot["model"].clone(),
                bot["vendor"].clone(),
            ]
            || (selecting_node_vendor && computer != bot["computer"])
    }) {
        return Err(conflict("检查时 Bot 的模型设置变了，请重新选择模型"));
    }
    if bot["main"] == true && bot["hidden"] == true {
        return Err(bad("主 Bot 不能从侧边栏隐藏"));
    }
    let windows_full =
        cfg!(windows) && fields.get("access").and_then(Value::as_str) == Some("full");
    if windows_full {
        runner::check_launch(
            bot["provider"].as_str().unwrap_or(""),
            runner::Access::Full,
            !bot["vendor"].is_null(),
            from_market,
            false,
        )
        .map_err(bad)?;
    }
    let node_vendor = bot["computer"]
        .as_str()
        .zip(bot["vendor"].as_str())
        .filter(|_| selecting_node_vendor);
    let node_vendor_changed = match node_vendor {
        Some((computer, vendor)) => !vendor_selected_on(tx, id, computer, vendor)?,
        None => false,
    };
    if bot["provider"] != *provider_before || bot["vendor"] != *vendor_before || node_vendor_changed
    {
        // Sessions stay with their CLI, and a vendor's stay apart from the CLI's own,
        // so the next message hands over instead of resuming.
        if let Some(reason) = task_context::change_blocker(a, tx, id)? {
            return Err(conflict(reason));
        }
        tx.execute(
            "UPDATE bots SET provider=?2 WHERE id=?1",
            params![id, bot["provider"].as_str()],
        )?;
        tx.execute("INSERT INTO bot_execution_versions VALUES(?1,1) ON CONFLICT(bot_id) DO UPDATE SET generation=generation+1",[id])?;
        tx.execute(
            "DELETE FROM thread_models WHERE thread_id IN
             (SELECT id FROM bot_threads WHERE bot_id=?1)",
            [id],
        )?;
    }
    // A saved vendor may belong to a previous execution node. Only model edits need it here.
    if let Some(vendor) = bot["vendor"].as_str().filter(|_| model_changed) {
        if a.hooks.execution().chosen(a, tx, id).is_none()
            && providers::vendor_engine(tx, vendor)?.as_deref() != bot["provider"].as_str()
        {
            return Err(bad("这个供应商用的是另一个 CLI"));
        }
        if bot["model"].is_null() && !a.hooks.policy().company_models(a) {
            return Err(bad("请选这个供应商的模型"));
        }
    }
    Ok(PatchTransition {
        windows_full,
        node_vendor,
    })
}

#[allow(clippy::too_many_arguments)]
fn persist_patched_bot(
    a: &App,
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    bot: &Value,
    fields: &PatchFields,
    selecting_node_vendor: bool,
    vendor_before: &Value,
    transition: PatchTransition<'_>,
) -> Result<(), ApiError> {
    tx.execute(
        "UPDATE bots SET name=?2 WHERE id=?1",
        params![id, bot["name"].as_str()],
    )?;
    tx.execute("INSERT INTO bot_metadata(bot_id,avatar_shape,pinned,group_id,hidden) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(bot_id) DO UPDATE SET avatar_shape=excluded.avatar_shape,pinned=excluded.pinned,group_id=excluded.group_id,hidden=excluded.hidden",params![id,bot["avatar_shape"].as_str(),bot["pinned"].as_bool(),bot["group_id"].as_str(),bot["hidden"].as_bool()])?;
    if let Some(unread) = fields.get("unread").and_then(Value::as_bool) {
        tx.execute(
            "UPDATE bot_metadata SET unread=?2 WHERE bot_id=?1",
            params![id, unread],
        )?;
    }
    tx.execute(
        "UPDATE bot_metadata SET avatar_emoji=?2,avatar_angle=?3,avatar_body=?4,avatar_face=?5,avatar_material=?6 WHERE bot_id=?1",
        params![
            id,
            bot["avatar_emoji"].as_str(),
            bot["avatar_angle"].as_i64(),
            bot["avatar_body"].as_str(),
            bot["avatar_face"].as_str(),
            bot["avatar_material"].as_str().unwrap_or_default()
        ],
    )?;
    tx.execute(
        "UPDATE bot_metadata SET access=CASE WHEN ?11 THEN ?2 ELSE access END,connectors=?3,computer_use=?4,is_main=?5,model=?6,effort=?7,speed=?8,vendor=?9,daily_tokens=?10,widgets_enabled=?12 WHERE bot_id=?1",
        params![
            id,
            if transition.windows_full {
                Some(WINDOWS_CONFIRMED_FULL)
            } else {
                bot["access"].as_str()
            },
            (!bot["connectors"].is_null()).then(|| bot["connectors"].to_string()),
            bot["computer_use"].as_bool(),
            bot["main"].as_bool(),
            bot["model"].as_str(),
            bot["effort"].as_str(),
            bot["speed"].as_str(),
            bot["vendor"].as_str(),
            bot["daily_tokens"].as_i64(),
            !cfg!(windows) || fields.contains_key("access"),
            bot["widgets_enabled"].as_bool()
        ],
    )?;
    if let Some((computer, vendor)) = transition.node_vendor {
        tx.execute(
            "INSERT OR REPLACE INTO bot_vendor_nodes(bot_id,computer,vendor) VALUES(?1,?2,?3)",
            params![id, computer, vendor],
        )?;
    } else if bot["vendor"] != *vendor_before || selecting_node_vendor {
        tx.execute("DELETE FROM bot_vendor_nodes WHERE bot_id=?1", [id])?;
    }
    if fields.contains_key("backups") {
        tx.execute("DELETE FROM bot_backups WHERE bot_id=?1", [id])?;
        for (rank, to) in bot["backups"].as_array().into_iter().flatten().enumerate() {
            tx.execute(
                "INSERT INTO bot_backups VALUES(?1,?2,?3)",
                params![id, rank as i64, to.as_str()],
            )?;
        }
    }
    if a.hooks.policy().shared(a)
        && ["access", "connectors", "github_repos"]
            .iter()
            .any(|field| fields.contains_key(*field))
    {
        crate::approvals::revoke_connector_writes(a, tx)?;
    }
    Ok(())
}

pub async fn patch(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(fields): Json<Value>,
) -> ApiResult {
    let fields = validate_patch_fields(&fields)?;
    let selecting_node_vendor = a.hooks.policy().shared(&a) && fields.contains_key("vendor");
    let model_changed = ["model", "provider", "vendor", "effort", "speed"]
        .iter()
        .any(|key| fields.contains_key(*key));
    let validated = prevalidate_model_selection(&a, &id, fields).await?;
    let mut c = a.db.lock().unwrap();
    let tx = c.transaction()?;
    let mut bot = bot_workbench::bot(&a, &tx, &id)?;
    if (model_changed || fields.contains_key("backups"))
        && a.hooks.policy().company_model_applies(&a, &tx, &bot)
    {
        return Err(unknown("找不到这个接口"));
    }
    let named = bot["name"].clone();
    if bot["special"] == "cat" && cat::LOCKED.iter().any(|k| fields.contains_key(*k)) {
        return Err(bad("小猫不肯"));
    }
    if bot["provider"] == rooms::PROVIDER
        && ["main", "provider"].iter().any(|k| fields.contains_key(*k))
    {
        return Err(bad("群聊没有引擎，不能当主 Bot"));
    }
    let (provider_before, vendor_before) = (bot["provider"].clone(), bot["vendor"].clone());
    let from_market = market::traded(&tx, &id).is_some();
    for (k, v) in fields {
        apply_patch_field(&a, &tx, &id, &mut bot, fields, from_market, k, v)?;
    }
    let transition = apply_model_and_policy_checks(
        &a,
        &tx,
        &id,
        &bot,
        fields,
        model_changed,
        selecting_node_vendor,
        from_market,
        &provider_before,
        &vendor_before,
        validated,
    )?;
    persist_patched_bot(
        &a,
        &tx,
        &id,
        &bot,
        fields,
        selecting_node_vendor,
        &vendor_before,
        transition,
    )?;
    tx.commit()?;
    if bot["name"] != named {
        follow_name(&a, &c, &id, bot["name"].as_str().unwrap_or_default());
    }
    a.sync.bump_bots();
    a.sync.bump_chat(&id);
    let mut bot = bot_workbench::bot(&a, &c, &id)?;
    task_context::enrich(&a, &c, &mut bot)?;
    Ok(Json(bot))
}
/// A renamed Bot's own folder takes its new name, unless it is working in it now. A team's stays
/// `bots/<id>`: that is what its sandboxes mount.
fn follow_name(a: &App, c: &Connection, bot: &str, name: &str) {
    if a.hooks.policy().in_team(a) || a.hooks.execution().moving(a, bot) {
        return;
    }
    let Ok((project, busy)) = c.query_row(
        "SELECT project,EXISTS(SELECT 1 FROM tasks WHERE bot_id=?1 AND status IN ('queued','running'))
         FROM bots WHERE id=?1",
        [bot],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
    ) else {
        return;
    };
    let Some(from) = managed_project(a, c, bot, &project).filter(|_| !busy) else {
        return;
    };
    let Some(dir) = from.parent() else { return };
    let to = crate::space::root::free(dir, name, Some(&from));
    if to != from {
        if let Err(error) = crate::space::root::rehome(c, &from, &to) {
            eprintln!("A renamed Bot's folder kept its old name: {error}");
        }
    }
}
pub fn managed_project(a: &App, c: &Connection, bot: &str, project: &str) -> Option<PathBuf> {
    let registered = c
        .query_row(
            "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
            [bot],
            |r| r.get::<_, String>(0),
        )
        .ok()?;
    let root = a.workspace_root.canonicalize().ok()?;
    let canonical = FsPath::new(project).canonicalize().ok()?;
    if registered == project
        && canonical == FsPath::new(project)
        && canonical.parent() == Some(root.as_path())
    {
        Some(canonical)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_workspace_layout_is_a_valid_empty_main_worktree() {
        let project = tempfile::tempdir().unwrap();
        init_plain_repository(project.path()).unwrap();
        assert!(init_plain_repository(project.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(project.path().join(".git/HEAD")).unwrap(),
            "ref: refs/heads/main\n",
        );
        assert!(project.path().join(".git/objects").is_dir());
        assert!(project.path().join(".git/refs").is_dir());
        #[cfg(unix)]
        for (args, expected) in [
            (&["rev-parse", "--is-inside-work-tree"][..], "true"),
            (&["symbolic-ref", "HEAD"][..], "refs/heads/main"),
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(project.path())
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
        }
    }
    /// A Mac without the developer tools, or a Linux box without Git: the main Bot is still
    /// created, in a folder real Git reads as an empty `main` worktree.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bot_folder_becomes_a_repository_on_a_computer_without_git() {
        let (a, _d) = fixture();
        let project = tempfile::tempdir().unwrap();
        let missing = "/nonexistent/genmubot-no-git";
        assert!(init_own_repository(&a, project.path(), missing).await);
        for (args, expected) in [
            (&["rev-parse", "--is-inside-work-tree"][..], "true"),
            (&["symbolic-ref", "HEAD"][..], "refs/heads/main"),
            (&["config", "core.filemode"][..], "true"),
            (&["status", "--porcelain"][..], ""),
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(project.path())
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
        }
        // A repository that is already there is never written over.
        assert!(!init_own_repository(&a, project.path(), missing).await);
        // With Git on the PATH the result reads the same.
        let with_git = tempfile::tempdir().unwrap();
        assert!(init_own_repository(&a, with_git.path(), "git").await);
        assert_eq!(
            std::fs::read_to_string(with_git.path().join(".git/HEAD")).unwrap(),
            "ref: refs/heads/main\n",
        );
    }
    fn fixture() -> (App, tempfile::TempDir) {
        let c = Connection::open_in_memory().unwrap();
        super::super::init_db(&c).unwrap();
        c.execute_batch(r#"INSERT INTO provider_choices(id,added) VALUES('claude','["opus[1m]","opus"]'),('cursor','["auto"]');"#).unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut a = app(c);
        a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
        (a, d)
    }
    #[test]
    fn exact_emoji_allowlist_accepts_sequences_not_arbitrary_text() {
        let all: Vec<String> =
            serde_json::from_str(include_str!("../../shared/emoji-allowed.json")).unwrap();
        assert_eq!(all.len(), 3944);
        assert!(all.iter().all(|value| valid_emoji(value)));
        for value in ["🤖", "👍🏽", "👩🏿‍💻", "🇨🇳", "👨‍👩‍👧‍👦", "1️⃣"]
        {
            assert!(valid_emoji(value), "{value}");
        }
        for value in [
            "",
            "hello",
            "<img src=x>",
            "🤖🤖",
            " 🤖",
            "👍🏽text",
            "🏽",
            "\u{200d}",
        ] {
            assert!(!valid_emoji(value), "{value}");
        }
        assert!(!valid_emoji(&"🤖".repeat(100)));
    }
    #[tokio::test]
    async fn a_new_bot_asks_once_what_it_is_for() {
        let (a, d) = fixture();
        let new =
            serde_json::from_value::<NewBot>(json!({"name":"记账","project":d.path()})).unwrap();
        let Json(bot) = create(a.clone(), new).await.unwrap();
        a.shutting_down.store(true, Ordering::SeqCst);
        let admin = ("u1".to_owned(), "张三".to_owned());
        greet(&a, &bot, Some(&admin), "").unwrap();
        greet(&a, &bot, None, "").unwrap();
        let c = a.db.lock().unwrap();
        let (count, origin, prompt, author): (i64, String, String, String) = c
            .query_row(
                "SELECT COUNT(*),MAX(m.origin),MAX(t.prompt),MAX(m.author) FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id='greet'",
                [bot["id"].as_str().unwrap()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (count, origin.as_str(), author.as_str()),
            (1, "quiet", "u1")
        );
        assert!(
            prompt.contains("「记账」") && prompt.contains("ask_user"),
            "{prompt}"
        );
    }
    #[tokio::test]
    async fn a_bot_told_what_it_is_for_writes_that_down_instead_of_asking() {
        let (a, d) = fixture();
        let new = serde_json::from_value::<NewBot>(
            json!({"name":"记账","project":d.path(),"purpose":"每月对账"}),
        )
        .unwrap();
        let purpose = new.purpose.clone();
        let Json(bot) = create(a.clone(), new).await.unwrap();
        a.shutting_down.store(true, Ordering::SeqCst);
        greet(&a, &bot, None, &purpose).unwrap();
        let prompt: String = a.db.lock().unwrap()
            .query_row(
                "SELECT t.prompt FROM bot_messages m JOIN tasks t ON t.id=m.task_id WHERE m.bot_id=?1 AND m.request_id='greet'",
                [bot["id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            prompt.contains("每月对账") && prompt.contains("不要调用 ask_user"),
            "{prompt}"
        );
    }
    #[tokio::test]
    async fn backup_engines_keep_their_order_and_clear() {
        let (a, d) = fixture();
        let new = serde_json::from_value::<NewBot>(json!({"name":"B","project":d.path()})).unwrap();
        let id = create(a.clone(), new).await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let set = |value: Value| {
            patch(
                State(a.clone()),
                Path(id.clone()),
                Json(json!({ "backups": value })),
            )
        };
        assert_eq!(
            set(json!(["opencode", "codex"])).await.unwrap()["backups"],
            json!(["opencode", "codex"])
        );
        assert!(set(json!(["nope"])).await.is_err());
        assert!(set(json!(["codex", "codex"])).await.is_err());
        assert!(set(json!("codex")).await.is_err());
        assert_eq!(backups(&a.db.lock().unwrap(), &id), ["opencode", "codex"]);
        assert_eq!(set(json!([])).await.unwrap()["backups"], json!([]));
        assert!(backups(&a.db.lock().unwrap(), &id).is_empty());
    }
    #[tokio::test]
    async fn emoji_create_patch_persist_and_bind_retry_key() {
        let (a, d) = fixture();
        let make = |emoji: &str| {
            serde_json::from_value::<NewBot>(json!({"name":"Emoji bot","project":d.path(),"avatar_emoji":emoji,"idempotency_key":"emoji-request"})).unwrap()
        };
        let created = create(a.clone(), make("👩🏿‍💻")).await.unwrap();
        assert_eq!(created["avatar_emoji"], "👩🏿‍💻");
        assert_eq!(created["avatar_angle"], ANGLE);
        let id = created["id"].as_str().unwrap().to_string();
        for (angle, ok) in [(30, true), (46, false)] {
            let turned = patch(
                State(a.clone()),
                Path(id.clone()),
                Json(json!({ "avatar_angle": angle })),
            )
            .await;
            assert_eq!(turned.is_ok(), ok);
        }
        assert_eq!(
            enrich(&a, &a.db.lock().unwrap(), json!({ "id": id }), None).unwrap()["avatar_angle"],
            30
        );
        for (color, ok) in [
            ("#12ab9F", true),
            ("", true),
            ("#123", false),
            ("red", false),
        ] {
            let tinted = patch(
                State(a.clone()),
                Path(id.clone()),
                Json(json!({ "avatar_body": color })),
            )
            .await;
            assert_eq!(tinted.is_ok(), ok, "{color}");
        }
        let _ = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({ "avatar_face": "#ffee00" })),
        )
        .await
        .unwrap();
        let tinted = enrich(&a, &a.db.lock().unwrap(), json!({ "id": id }), None).unwrap();
        assert_eq!(tinted["avatar_body"], "");
        assert_eq!(tinted["avatar_face"], "#ffee00");
        assert_eq!(tinted["avatar_material"], "");
        for (material, ok) in [
            ("glass", true),
            ("wood", false),
            ("portrait-claude", true),
            ("portrait-auto-claude", true),
            ("portrait-auto-unknown", false),
            ("felt", true),
        ] {
            let made = patch(
                State(a.clone()),
                Path(id.clone()),
                Json(json!({ "avatar_material": material })),
            )
            .await;
            assert_eq!(made.is_ok(), ok, "{material}");
            if let Ok(saved) = made {
                assert_eq!(saved["avatar_material"], material);
                assert_eq!(
                    enrich(&a, &a.db.lock().unwrap(), json!({ "id": id }), None).unwrap()
                        ["avatar_material"],
                    material
                );
            }
        }
        assert_eq!(
            enrich(&a, &a.db.lock().unwrap(), json!({ "id": id }), None).unwrap()
                ["avatar_material"],
            "felt"
        );
        assert_eq!(create(a.clone(), make("👩🏿‍💻")).await.unwrap()["id"], id);
        assert_eq!(
            create(a.clone(), make("🤖")).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            create(a.clone(), make("🤖🤖")).await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        for value in ["👍🏽", "🇨🇳", "👨‍👩‍👧‍👦"] {
            let changed = patch(
                State(a.clone()),
                Path(id.clone()),
                Json(json!({"avatar_emoji":value})),
            )
            .await
            .unwrap();
            assert_eq!(changed["avatar_emoji"], value);
            let c = a.db.lock().unwrap();
            init(&c).unwrap();
            assert_eq!(
                bot_workbench::bot(&a, &c, &id).unwrap()["avatar_emoji"],
                value
            );
        }
        for invalid in [
            json!(null),
            json!(1),
            json!("text"),
            json!("🤖🤖"),
            json!("<b>🤖</b>"),
        ] {
            assert_eq!(
                patch(
                    State(a.clone()),
                    Path(id.clone()),
                    Json(json!({"avatar_emoji":invalid}))
                )
                .await
                .unwrap_err()
                .0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            a.db.lock()
                .unwrap()
                .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[tokio::test]
    async fn a_failed_workspace_import_leaves_no_bot_or_project() {
        let (a, _d) = fixture();
        let new = serde_json::from_value::<NewBot>(json!({"name":"Incomplete import"})).unwrap();
        let result = create_with_workspace(a.clone(), new, |project| {
            std::fs::write(project.join("partial-import"), "synthetic").unwrap();
            Err(bad("Cannot keep the imported key private"))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(&*a.workspace_root).unwrap().count(), 0);
        assert_eq!(
            a.db.lock()
                .unwrap()
                .query_row("SELECT count(*) FROM bots", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[tokio::test]
    async fn name_only_bot_uses_private_owned_main_workspace_and_no_task() {
        let (a, _d) = fixture();
        let make = || {
            serde_json::from_value::<NewBot>(json!({"name":"Observed bot","idempotency_key":"one"}))
                .unwrap()
        };
        let first = create(a.clone(), make()).await.unwrap();
        let second = create(a.clone(), make()).await.unwrap();
        assert_eq!(first["id"], second["id"]);
        assert_eq!(first["provider"], "codex");
        assert_eq!(first["avatar_shape"], "shape_05");
        let path = FsPath::new(first["project"].as_str().unwrap());
        assert_eq!(
            std::fs::read_to_string(path.join(".git/HEAD")).unwrap(),
            "ref: refs/heads/main\n"
        );
        assert_eq!(
            std::fs::read_to_string(path.join("AGENTS.md")).unwrap(),
            seed("zh").0
        );
        assert_eq!(
            std::fs::read_to_string(path.join("CLAUDE.md")).unwrap(),
            "@AGENTS.md\n"
        );
        assert!(path.join("MEMORY.md").is_file() && path.join("skills").is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
        let c = a.db.lock().unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(std::fs::read_dir(&*a.workspace_root).unwrap().count(), 1);
        let id = first["id"].as_str().unwrap();
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t',?1,'p','completed','k')",[id]).unwrap();
        assert_eq!(
            managed_project(&a, &c, id, path.to_str().unwrap()).as_deref(),
            Some(path)
        );
        assert!(managed_project(&a, &c, id, "/tmp").is_none());
    }
    #[test]
    fn seeding_never_overwrites_what_a_bot_has_written() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("MEMORY.md"), "learned").unwrap();
        seed_workspace(d.path(), "zh").unwrap();
        seed_workspace(d.path(), "zh").unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("MEMORY.md")).unwrap(),
            "learned"
        );
    }
    #[tokio::test]
    async fn access_and_connector_scope_are_per_bot() {
        let (a, d) = fixture();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1),('other','Other bot','codex',?1)",
                [d.path().to_str().unwrap()],
            )
            .unwrap();
            let default = if cfg!(windows) { "read_only" } else { "full" };
            assert_eq!(bot_workbench::bot(&a, &c, "b").unwrap()["access"], default);
            assert!(widgets_enabled(&c, "other"));
        }
        let b = patch(
            State(a.clone()),
            Path("b".into()),
            Json(json!({"access":"read_only","connectors":["github"],"widgets_enabled":false})),
        )
        .await
        .unwrap();
        assert_eq!(b["access"], "read_only");
        assert_eq!(b["connectors"], json!(["github"]));
        assert_eq!(b["widgets_enabled"], false);
        let b = patch(
            State(a.clone()),
            Path("b".into()),
            Json(json!({"connectors":null})),
        )
        .await
        .unwrap();
        assert!(b["connectors"].is_null());
        assert_eq!(b["widgets_enabled"], false);
        for value in [
            json!({"access":"root"}),
            json!({"connectors":["unknown"]}),
            json!({"connectors":"github"}),
            json!({"widgets_enabled":"false"}),
            json!({"widgets_enabled":null}),
        ] {
            assert!(patch(State(a.clone()), Path("b".into()), Json(value))
                .await
                .is_err());
        }
        let c = a.db.lock().unwrap();
        assert!(widgets_enabled(&c, "other"));
        assert!(!widgets_enabled(&c, "b"));
        for invalid in ["not-json", "null", "{}"] {
            c.execute(
                "UPDATE bot_metadata SET connectors=?1 WHERE bot_id='b'",
                [invalid],
            )
            .unwrap();
            assert_eq!(run_settings(&c, "b").unwrap().1, Some(Vec::new()));
        }
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_api_vendors_can_receive_explicit_full_access() {
        for engine in ["codex", "claude"] {
            let (a, d) = fixture();
            a.db.lock().unwrap().execute(
                "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('vendor-test','Vendor',?1,'https://vendor.test/v1','[{\"id\":\"test-model\"}]')", [engine],
            ).unwrap();
            let input = serde_json::from_value::<NewBot>(
                json!({"name":"Windows vendor","provider":engine,"project":d.path()}),
            )
            .unwrap();
            let bot = create(a.clone(), input).await.unwrap();
            let id = bot["id"].as_str().unwrap();
            let request = json!({"provider":engine,"vendor":"vendor-test","model":"test-model","access":"full","confirm_full":true});
            let saved = patch(State(a.clone()), Path(id.into()), Json(request))
                .await
                .unwrap();
            assert_eq!(saved["vendor"], "vendor-test");
            assert_eq!(saved["access"], "full");
            assert_eq!(
                run_settings(&a.db.lock().unwrap(), id).unwrap().0,
                runner::Access::Full
            );
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_full_requires_confirmation_and_direct_writers_do_not_restore_it() {
        let (a, d) = fixture();
        let input = serde_json::from_value::<NewBot>(
            json!({"name":"Windows access","provider":"codex","project":d.path()}),
        )
        .unwrap();
        let bot = create(a.clone(), input).await.unwrap();
        let id = bot["id"].as_str().unwrap();
        let change = |body| patch(State(a.clone()), Path(id.into()), Json(body));
        assert_eq!(bot["access"], "read_only");
        assert!(change(json!({"access":"full"})).await.is_err());
        assert_eq!(
            change(json!({"access":"full","confirm_full":true}))
                .await
                .unwrap()["access"],
            "full"
        );
        assert_eq!(
            change(json!({"name":"Renamed"})).await.unwrap()["access"],
            "full"
        );

        // Import writes ordinary Full. Market installation/update and the cat write Workspace.
        for (raw, effective) in [("full", "read_only"), ("workspace", "workspace")] {
            a.db.lock()
                .unwrap()
                .execute(
                    "UPDATE bot_metadata SET access=?2 WHERE bot_id=?1",
                    params![id, raw],
                )
                .unwrap();
            assert_eq!(
                change(json!({"avatar_emoji":"🤖"})).await.unwrap()["access"],
                effective
            );
            let c = a.db.lock().unwrap();
            let stored: String = c
                .query_row(
                    "SELECT access FROM bot_metadata WHERE bot_id=?1",
                    [id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(stored, raw);
            assert_ne!(run_settings(&c, id).unwrap().0, runner::Access::Full);
        }
    }
    #[tokio::test]
    async fn groups_can_be_created_used_and_removed() {
        let (a, d) = fixture();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1)",
                [d.path().to_str().unwrap()],
            )
            .unwrap();
        }
        let group = create_group(
            State(a.clone()),
            Json(NewGroup {
                name: " 工作 ".into(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(group["name"], "工作");
        let id = group["id"].as_str().unwrap().to_string();
        let b = patch(
            State(a.clone()),
            Path("b".into()),
            Json(json!({"group_id":id})),
        )
        .await
        .unwrap();
        assert_eq!(b["group_id"], id.as_str());
        let _ = delete_group(State(a.clone()), Path(id)).await.unwrap();
        let c = a.db.lock().unwrap();
        assert!(bot_workbench::bot(&a, &c, "b").unwrap()["group_id"].is_null());
    }
    #[tokio::test]
    async fn delete_is_soft_refused_while_busy_and_stops_schedules() {
        let (a, d) = fixture();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1)",
                [d.path().to_str().unwrap()],
            )
            .unwrap();
            c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','running','k')",[]).unwrap();
            routines::create(&c, "b", "晨报", "0 9 * * *", "看邮件", false).unwrap();
        }
        assert_eq!(
            delete(State(a.clone()), Path("b".into()))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='completed'", [])
            .unwrap();
        let _ = delete(State(a.clone()), Path("b".into())).await.unwrap();
        let c = a.db.lock().unwrap();
        assert!(bot_workbench::bot(&a, &c, "b").is_err());
        assert!(bot_workbench::all(&a, &c).unwrap().is_empty());
        assert_eq!(
            c.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            c.query_row("SELECT enabled FROM routines", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    fn record_delete_workspace(a: &App, id: &str, managed: bool) -> PathBuf {
        std::fs::create_dir_all(a.workspace_root.as_ref()).unwrap();
        let project = a.workspace_root.canonicalize().unwrap().join(id);
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("notes.txt"), "this Bot's work").unwrap();
        let c = a.db();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?1,'codex',?2)",
            params![id, project.to_string_lossy()],
        )
        .unwrap();
        if managed {
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
                params![id, project.to_string_lossy()],
            )
            .unwrap();
        }
        project
    }

    #[tokio::test]
    async fn delete_with_files_removes_only_the_managed_workspace_and_is_retriable() {
        let (a, _temp) = fixture();
        let project = record_delete_workspace(&a, "erase", true);
        let kept = record_delete_workspace(&a, "keep", true);
        let _ = delete(State(a.clone()), Path("keep".into())).await.unwrap();
        let run = || delete_with_files(State(a.clone()), Path("erase".into()));
        assert_eq!(
            run().await.unwrap().0,
            json!({"deleted":true,"id":"erase","files_deleted":true})
        );
        assert!(!project.exists());
        assert!(kept.join("notes.txt").is_file());
        {
            let c = a.db();
            assert!(bot_workbench::bot(&a, &c, "erase").is_err());
            assert_eq!(
                c.query_row(
                    "SELECT count(*) FROM managed_bot_workspaces WHERE bot_id='erase'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
                0
            );
        }
        // A retry must not erase a later Bot that has reused the same name and directory.
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("new.txt"), "new Bot's work").unwrap();
        assert_eq!(run().await.unwrap().0["files_deleted"], true);
        assert!(project.join("new.txt").is_file());
    }

    #[tokio::test]
    async fn delete_with_files_refuses_user_paths_shared_subfolders_and_active_bots() {
        let (a, _temp) = fixture();
        let external = record_delete_workspace(&a, "external", false);
        let project = record_delete_workspace(&a, "managed", true);
        let nested = project.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let run = |id: &str| delete_with_files(State(a.clone()), Path(id.to_owned()));
        assert_eq!(run("external").await.unwrap_err().0, StatusCode::CONFLICT);
        assert!(external.join("notes.txt").is_file());
        {
            let c = a.db();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('uses-nested','Uses nested','codex',?1)",
                [nested.to_string_lossy()],
            )
            .unwrap();
        }
        assert_eq!(run("managed").await.unwrap_err().0, StatusCode::CONFLICT);
        assert!(project.join("notes.txt").is_file());
        {
            let c = a.db();
            c.execute_batch(
                "DELETE FROM bots WHERE id='uses-nested';
                 INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                    VALUES('task','managed','p','queued','k');",
            )
            .unwrap();
        }
        assert_eq!(run("managed").await.unwrap_err().0, StatusCode::CONFLICT);
        assert!(project.join("notes.txt").is_file());
        let c = a.db();
        assert!(bot_workbench::bot(&a, &c, "managed").is_ok());
        assert!(bot_workbench::bot(&a, &c, "external").is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delete_with_files_never_follows_a_workspace_symlink() {
        let (a, temp) = fixture();
        let project = record_delete_workspace(&a, "managed", true);
        let outside = temp.path().join("protected");
        std::fs::rename(&project, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &project).unwrap();
        let action = || delete_with_files(State(a.clone()), Path("managed".into()));
        assert_eq!(action().await.unwrap_err().0, StatusCode::CONFLICT);
        assert!(project.symlink_metadata().unwrap().is_symlink());
        assert!(outside.join("notes.txt").is_file());
        std::fs::remove_file(&project).unwrap();
        std::fs::create_dir(&project).unwrap();
        std::os::unix::fs::symlink(&outside, project.join("external-data")).unwrap();
        assert_eq!(action().await.unwrap().0["files_deleted"], true);
        assert!(!project.exists());
        assert!(outside.join("notes.txt").is_file());
    }

    #[tokio::test]
    async fn there_is_always_one_main_bot_once_a_bot_exists() {
        let (a, d) = fixture();
        let make = |name: &str| {
            serde_json::from_value::<NewBot>(json!({"name":name,"project":d.path()})).unwrap()
        };
        let first = create(a.clone(), make("First")).await.unwrap();
        let second = create(a.clone(), make("Second")).await.unwrap();
        assert_eq!(first["main"], true);
        assert_eq!(second["main"], false);
        let (first, second) = (
            first["id"].as_str().unwrap().to_string(),
            second["id"].as_str().unwrap().to_string(),
        );
        let change = |id: &str, body: Value| {
            let a = a.clone();
            let id = id.to_string();
            async move { patch(State(a), Path(id), Json(body)).await }
        };
        for refused in [json!({"hidden":true}), json!({"main":false})] {
            assert!(change(&first, refused).await.is_err());
        }
        assert_eq!(
            delete(State(a.clone()), Path(first.clone()))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let _ = change(&second, json!({"hidden":true})).await.unwrap();
        let moved = change(&second, json!({"main":true})).await.unwrap();
        assert_eq!(
            (&moved["main"], &moved["hidden"]),
            (&json!(true), &json!(false))
        );
        assert_eq!(
            main_bot(&a.db.lock().unwrap()).unwrap().as_deref(),
            Some(second.as_str())
        );
        let _ = delete(State(a.clone()), Path(first)).await.unwrap();
        // Alone or not, it has to hand over first.
        assert_eq!(
            delete(State(a.clone()), Path(second)).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
    }
    /// A team's `bots/` is shared with the person's group, as Docker control makes it, and each
    /// Bot's folder is named by its ID, which is what its runs mount.
    #[tokio::test]
    async fn the_main_bot_is_seeded_once_and_new_bots_start_on_what_it_runs() {
        let (a, _d) = fixture();
        ensure_main(&a).await.unwrap();
        ensure_main(&a).await.unwrap();
        let bots = bot_workbench::all(&a, &a.db.lock().unwrap()).unwrap();
        assert_eq!(bots.len(), 1);
        assert_eq!(
            (&bots[0]["name"], &bots[0]["main"]),
            (&json!("genmubot"), &json!(true))
        );
        let id = bots[0]["id"].as_str().unwrap().to_owned();
        let renamed = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({"name":"老大","avatar_emoji":"🦊","provider":"cursor","model":"auto","effort":"high"})),
        )
        .await
        .unwrap();
        assert_eq!(renamed["name"], "老大");
        let new = serde_json::from_value(json!({"name":"genmubot"})).unwrap();
        let next = create(a.clone(), new).await.unwrap();
        assert_eq!(next["provider"], "cursor");
        assert_eq!(
            (&next["model"], &next["effort"]),
            (&json!("auto"), &json!("high"))
        );
        assert_eq!(next["main"], false);
        let next_id = next["id"].as_str().unwrap();
        let _ = patch(
            State(a.clone()),
            Path(next_id.into()),
            Json(json!({"main":true})),
        )
        .await
        .unwrap();
        ensure_main(&a).await.unwrap();
        let c = a.db.lock().unwrap();
        assert_eq!(bot_workbench::all(&a, &c).unwrap().len(), 2);
        assert_eq!(main_bot(&c).unwrap().as_deref(), Some(next_id));
        assert!(quota::builtin(&c, &id).unwrap());
        assert!(!quota::builtin(&c, next_id).unwrap());
        assert_eq!(quota::status(&a, &c).unwrap()["counts"]["bots"], 1);
    }
    #[test]
    fn the_main_bot_chooses_only_installed_engines() {
        let catalog = json!([
            {"id":"codex","installed":true,"enabled":true},
            {"id":"claude","installed":false,"enabled":true},
            {"id":"cursor","installed":true,"enabled":true},
            {"id":"antigravity","installed":true,"enabled":true},
            {"id":"opencode","installed":true,"enabled":true}
        ]);
        assert!(installed_bot_engines(&catalog, false).eq([
            "codex",
            "cursor",
            "antigravity",
            "opencode"
        ]));
        // OpenCode runs a team's turns only on the company's OpenCode models.
        assert!(installed_bot_engines(&catalog, true).eq(["codex", "cursor", "antigravity"]));
    }
    #[tokio::test]
    async fn upgrade_preserves_unmarked_bots_without_guessing_their_origin() {
        let (a, _d) = fixture();
        // Before quota, the seeder and the public API could both call create with these inputs.
        let legacy_input = || serde_json::from_value(json!({"name":"genmubot"})).unwrap();
        let _ = create(a.clone(), legacy_input()).await.unwrap();
        let custom = create(a.clone(), legacy_input()).await.unwrap();
        let custom_id = custom["id"].as_str().unwrap();
        let _ = patch(
            State(a.clone()),
            Path(custom_id.into()),
            Json(json!({"main":true})),
        )
        .await
        .unwrap();
        let before = {
            let c = a.db.lock().unwrap();
            let bots = bot_workbench::all(&a, &c).unwrap();
            c.execute_batch("DROP TABLE workbench_system_bot; DROP TABLE workbench_quota;")
                .unwrap();
            super::super::init_db(&c).unwrap();
            bots
        };
        ensure_main(&a).await.unwrap();
        let c = a.db.lock().unwrap();
        assert_eq!(bot_workbench::all(&a, &c).unwrap(), before);
        assert_eq!(quota::status(&a, &c).unwrap()["counts"]["bots"], 2);
    }
    #[tokio::test]
    async fn a_new_bot_runs_on_the_default_provider_without_the_main_bots_model() {
        let (a, _dir) = fixture();
        let new = |name: &str| {
            create(
                a.clone(),
                serde_json::from_value(json!({"name":name})).unwrap(),
            )
        };
        let main = new("M").await.unwrap();
        a.db.lock()
            .unwrap()
            .execute(
                "UPDATE bot_metadata SET model='gpt-5' WHERE bot_id=?1",
                [main["id"].as_str()],
            )
            .unwrap();
        let same = new("Same").await.unwrap();
        assert_eq!(
            (&same["provider"], &same["model"]),
            (&main["provider"], &json!("gpt-5"))
        );
        settings::set(&a.db.lock().unwrap(), "default_provider", "claude").unwrap();
        let other = new("Other").await.unwrap();
        assert_eq!(other["provider"], "claude");
        assert_ne!(other["model"], "gpt-5");
    }

    #[tokio::test]
    async fn a_bots_model_is_checked_and_starts_over_with_a_new_cli() {
        let (a, d) = fixture();
        let bot = create(
            a.clone(),
            serde_json::from_value(json!({"name":"M","provider":"claude","project":d.path()}))
                .unwrap(),
        )
        .await
        .unwrap();
        let id = bot["id"].as_str().unwrap().to_string();
        let change = |body: Value| {
            let a = a.clone();
            let id = id.clone();
            async move { patch(State(a), Path(id), Json(body)).await }
        };
        a.db().execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('fixture-codex','Fixture','codex','https://example.invalid','[]')",
            [],
        ).unwrap();
        let mismatch = change(json!({"vendor":"fixture-codex"})).await.unwrap_err();
        assert_eq!(mismatch.1, "这个供应商用的是另一个 CLI");
        let missing_model = change(json!({"provider":"codex","vendor":"fixture-codex"}))
            .await
            .unwrap_err();
        assert_eq!(missing_model.1, "请选这个供应商的模型");
        for bad in ["", "--dangerously", "a b", "x\"y", "-c"] {
            assert!(change(json!({"model":bad})).await.is_err(), "{bad}");
        }
        assert!(change(json!({"effort":7})).await.is_err());
        let saved = change(json!({"model":"opus[1m]","effort":"high","speed":"fast"}))
            .await
            .unwrap();
        assert_eq!(saved["model"], "opus[1m]");
        let choice = model_choice(&a.db.lock().unwrap(), &id);
        assert_eq!(choice.effort.as_deref(), Some("high"));
        let cleared = change(json!({"effort":null})).await.unwrap();
        assert!(cleared["effort"].is_null());
        let moved = change(json!({"provider":"cursor"})).await.unwrap();
        assert!(moved["model"].is_null() && moved["speed"].is_null());
        // One pick from the composer's list carries the CLI and the model together.
        let picked = change(json!({"provider":"claude","model":"opus","effort":"max"}))
            .await
            .unwrap();
        assert_eq!(
            (&picked["provider"], &picked["model"], &picked["effort"]),
            (&json!("claude"), &json!("opus"), &json!("max"))
        );
    }
    #[tokio::test]
    async fn observed_metadata_is_strict_and_persistent() {
        let (a, d) = fixture();
        {
            let c = a.db.lock().unwrap();
            c.execute(
                "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','codex',?1)",
                [d.path().to_str().unwrap()],
            )
            .unwrap();
        }
        let b=patch(State(a.clone()),Path("b".into()),Json(json!({"name":"Renamed","avatar_shape":"shape_14","pinned":true,"unread":true,"hidden":true,"group_id":null}))).await.unwrap();
        assert_eq!(b["name"], "Renamed");
        assert_eq!(b["pinned"], true);
        assert_eq!(b["hidden"], true);
        assert_eq!(b["follow_pulls"], false);
        let b = patch(
            State(a.clone()),
            Path("b".into()),
            Json(json!({"follow_pulls":true})),
        )
        .await
        .unwrap();
        assert_eq!(b["follow_pulls"], true);
        for value in [
            json!({"follow_pulls":"yes"}),
            json!({"avatar_shape":"shape_31"}),
            json!({"avatar_color":"orange"}),
            json!({"pinned":"true"}),
            json!({"provider":"unknown"}),
            json!({"group_id":"invented"}),
            json!({"deleted":true}),
        ] {
            assert!(patch(State(a.clone()), Path("b".into()), Json(value))
                .await
                .is_err());
        }
        let b = bot_workbench::detail(State(a.clone()), Path("b".into()), HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(b["bot"]["unread"], true);
        assert_eq!(
            groups(State(a)).await.unwrap()["groups"],
            json!([{"id":null,"name":"未分组"}])
        );
    }
    #[tokio::test]
    async fn unset_metadata_defaults_and_preview_are_honest() {
        let (a, d) = fixture();
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES('b','Test bot','claude',?1)",
            [d.path().to_str().unwrap()],
        )
        .unwrap();
        let b = bot_workbench::bot(&a, &c, "b").unwrap();
        assert_eq!(b["avatar_shape"], "shape_05");
        assert_eq!(b["last_preview"], "");
        assert!(b["last_message_at"].is_null());
        assert_eq!(b["used"], 0);
        c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','user text','completed','k')",[]).unwrap();
        event(
            &c,
            "t",
            "output",
            json!({"type":"result","result":"Real fixture reply"}),
        )
        .unwrap();
        let b = bot_workbench::bot(&a, &c, "b").unwrap();
        assert_eq!(b["last_preview"], "Real fixture reply");
        assert!(!b["last_message_at"].is_null());
        let reply = "## 标题\n\n**粗** `码` [链接](https://x.y) ![图](a.png) 2*3\n> 引用\n- 一\n---\n| a | b |\n|---|---|\n```sh\nls\n```\n[没闭合](x";
        event(&c, "t", "output", json!({"type":"result","result":reply})).unwrap();
        let b = bot_workbench::bot(&a, &c, "b").unwrap();
        assert_eq!(
            b["last_preview"],
            "标题 粗 码 链接 图 2*3 引用 一 a b ls [没闭合](x"
        );
        assert_eq!(b["last_failed"], false);
        event(
            &c,
            "t",
            "failed",
            json!({"message":"CLI exited unsuccessfully"}),
        )
        .unwrap();
        let b = bot_workbench::bot(&a, &c, "b").unwrap();
        assert_eq!(
            (&b["last_failed"], &b["last_preview"]),
            (&json!(true), &json!(""))
        );
        for alert in [false, true] {
            event(
                &c,
                "t",
                "failed",
                json!({"message":"Routine paused", "routine_alert":alert}),
            )
            .unwrap();
            let b = bot_workbench::bot(&a, &c, "b").unwrap();
            assert_eq!(b["routine_alert"], alert);
            assert_eq!(b["last_preview"], "Routine paused");
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn managed_root_symlink_is_refused_without_modifying_target() {
        let (mut a, d) = fixture();
        let outside = tempfile::tempdir().unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        a.workspace_root = Arc::new(link);
        let request = serde_json::from_value::<NewBot>(json!({"name":"Should fail"})).unwrap();
        assert!(create(a, request).await.is_err());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }
    #[test]
    fn a_cut_line_is_not_said() {
        let cut = json!({"text":"{\"item\":{\"aggregated_output\":\"total 0","truncated":true});
        assert_eq!(display_text(&cut), None);
        assert_eq!(
            display_text(&json!({"text":"Done"})).as_deref(),
            Some("Done")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nonprivate_existing_root_is_not_modified() {
        use std::os::unix::fs::PermissionsExt;
        let (a, _d) = fixture();
        std::fs::create_dir(&*a.workspace_root).unwrap();
        std::fs::set_permissions(&*a.workspace_root, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::write(a.workspace_root.join("existing"), "untouched").unwrap();
        let request = serde_json::from_value::<NewBot>(json!({"name":"Refused"})).unwrap();
        assert!(create(a.clone(), request).await.is_err());
        assert_eq!(
            std::fs::read_to_string(a.workspace_root.join("existing")).unwrap(),
            "untouched"
        );
        assert_eq!(std::fs::read_dir(&*a.workspace_root).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn personal_bot_supports_per_operation_approvals() {
        let (a, _d) = fixture();
        let request = serde_json::from_value::<NewBot>(json!({"name":"Personal"})).unwrap();
        let Json(created) = create(a.clone(), request).await.unwrap();
        let id = created["id"].as_str().unwrap().to_owned();

        let Json(updated) = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({"approval_operation": {"operation": "files", "mode": "ask"}})),
        )
        .await
        .unwrap();
        assert_eq!(updated["approval_by_operation"]["files"], "ask");
        let Json(updated) = patch(
            State(a.clone()),
            Path(id.clone()),
            Json(json!({"approval_operation": {"operation": "connectors", "mode": "never"}})),
        )
        .await
        .unwrap();
        assert_eq!(updated["approval_by_operation"]["files"], "ask");
        assert_eq!(updated["approval_by_operation"]["connectors"], "never");
        assert_eq!(approvals::mode(&a.db(), &id), "never");
        assert_eq!(approvals::team_modes(&a.db(), &id)["files"], "ask");
    }

    #[tokio::test]
    async fn create_honors_optional_provider_and_vendor_and_rejects_invalid_provider() {
        let (a, d) = fixture();
        a.db.lock()
            .unwrap()
            .execute(
                "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('deepseek','DeepSeek','claude','https://api.deepseek.com/anthropic','[{\"id\":\"deepseek-v4\"}]')",
                [],
            )
            .unwrap();

        let default_bot = create(
            a.clone(),
            serde_json::from_value::<NewBot>(json!({"name":"Default","project":d.path()})).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(default_bot["provider"], "codex");
        assert!(default_bot["vendor"].is_null());

        let blank_provider = create(
            a.clone(),
            serde_json::from_value::<NewBot>(
                json!({"name":"Blank","provider":"   ","project":d.path()}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(blank_provider["provider"], "codex");

        let claude_bot = create(
            a.clone(),
            serde_json::from_value::<NewBot>(
                json!({"name":"Claude Bot","provider":" claude ","project":d.path()}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(claude_bot["provider"], "claude");
        assert!(claude_bot["vendor"].is_null());

        let opencode_bot = create(
            a.clone(),
            serde_json::from_value::<NewBot>(
                json!({"name":"OpenCode Bot","provider":"opencode","project":d.path()}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(opencode_bot["provider"], "opencode");

        let vendor_bot = create(
            a.clone(),
            serde_json::from_value::<NewBot>(
                json!({"name":"Vendor Bot","provider":"claude","vendor":"deepseek","project":d.path()}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(vendor_bot["provider"], "claude");
        assert_eq!(vendor_bot["vendor"], "deepseek");
        assert_eq!(vendor_bot["model"], "deepseek-v4");

        let bad_provider = create(
            a.clone(),
            serde_json::from_value::<NewBot>(
                json!({"name":"Bad Engine","provider":"not-an-engine","project":d.path()}),
            )
            .unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_provider.0, StatusCode::BAD_REQUEST);
        assert_eq!(bad_provider.1, "未知的引擎");

        let wrong_vendor = create(
            a.clone(),
            serde_json::from_value::<NewBot>(
                json!({"name":"Wrong Vendor","provider":"codex","vendor":"deepseek","project":d.path()}),
            )
            .unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(wrong_vendor.0, StatusCode::BAD_REQUEST);
        assert_eq!(wrong_vendor.1, "这个供应商用的是另一个 CLI");

        let vendor_only = create(
            a.clone(),
            serde_json::from_value::<NewBot>(
                json!({"name":"Vendor Only","vendor":"deepseek","project":d.path()}),
            )
            .unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(vendor_only.0, StatusCode::BAD_REQUEST);
        assert_eq!(vendor_only.1, "选择模型供应商时必须指定引擎");
    }

    #[test]
    fn main_greeting_labels_resolve_in_all_supported_languages() {
        for (_, text) in MAIN_GREETINGS {
            for language in ["ja", "en"] {
                let words = settings::dictionary(language);
                let mut rest = text;
                while let Some(start) = rest.find('{') {
                    let len = rest[start..].find('}').expect("closed");
                    let label = &rest[start + 1..start + len];
                    assert!(words["ui"][label].is_string(), "{language} has no {label}");
                    rest = &rest[start + len + 1..];
                }
            }
        }
        assert!(main_greeting("zh").contains("「资料空间」"));
        assert!(main_greeting("ja").contains("「新規」"));
        assert!(main_greeting("en").contains("**New**"));
        assert!(main_greeting("fr").contains("**Nouveau**"));
    }

    #[tokio::test]
    async fn main_bot_greets_once_after_language_is_set_and_skips_existing_chats() {
        let dir = tempfile::tempdir().unwrap();
        let c = Connection::open_in_memory().unwrap();
        init_db(&c).unwrap();
        let mut a = app(c);
        a.workspace_root = Arc::new(dir.path().join("bot-workspaces"));
        ensure_main(&a).await.unwrap();
        let main_id = main_bot(&a.db.lock().unwrap()).unwrap().unwrap();

        // Wait until language is chosen.
        welcome_main(&a).await.unwrap();
        let count = || -> i64 {
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM bot_messages WHERE bot_id=?1",
                    [&main_id],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(count(), 0);

        settings::set_language(&a.db.lock().unwrap(), "zh").unwrap();
        welcome_main(&a).await.unwrap();
        assert_eq!(count(), 1);
        // Repeated calls never duplicate the greeting.
        welcome_main(&a).await.unwrap();
        assert_eq!(count(), 1);

        let everything = serde_json::from_value(json!({})).unwrap();
        let Json(chat) = bot_workbench::chat(State(a.clone()), Path(main_id), Query(everything))
            .await
            .unwrap();
        let entries = chat["entries"].as_array().unwrap();
        assert!(entries.iter().all(|e| e["kind"] != "user_message"));
        let said: Vec<&str> = entries
            .iter()
            .filter_map(|e| e["event"]["data"]["item"]["text"].as_str())
            .collect();
        assert!(
            said.len() == 1 && said[0].contains("「资料空间」"),
            "{said:?}"
        );

        // Existing main Bot with prior history is never given a belated greeting.
        let dir2 = tempfile::tempdir().unwrap();
        let c2 = Connection::open_in_memory().unwrap();
        init_db(&c2).unwrap();
        let mut a2 = app(c2);
        a2.workspace_root = Arc::new(dir2.path().join("bot-workspaces"));
        ensure_main(&a2).await.unwrap();
        let main2 = main_bot(&a2.db.lock().unwrap()).unwrap().unwrap();
        {
            let mut db = a2.db.lock().unwrap();
            bot_workbench::remark(&a2, &mut db, &main2, 0, "已有消息", None).unwrap();
            settings::set_language(&db, "en").unwrap();
        }
        welcome_main(&a2).await.unwrap();
        let count2: i64 = a2
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM bot_messages WHERE bot_id=?1",
                [&main2],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count2, 1);
    }

    proptest::proptest! {
        #[test]
        fn display_text_never_surfaces_truncated_or_empty_payloads(
            result in proptest::option::of(".{0,40}"),
            text in proptest::option::of(".{0,40}"),
            item_text in proptest::option::of(".{0,40}"),
            content_text in proptest::option::of(".{0,40}"),
            truncated in proptest::bool::ANY,
        ) {
            let mut obj = serde_json::Map::new();
            if truncated {
                obj.insert("truncated".into(), json!(true));
            }
            if let Some(r) = &result {
                obj.insert("result".into(), json!(r));
            }
            if let Some(t) = &text {
                obj.insert("text".into(), json!(t));
            }
            if let Some(it) = &item_text {
                obj.insert("item".into(), json!({"text": it}));
            }
            if let Some(ct) = &content_text {
                obj.insert("message".into(), json!({"content": [{"type": "text", "text": ct}]}));
            }
            let out = display_text(&Value::Object(obj));
            if truncated {
                proptest::prop_assert_eq!(out, None);
            } else if let Some(s) = out {
                proptest::prop_assert!(!s.is_empty());
            }
        }

        #[test]
        fn valid_choice_accepts_tilde_aliases_and_rejects_cli_flags_or_shell_metachars(
            raw in "\\PC{0,150}",
            alias in "[A-Za-z0-9._:/@\\[\\]~][A-Za-z0-9._:/@\\[\\]\\-~]{0,63}",
        ) {
            proptest::prop_assert!(valid_choice(&alias), "alias should be valid: {alias:?}");
            proptest::prop_assert!(valid_choice(&format!("~{alias}")), "tilde-prefixed alias should be valid");
            let expected = !raw.is_empty()
                && raw.len() <= 128
                && !raw.starts_with('-')
                && raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:/@[]-~".contains(&b));
            proptest::prop_assert_eq!(valid_choice(&raw), expected, "raw={:?}", raw);
        }
    }
}
