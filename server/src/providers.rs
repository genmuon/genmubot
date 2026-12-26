//! What each CLI can run, whether it is signed in, the model vendors the owner has added, and
//! what the owner chose for each of them: its preferred model and which models stay out of the way.
//! No model is called here: Claude answers over its control protocol, Codex from its own files or
//! its app server. Vendor keys are managed per machine. A deliberate copy uses the selected
//! machine's authenticated work-computer connection.
use super::*;
use axum::extract::OriginalUri;
use rusqlite::OptionalExtension;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

mod discovery;
mod node_vendors;
mod vendors;

#[cfg(not(windows))]
pub use discovery::computer_cli_environment;
#[cfg(not(windows))]
pub(crate) use discovery::machine_command;
#[cfg(windows)]
pub use discovery::windows_cursor_script;
#[cfg(windows)]
pub use discovery::windows_opencode_ready;
#[cfg(windows)]
pub use discovery::windows_setup_cli;
use discovery::*;
pub(crate) use discovery::{antigravity_command, antigravity_models, antigravity_turn_signed_out};
pub use discovery::{claude_control, cli, codex_control, prefer_private_free_model, signed_in};
pub use discovery::{
    codex_config, computer_codex_auth_store, machine_cli_environment, machine_subscription,
};
pub use node_vendors::{
    import as import_node_keys, node_launch, node_turn, synced as synced_node_keys, NodeContext,
};
use node_vendors::{sync_candidates, SyncRequest};
#[cfg(unix)]
pub use node_vendors::{SyncRequest as TeamSyncRequest, SyncVendor};
pub(crate) use vendors::adaptive_claude;
use vendors::*;
#[cfg(unix)]
pub use vendors::{
    company_custom_vendor_row, company_vendor_row, probe_company_custom_vendor,
    probe_company_vendor,
};
pub use vendors::{
    company_key, company_keys, is_key_optional_vendor, is_local_vendor, reset_node_vendor,
    CompanyVendorCatalogue, OPENCODE_CONSOLE,
};
pub use vendors::{
    create_vendor, delete_vendor, forget_company_keys, key_outcome, launch_vendor, presets,
    update_vendor, vendor_engine, vendor_exists, vendor_name, VendorForm,
};
pub(crate) use vendors::{custom_api_base, keyed_vendors, GOOGLE, VERTEX};
pub(crate) use vendors::{launch_model_vendor, prepare_gemini, resolve_vendor, saved_vendor};
#[cfg(test)]
pub use vendors::{LMSTUDIO, OLLAMA};

const MAX_VENDOR_MODELS: usize = 1000;
pub(crate) const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const INSTALL_NODE_OWNER: &str = "只有设备所有者能安装这里的 CLI。";
/// A team sandbox runs OpenCode only on the company's OpenCode models (`runner::run`).
pub const TEAM_OPENCODE_COMPANY_ONLY: &str =
    "团队服务器上的 OpenCode 只能用管理员开放的 OpenCode 模型";
pub const TEAM_OPENCODE_NODE_UNAVAILABLE: &str =
    "此执行节点暂不能用 OpenCode 运行团队 Bot，请选择主服务器。";
#[cfg(windows)]
pub const WINDOWS_OPENCODE_MODEL: &str = "opencode/deepseek-v4.1-flash-free";

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS model_vendors(id TEXT PRIMARY KEY,name TEXT NOT NULL,engine TEXT NOT NULL,base_url TEXT NOT NULL,models TEXT NOT NULL,error TEXT,efforts TEXT,fast INTEGER NOT NULL DEFAULT 0,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));CREATE TABLE IF NOT EXISTS provider_choices(id TEXT PRIMARY KEY,preferred TEXT,hidden TEXT NOT NULL DEFAULT '[]',added TEXT NOT NULL DEFAULT '[]');CREATE TABLE IF NOT EXISTS computer_provider_choices(computer TEXT NOT NULL,id TEXT NOT NULL,preferred TEXT,hidden TEXT NOT NULL DEFAULT '[]',added TEXT NOT NULL DEFAULT '[]',PRIMARY KEY(computer,id));")
}
fn model(id: Value, name: Value, description: Value, efforts: Value, speeds: Value) -> Value {
    let mut row = json!({});
    row["id"] = id;
    row["name"] = name;
    row["description"] = description;
    row["efforts"] = efforts;
    row["speeds"] = speeds;
    row
}
/// Omission follows the provider. Only position its thumb when the advertised
/// default is also on the effective (possibly restricted) scale.
fn with_default_effort(mut row: Value, default: Option<&str>) -> Value {
    if let Some(level) = default.filter(|&level| {
        row["efforts"]
            .as_array()
            .is_some_and(|choices| choices.iter().any(|v| v == level))
    }) {
        row["default_effort"] = json!(level);
    }
    row
}
/// One result for both the computer's own page and its owner's remote view.
#[derive(Clone, Default)]
struct Found {
    checked: Option<Instant>,
    signed_in: Option<bool>,
    subscription: Option<bool>,
    /// Unchecked on a personal listing. A checked None is a failed config probe,
    /// not a reason to drop an otherwise valid personal login.
    machine_store: Option<Option<&'static str>>,
    account: Option<String>,
    models: Vec<Value>,
}
impl Found {
    fn status(&self, id: &str, machine: bool) -> Option<bool> {
        if machine && matches!(id, "codex" | "claude") {
            Some(self.signed_in == Some(true) && self.subscription == Some(true))
        } else {
            self.signed_in
        }
    }
}
/// What the CLIs said last. The page shows it at once instead of waiting for the slowest CLI,
/// which takes seconds on Windows and up to its time limit when it cannot answer.
#[derive(Default)]
struct Heard {
    /// Moves on at every `forget_models`: answers asked for before a sign-in or an install
    /// started are not kept.
    era: u64,
    found: BTreeMap<String, Found>,
    models: BTreeMap<&'static str, (Instant, Vec<Value>)>,
    antigravity_login: cli_setup::AntigravityLogin,
    logins: BTreeMap<String, CliLogin>,
}

/// A CLI may still report an account or list cached models after a turn could not authenticate.
#[derive(Default, Clone, Copy)]
struct CliLogin {
    generation: u64,
    unconfirmed: bool,
}

impl Heard {
    fn check_antigravity(&mut self, modified: cli_setup::AntigravityLogin) {
        if self.antigravity_login != modified {
            self.antigravity_login = modified;
            self.invalidate_cli("antigravity");
        }
    }

    fn invalidate_cli(&mut self, id: &str) {
        self.era += 1;
        self.found.remove(id);
        self.models.remove(id);
    }
}
/// What one person's CLIs said and who is asking them now. Each person has their own.
#[derive(Default)]
pub struct Probes {
    heard: Mutex<Heard>,
    /// Per-vendor monotonic config version, bumped whenever a vendor's row or key changes.
    /// Kept outside `Heard` so `forget()` never resets it; guards `key_outcome` against stale runs.
    vendor_versions: Mutex<BTreeMap<String, u64>>,
    /// One round of asking at a time. A listing with nothing to show waits for the round already
    /// asking (the one at startup) instead of starting another: Codex asks one at a time, so a
    /// second round would wait for the first one's time limit and then for its own.
    round: Arc<tokio::sync::Mutex<()>>,
    row_ready: tokio::sync::Notify,
    /// Two Codex app servers starting at once on a fresh home fight over its state; one at a time.
    pub codex: tokio::sync::Mutex<()>,
    /// Coalesce concurrent `agy models` readiness probes so a turn preflight and a status poll
    /// share one fresh check instead of spawning duplicate `agy` processes.
    pub antigravity: tokio::sync::Mutex<()>,
    copy_turns: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
}
impl Probes {
    /// Read what to send after the turn starts, so a later save refreshes the copy in order.
    pub async fn copying(&self, computer: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let turn = self
            .copy_turns
            .lock()
            .unwrap()
            .entry(computer.to_owned())
            .or_default()
            .clone();
        turn.lock_owned().await
    }

    pub(super) fn vendor_version(&self, id: &str) -> u64 {
        self.vendor_versions
            .lock()
            .unwrap()
            .get(id)
            .copied()
            .unwrap_or(0)
    }
    pub(super) fn bump_vendor_version(&self, id: &str) {
        let mut map = self.vendor_versions.lock().unwrap();
        let entry = map.entry(id.to_owned()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    /// A change to one CLI must not make sign-in wait for every other program again.
    pub(crate) fn forget_cli(&self, provider: &str) {
        self.finish_setup(provider, true);
    }

    pub(crate) fn finish_setup(&self, id: &str, confirmed: bool) {
        let mut heard = self.heard.lock().unwrap();
        heard.invalidate_cli(id);
        let login = heard.logins.entry(id.to_owned()).or_default();
        login.generation += 1;
        if confirmed {
            login.unconfirmed = false;
        }
    }

    fn login(&self, id: &str) -> CliLogin {
        self.heard
            .lock()
            .unwrap()
            .logins
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn login_generation(&self, id: &str) -> u64 {
        self.login(id).generation
    }

    pub(crate) fn login_unconfirmed(&self, id: &str) -> bool {
        self.login(id).unconfirmed
    }

    /// Ignore a turn that started before a new login. Ordinary background probes cannot
    /// dismiss a failed authentication. A successful turn can, including after a terminal login.
    pub(crate) fn record_login(&self, id: &str, generation: u64, unconfirmed: bool) -> bool {
        let mut heard = self.heard.lock().unwrap();
        let login = heard.logins.entry(id.to_owned()).or_default();
        if login.generation != generation || login.unconfirmed == unconfirmed {
            return false;
        }
        login.unconfirmed = unconfirmed;
        heard.invalidate_cli(id);
        true
    }

    pub fn forget(&self) {
        let mut heard = self.heard.lock().unwrap();
        heard.era += 1;
        heard.found.clear();
        heard.models.clear();
    }
    #[cfg(test)]
    pub fn remember_models(&self, provider: &'static str, models: Vec<Value>) {
        self.heard
            .lock()
            .unwrap()
            .models
            .insert(provider, (Instant::now(), models));
    }
}
/// Answers this old are asked for again in the background; the next listing shows the new ones.
/// Short, so a sign-in made in a terminal shows while the providers page reads every 3 seconds.
const RECHECK: Duration = Duration::from_secs(5);

fn usable(a: &App, provider: &Value) -> Option<String> {
    let id = provider["id"].as_str()?;
    (provider["installed"] == true && provider["enabled"] == true && !a.cli.upgrading(id))
        .then(|| id.to_owned())
}
pub(crate) async fn setup_signed_in(a: &App, id: &str, machine: bool) -> Option<bool> {
    if machine && matches!(id, "codex" | "claude") {
        desktop_login(a, id).await.status(id, true)
    } else {
        signed_in(a, id).await
    }
}

async fn ask(a: &App, id: &str) -> Found {
    let p = &*a.probes;
    if a.desktop_primary.is_some() && matches!(id, "codex" | "claude") {
        let models = async {
            if id == "claude" {
                remembered(p, "claude", claude_models(a)).await
            } else {
                codex_models_now(a).await
            }
        };
        let (login, models) = tokio::join!(desktop_login(a, id), models);
        return Found { models, ..login };
    }
    let (signed_in, account, models) = match id {
        "claude" => {
            let (account, models) =
                tokio::join!(claude_account(a), remembered(p, "claude", claude_models(a)));
            (account.0, account.1, models)
        }
        "codex" => {
            let (login, models) = tokio::join!(signed_in(a, id), codex_models_now(a));
            (login, None, models)
        }
        "cursor" => {
            let (account, models) =
                tokio::join!(cursor_account(a), remembered(p, "cursor", cursor_models(a)));
            // Clients treat an unknown catalog status as a selectable model source.
            (Some(account.0 == Some(true)), account.1, models)
        }
        "antigravity" => {
            let models = cached_antigravity_models(a).await;
            (Some(!models.is_empty()), None, models)
        }
        "opencode" => {
            let (account, models) = tokio::join!(
                opencode_account(a),
                remembered(p, "opencode", opencode_models(a))
            );
            (Some(!cfg!(windows) || !models.is_empty()), account, models)
        }
        _ => (None, None, Vec::new()),
    };
    Found {
        signed_in,
        account,
        models,
        ..Default::default()
    }
}
/// Reuse recent answers only while the last check is fresh.
/// Called holding `round`. An intervening sign-in invalidates either kind of pass.
async fn ask_all(
    a: &App,
    ids: &[String],
    machine: bool,
    refresh: bool,
) -> Option<BTreeMap<String, Found>> {
    let (era, mut found) = {
        let heard = a.probes.heard.lock().unwrap();
        let ready = if refresh {
            BTreeMap::new()
        } else {
            recent(&heard, ids, Instant::now())
        };
        (heard.era, ready)
    };
    let fresh =
        futures_util::future::join_all(ids.iter().filter(|id| !found.contains_key(*id)).map(
            |id| async move {
                let answer = ask(a, id).await;
                let mut heard = a.probes.heard.lock().unwrap();
                if heard.era == era {
                    // Publish this row now. The complete round gets its own freshness
                    // window on completion so waiters never restart a slow round.
                    heard.found.insert(
                        id.clone(),
                        Found {
                            checked: Some(Instant::now()),
                            ..answer.clone()
                        },
                    );
                    a.probes.row_ready.notify_waiters();
                }
                (id.clone(), answer)
            },
        ))
        .await;
    found.extend(fresh);
    if machine && needs_store(&found, ids) {
        let store = machine_codex_store(a).await;
        if let Some(login) = found.get_mut("codex") {
            login.machine_store = Some(store);
        }
    }
    keep(
        &mut a.probes.heard.lock().unwrap(),
        era,
        &found,
        Instant::now(),
    )
    .then_some(found)
}
fn keep(heard: &mut Heard, era: u64, found: &BTreeMap<String, Found>, now: Instant) -> bool {
    if heard.era != era {
        return false;
    }
    heard.found = found.clone();
    for answer in heard.found.values_mut() {
        answer.checked.get_or_insert(now);
    }
    true
}
fn recent(heard: &Heard, ids: &[String], now: Instant) -> BTreeMap<String, Found> {
    ids.iter()
        .filter_map(|id| {
            let answer = heard.found.get(id)?;
            (now.saturating_duration_since(answer.checked?) < RECHECK)
                .then(|| (id.clone(), answer.clone()))
        })
        .collect()
}
fn reuse(heard: &Heard, ids: &[String], now: Instant) -> Option<BTreeMap<String, Found>> {
    let found = recent(heard, ids, now);
    (found.len() == ids.len()).then_some(found)
}
fn needs_store(found: &BTreeMap<String, Found>, ids: &[String]) -> bool {
    ids.iter().any(|id| id == "codex")
        && found.get("codex").is_some_and(|login| {
            login.machine_store.is_none() && login.status("codex", true) == Some(true)
        })
}

/// A remote page may be read only once after a node switch. Share a live
/// check with other readers instead of returning the expired result to the first.
async fn answers(
    a: &App,
    ids: &[String],
    machine: bool,
    preview: Option<u8>,
) -> BTreeMap<String, Found> {
    let p = &a.probes;
    if ids.iter().any(|id| id == "antigravity") {
        let modified = cli_setup::antigravity_login_times(a);
        p.heard.lock().unwrap().check_antigravity(modified);
    }
    let fresh = || {
        reuse(&p.heard.lock().unwrap(), ids, Instant::now())
            .filter(|found| !machine || !needs_store(found, ids))
    };
    if let Some(found) = fresh() {
        return found;
    }
    if let Some(previous) = preview {
        // Only the settings page may show a partial catalogue. Leave the same round
        // running for the full read, even if this window closes or changes nodes.
        if let Ok(round) = p.round.clone().try_lock_owned() {
            let a = a.clone();
            let ids = ids.to_owned();
            tokio::spawn(async move {
                let _round = round;
                probe_round(&a, &ids, machine).await;
            });
        }
        let ready = || {
            let mut ready = recent(&p.heard.lock().unwrap(), ids, Instant::now());
            if machine && needs_store(&ready, ids) {
                ready.remove("codex");
            }
            ready
        };
        if previous == 0 {
            // Coalesce fast answers on first paint. Follow-ups wait for progress
            // or for this round to finish, without a timer or a new CLI process.
            let _ = tokio::time::timeout(Duration::from_millis(100), p.round.lock()).await;
            return ready();
        }
        loop {
            let changed = p.row_ready.notified();
            let rows = ready();
            if ids.len() - rows.len() < usize::from(previous) {
                return rows;
            }
            tokio::select! {
                _ = changed => {},
                _ = p.round.lock() => return ready(),
            }
        }
    }
    let _round = p.round.lock().await;
    if let Some(found) = fresh() {
        return found;
    }
    probe_round(a, ids, machine).await
}
async fn probe_round(a: &App, ids: &[String], machine: bool) -> BTreeMap<String, Found> {
    match ask_all(a, ids, machine, false).await {
        Some(found) => found,
        // Sign-in or installation finished while the first round was still asking.
        None => ask_all(a, ids, machine, true).await.unwrap_or_default(),
    }
}
/// Whether each CLI said it was signed in when last asked, without asking again.
pub fn signed_in_lately(p: &Probes, id: &str) -> Option<bool> {
    let heard = p.heard.lock().unwrap();
    let signed_in = heard.found.get(id)?.signed_in;
    if signed_in == Some(true) && heard.logins.get(id).is_some_and(|login| login.unconfirmed) {
        return None;
    }
    signed_in
}
/// At startup, so the first time the page opens it does not wait either.
pub fn warm(a: &App) {
    let a = a.clone();
    tokio::spawn(async move {
        // Share the terminal PATH barrier and one login probe with the first foreground read.
        engines(&a, false, None).await;
    });
}
fn login_target(remote: bool) -> cli_setup::LoginTarget {
    if remote {
        cli_setup::LoginTarget::Remote
    } else {
        cli_setup::LoginTarget::Local
    }
}

/// Managing one's own models: engines, their sign-ins and upgrades, keys and what is hidden. A
/// team member has none of it, since their models are the company's ([`team::company_models`]),
/// so for them these routes are not there at all.
pub fn management(a: &App) -> Router<App> {
    Router::new()
        .route("/api/providers/{id}", axum::routing::patch(provider_choices))
        // With `?computer=`, the CLI's install, sign-in and upgrade happen on that desktop.
        .route(
            "/api/providers/{id}/install",
            post(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri, id: Path<String>,
                node: Option<axum::Extension<hooks::WorkSide>>, peer: Option<axum::Extension<crate::hooks::Peer>>| async move {
                match there(&a, on, &uri, "POST", None).await {
                    Some(answer) => answer,
                    None => cli_setup::install_now(&a, &id, login_target(node.is_some() || peer.is_some())).into_response(),
                }
            }),
        )
        .route(
            "/api/cli-updates",
            post(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri| async move {
                match there(&a, on, &uri, "POST", None).await {
                    Some(answer) => answer,
                    None => cli_setup::upgrade(State(a)).await.into_response(),
                }
            }),
        )
        .route(
            "/api/providers/{id}/login",
            post(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri, id: Path<String>,
                node: Option<axum::Extension<hooks::WorkSide>>, peer: Option<axum::Extension<crate::hooks::Peer>>| async move {
                match there(&a, on, &uri, "POST", None).await {
                    Some(answer) => answer,
                    None => {
                        crate::service::wait_terminal_path().await;
                        cli_setup::sign_in_now(&a, &id, login_target(node.is_some() || peer.is_some())).into_response()
                    }
                }
            }),
        )
        .route(
            "/api/providers/{id}/logout",
            post(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri, id: Path<String>| async move {
                match there(&a, on, &uri, "POST", None).await {
                    Some(answer) => answer,
                    None => cli_setup::logout(State(a), id).await.into_response(),
                }
            }),
        )
        .route(
            "/api/providers/{id}/uninstall",
            post(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri, id: Path<String>| async move {
                match there(&a, on, &uri, "POST", None).await {
                    Some(answer) => answer,
                    None => cli_setup::uninstall(State(a), id).await.into_response(),
                }
            }),
        )
        .route(
            "/api/providers/opencode/login/key",
            post(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri, Json(body): Json<Value>| async move {
                if let Some(answer) = there(&a, on, &uri, "POST", Some(body.clone())).await {
                    return answer;
                }
                match serde_json::from_value(body) {
                    Ok(form) => cli_setup::save_opencode_key(&a, Json(form)).await.into_response(),
                    Err(_) => bad("API Key 无效").into_response(),
                }
            }),
        )
        .route(
            "/api/providers/{id}/login/code",
            post(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri, id: Path<String>, Json(body): Json<Value>| async move {
                if let Some(answer) = there(&a, on, &uri, "POST", Some(body.clone())).await {
                    return answer;
                }
                match serde_json::from_value(body) {
                    Ok(form) => cli_setup::submit_code(State(a), id, Json(form)).await.into_response(),
                    Err(_) => bad("登录码无效").into_response(),
                }
            }),
        )
        .route(
            "/api/providers/{id}/job",
            axum::routing::delete(|State(a): State<App>, Query(on): Query<On>, OriginalUri(uri): OriginalUri, id: Path<String>| async move {
                match there(&a, on, &uri, "DELETE", None).await {
                    Some(answer) => answer,
                    None => cli_setup::cancel(State(a), id).await.into_response(),
                }
            }),
        )
        .route("/api/providers/{id}/default", post(choose_default))
        .route("/api/providers/sync-keys", post(copy_keys))
        .merge(node_vendor_management())
        .route_layer(middleware::from_fn_with_state(
            a.clone(),
            |State(a): State<App>, request: axum::extract::Request, next: Next| async move {
                if a.hooks.policy().company_models(&a) {
                    return ApiError(StatusCode::NOT_FOUND, "未知的 API 地址".into())
                        .into_response();
                }
                next.run(request).await
            },
        ))
}
/// Vendor credentials forwarded through a node context are scoped to the selected team.
pub fn node_vendor_management() -> Router<App> {
    Router::new()
        .route("/api/vendors", post(vendor_create))
        .route(
            "/api/vendors/{id}",
            axum::routing::patch(vendor_update).delete(vendor_delete),
        )
}

pub async fn isolated_node_vendor_choices(
    State(a): State<App>,
    Path(id): Path<String>,
    axum::Extension(node): axum::Extension<NodeContext>,
    Json(choices): Json<ProviderChoices>,
) -> ApiResult {
    if runner::known(&id) {
        // A CLI's model choices are this computer's, wherever they are made.
        return with_machine_owner(&a, &node, || {
            write_choices(&a.db.lock().unwrap(), &id, choices)?;
            Ok(Json(json!({ "id": id })))
        });
    }
    node_vendors::choices(&a, &node, &id, choices)
}

async fn provider_choices(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(on): Query<On>,
    node: Option<axum::Extension<NodeContext>>,
    Json(choices): Json<ProviderChoices>,
) -> ApiResult {
    if !runner::known(&id) {
        if let Some(computer) = on.computer.as_ref() {
            return node_request(
                &a,
                computer,
                "PATCH",
                &format!("/api/providers/{id}"),
                json!(choices),
            )
            .await;
        }
        if let Some(node) = node {
            return node_vendors::choices(&a, &node, &id, choices);
        }
    }
    set_choices(State(a), Path(id), Query(on), Json(choices)).await
}

async fn vendor_create(
    State(a): State<App>,
    Query(on): Query<On>,
    node: Option<axum::Extension<NodeContext>>,
    Json(form): Json<VendorForm>,
) -> ApiResult {
    if let Some(computer) = on.computer {
        return node_request(&a, &computer, "POST", "/api/vendors", json!(form)).await;
    }
    if let Some(node) = node {
        return node_vendors::save(&a, &node, Uuid::new_v4().to_string(), form).await;
    }
    create_vendor(State(a), Json(form)).await
}

async fn vendor_update(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(on): Query<On>,
    node: Option<axum::Extension<NodeContext>>,
    Json(form): Json<VendorForm>,
) -> ApiResult {
    if let Some(computer) = on.computer {
        let saved = node_request(
            &a,
            &computer,
            "PATCH",
            &format!("/api/vendors/{id}"),
            json!(form),
        )
        .await?;
        // Saved there for that computer alone: not a copy of the primary's any more.
        forget_copy(&a, &copy_note(&computer, &id));
        return Ok(saved);
    }
    if let Some(node) = node {
        return node_vendors::save(&a, &node, id, form).await;
    }
    let saved = update_vendor(State(a.clone()), Path(id), Json(form)).await?;
    // Each of the owner's computers that is here now; one that is away gets it when it is back.
    for (computer, _, online) in a.computers.desktops() {
        if online {
            let a = a.clone();
            tokio::spawn(async move { refresh_copies(&a, &computer).await });
        }
    }
    Ok(saved)
}

async fn vendor_delete(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(on): Query<On>,
    node: Option<axum::Extension<NodeContext>>,
) -> ApiResult {
    if let Some(computer) = on.computer {
        let reply = node_request(
            &a,
            &computer,
            "DELETE",
            &format!("/api/vendors/{id}"),
            Value::Null,
        )
        .await?;
        reset_node_vendor(&a.db(), &computer, &id)?;
        forget_copy(&a, &copy_note(&computer, &id));
        return Ok(reply);
    }
    if let Some(node) = node {
        return node_vendors::delete(&a, &node, &id);
    }
    let deleted = delete_vendor(State(a.clone()), Path(id.clone())).await?;
    // The copies stay where they are, as before. They stop following a vendor that is gone,
    // also if one with the same name is added later.
    let _ = a.db().execute(
        "DELETE FROM app_settings WHERE key GLOB 'vendor-copy:*:'||?1",
        [&id],
    );
    Ok(deleted)
}

pub async fn node_request(
    a: &App,
    computer: &str,
    method: &str,
    path: &str,
    body: Value,
) -> ApiResult {
    node_request_for(
        a,
        computer,
        None,
        method,
        path,
        body,
        #[cfg(unix)]
        None,
    )
    .await
}

pub async fn node_request_for(
    a: &App,
    computer: &str,
    owner: Option<String>,
    method: &str,
    path: &str,
    body: Value,
    #[cfg(unix)] requester: Option<hooks::ProviderRequester>,
) -> ApiResult {
    if !node_vendors::valid_id(computer) {
        return Err(bad("没有这个执行节点"));
    }
    let deleting = (method == "DELETE")
        .then(|| path.strip_prefix("/api/vendors/"))
        .flatten();
    if deleting.is_some_and(|id| !node_vendors::valid_id(id)) {
        return Err(unknown("找不到这个供应商"));
    }
    let entered = body["api_key"]
        .as_str()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let request = json!({"method":method,"path":path,"body":body});
    // A named-node save may need several region probes. Both editions use the existing
    // work-computer ask budget, while reads and a key copy keep their shorter budget.
    let (status, reply) = a
        .hooks
        .execution()
        .provider_ask(
            a,
            computer,
            owner,
            request,
            #[cfg(unix)]
            requester,
        )
        .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    if status.is_success() {
        if deleting.is_some_and(|id| reply["id"] != id || reply["deleted"] != true) {
            return Err(ApiError(StatusCode::BAD_GATEWAY, "没能删除".into()));
        }
        let mut public = serde_json::Map::new();
        for field in [
            "id",
            "name",
            "engine",
            "base_url",
            "models",
            "has_key",
            "key_optional",
            "error",
            "preferred",
            "hidden",
            "added",
            "can_fast",
            "fast",
            "efforts",
            "speeds",
            "deleted",
        ] {
            if let Some(value) = reply
                .get(field)
                .filter(|value| entered.is_none_or(|key| !value.to_string().contains(key)))
            {
                public.insert(field.into(), value.clone());
            }
        }
        let row = Value::Object(public);
        if let Some(id) = path.strip_prefix("/api/vendors/").filter(|id| {
            method == "PATCH"
                && node_vendors::valid_id(id)
                && row["id"] == *id
                && row["error"].is_null()
        }) {
            if let (Some(engine), Some(listed)) = (row["engine"].as_str(), row["models"].as_array())
            {
                apply_node_changes(a, computer, id, engine, listed, &reply["changes"][id])?;
            }
        }
        Ok(Json(row))
    } else {
        Err(ApiError(
            status,
            reply["error"]
                .as_str()
                .filter(|error| entered.is_none_or(|key| !error.contains(key)))
                .unwrap_or("读取节点模型供应商失败")
                .into(),
        ))
    }
}

async fn copy_keys(State(a): State<App>, Json(asked): Json<SyncRequest>) -> ApiResult {
    asked.checked()?;
    // A team copy goes through the team entry, which authorizes both sides and owns the keys.
    if a.hooks.policy().in_team(&a) || asked.api_key.is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "只有管理员能管理团队".into(),
        ));
    }
    let _turn = a.probes.copying(&asked.computer).await;
    let vendors = sync_candidates(&a, &asked.vendors)?;
    copy_own(&a, &asked.computer, vendors).await
}

/// Where the primary notes a copy it made: the digest that went to that computer, never a key.
/// Only a noted copy is ever refreshed without being asked.
fn copy_note(computer: &str, vendor: &str) -> String {
    format!("vendor-copy:{computer}:{vendor}")
}

fn forget_copy(a: &App, note: &str) {
    let _ = a
        .db()
        .execute("DELETE FROM app_settings WHERE key=?1", [note]);
}

/// The owner's own vendors, as they are now, to one of the owner's own computers.
async fn copy_own(
    a: &App,
    computer: &str,
    mut vendors: Vec<node_vendors::SyncVendor>,
) -> ApiResult {
    let account = a.hooks.policy().account(a);
    let sent: Vec<_> = vendors
        .iter()
        .map(|vendor| (copy_note(computer, &vendor.id), vendor.synced.clone()))
        .collect();
    for vendor in &mut vendors {
        vendor.api_key = a
            .connectors
            .store
            .resolve(a, &vendor.api_key)
            .await
            .map_err(bad)?;
    }
    if a.hooks.policy().account(a) != account {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "主服务器会话已结束".into(),
        ));
    }
    let copied = copy_node_keys(
        a,
        computer,
        None,
        vendors,
        #[cfg(unix)]
        None,
    )
    .await?;
    let c = a.db();
    for (note, digest) in sent {
        settings::set(&c, &note, &digest.unwrap_or_default())?;
    }
    Ok(copied)
}

/// A copy the owner made from this primary follows it: sent again after its vendor is saved
/// here, and when a computer that was away is back ([`caught_up`]). Only to a computer the
/// primary noted a copy for, and only while that computer says it still holds one: a vendor
/// saved there with a key of its own is left alone, and so is a computer that never got a copy.
pub async fn refresh_copies(a: &App, computer: &str) {
    // A team's copies are made through its entry, by an administrator.
    if a.hooks.policy().in_team(a) {
        return;
    }
    let _turn = a.probes.copying(computer).await;
    let notes = copy_note(computer, "");
    let noted: Vec<(String, String)> = {
        let c = a.db();
        let Ok(mut q) = c.prepare(
            "SELECT substr(key,length(?1)+1),value FROM app_settings WHERE substr(key,1,length(?1))=?1",
        ) else {
            return;
        };
        let rows = q.query_map([&notes], |r| Ok((r.get(0)?, r.get(1)?)));
        rows.map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    };
    let due: Vec<_> = noted
        .into_iter()
        .filter_map(|(id, sent)| {
            let now = sync_candidates(a, &[id]).ok()?.pop()?;
            (now.synced.as_deref() != Some(sent.as_str())).then_some(now)
        })
        .collect();
    if due.is_empty() {
        return;
    }
    let held = a
        .hooks
        .execution()
        .ask_owned(
            a,
            computer,
            None,
            json!({"method":"GET","path":"/api/providers/node-keys"}),
            Duration::from_secs(25),
            #[cfg(unix)]
            None,
        )
        .await;
    let Ok((200, held)) = held else {
        return;
    };
    for mut vendor in due {
        let note = copy_note(computer, &vendor.id);
        match held[vendor.id.as_str()].as_str() {
            // Its owner gave that computer a key of its own since, or removed the vendor there.
            None => forget_copy(a, &note),
            Some(there) if vendor.synced.as_deref() == Some(there) => {
                let _ = settings::set(&a.db(), &note, there);
            }
            Some(there) => {
                vendor.replaces = Some(there.to_owned());
                let refused = copy_own(a, computer, vec![vendor]).await;
                // Its address there is another one, which only the owner can confirm.
                if refused.is_err_and(|error| error.1 == node_vendors::CHANGED_ADDRESS) {
                    forget_copy(a, &note);
                }
            }
        }
    }
}

/// What a computer missed while it was away, when it is back.
pub async fn caught_up(a: &App, computer: &str) {
    refresh_copies(a, computer).await;
    // What a member chose for the CLIs there ([`set_choices`]).
    if a.hooks.policy().member(a).is_some() && !a.hooks.policy().shared(a) {
        let chosen = saved_on(&a.db(), Some(computer)).unwrap_or_default();
        for (id, choices) in chosen {
            let request =
                json!({"method":"PATCH","path":format!("/api/providers/{id}"),"body":choices});
            let _ = a.hooks.execution().ask(a, computer, request).await;
        }
    }
}

/// Which of a computer's vendors are copies of this primary's, and which of those are old: said
/// in place of the digest that computer keeps.
fn mark_copies(a: &App, vendors: &mut [Value]) {
    for vendor in vendors {
        let Some(synced) = vendor.as_object_mut().and_then(|row| row.remove("synced")) else {
            continue;
        };
        let id = vendor["id"].as_str().unwrap_or_default().to_owned();
        if a.hooks.policy().in_team(a) {
            continue;
        }
        if let Some(now) = sync_candidates(a, &[id]).ok().and_then(|mut now| now.pop()) {
            vendor["stale"] = (now.synced.as_deref() != synced.as_str()).into();
        }
    }
}

pub async fn copy_node_keys(
    a: &App,
    computer: &str,
    owner: Option<String>,
    vendors: Vec<node_vendors::SyncVendor>,
    #[cfg(unix)] requester: Option<hooks::ProviderRequester>,
) -> ApiResult {
    if owner.as_deref().is_some_and(|expected| {
        a.hooks
            .execution()
            .desktop_owner_if(a, computer, |owner, isolated| isolated && owner == expected)
            .is_some()
    }) && vendors
        .iter()
        .any(|vendor| node_vendors::scoped_preset(&vendor.id).is_none())
        && a.computers
            .desktop(computer)
            .is_some_and(|(_, online)| online)
    {
        return Err(bad(node_vendors::SCOPED_VENDOR_ONLY));
    }
    let count = vendors.len();
    let (status, reply) = a
        .hooks
        .execution()
        .ask_owned(
            a,
            computer,
            owner,
            json!({"method":"POST","path":"/api/providers/node-keys","body":vendors}),
            Duration::from_secs(25),
            #[cfg(unix)]
            requester,
        )
        .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    if status.is_success() && reply["copied"] == count {
        for v in &vendors {
            apply_node_changes(
                a,
                computer,
                &v.id,
                &v.engine,
                &v.models,
                &reply["changes"][&v.id],
            )?;
        }
        Ok(Json(json!({"copied":count})))
    } else {
        let status = if status.is_success() {
            StatusCode::BAD_GATEWAY
        } else {
            status
        };
        // The remote reply can contain private data. Only show known, fixed errors.
        let error = match (status, reply["error"].as_str()) {
            (StatusCode::BAD_REQUEST, Some(node_vendors::SCOPED_VENDOR_ONLY)) => {
                node_vendors::SCOPED_VENDOR_ONLY
            }
            (StatusCode::BAD_REQUEST, Some("无效的供应商地址")) => "无效的供应商地址",
            (StatusCode::BAD_REQUEST, Some("API Key 无效")) => "API Key 无效",
            (
                StatusCode::CONFLICT | StatusCode::BAD_REQUEST,
                Some(node_vendors::CHANGED_ADDRESS),
            ) => node_vendors::CHANGED_ADDRESS,
            (StatusCode::INTERNAL_SERVER_ERROR, Some("没能保存"))
            | (
                StatusCode::BAD_REQUEST,
                Some(
                    "Cannot create private credentials file"
                    | "Cannot write credentials"
                    | "Cannot save credentials",
                ),
            ) => "没能保存",
            (StatusCode::UNAUTHORIZED, _) => "主服务器会话已结束",
            (StatusCode::FORBIDDEN, Some("只有管理员能管理团队")) => {
                "只有管理员能管理团队"
            }
            (StatusCode::FORBIDDEN, Some("团队服务器已切换")) => "团队服务器已切换",
            _ => "没能同步供应商 API Key",
        };
        Err(ApiError(status, error.into()))
    }
}
/// A team member's models: the company's key vendors, with what its admins set on them. Nothing
/// of the member's own engines or sign-ins is read.
pub struct CompanyCatalogue {
    vendors: Vec<Value>,
    policy: Option<hooks::ModelPolicy>,
}

impl CompanyCatalogue {
    pub fn revision(&self) -> Option<Uuid> {
        self.policy.as_ref().map(|policy| policy.revision)
    }
    fn default_model(&self) -> Option<hooks::ModelRef> {
        self.policy
            .as_ref()
            .and_then(|policy| policy.default.clone())
            .filter(|model| self.vendor(&model.vendor).is_some())
    }

    fn vendor(&self, id: &str) -> Option<&Value> {
        self.vendors.iter().find(|vendor| vendor["id"] == id)
    }
}

/// The entry assigns canonical UUIDs to custom vendors. A CLI or local service ID is
/// never a custom vendor, even if a workbench has a row by that name.
pub(crate) fn company_custom_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

pub fn company_catalogue(a: &App, c: &Connection) -> rusqlite::Result<CompanyCatalogue> {
    let Some(policy) = a.hooks.policy().model_policy(a) else {
        return Ok(CompanyCatalogue {
            vendors: Vec::new(),
            policy: None,
        });
    };
    let mut vendors = Vec::new();
    for mut vendor in vendor_rows(a, c)? {
        let id = vendor["id"].as_str().unwrap().to_owned();
        if (id == OPENCODE_CONSOLE && a.hooks.execution().team_opencode(a).is_none())
            || is_local_vendor(&id)
            || company_key(a, &id).is_none()
            || !match PRESETS.iter().find(|p| id == p.id) {
                Some(preset) => vendor["engine"] == preset.engine,
                None => {
                    company_custom_id(&id)
                        && matches!(vendor["engine"].as_str(), Some("codex" | "claude"))
                        && vendor["base_url"]
                            .as_str()
                            .is_some_and(|url| clean_url_for(url, &own_loopback_ports(a)).is_ok())
                }
            }
        {
            continue;
        }
        let allowed: BTreeSet<_> = policy
            .allowed
            .iter()
            .filter(|model| model.vendor == id)
            .map(|model| model.model.as_str())
            .collect();
        if allowed.is_empty() {
            continue;
        }
        let default = policy
            .default
            .as_ref()
            .filter(|model| model.vendor == id)
            .map(|model| &model.model);
        // Discovery supplies names and tuning metadata. Only the entry supplies authorized IDs.
        let listed: BTreeSet<_> = vendor["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["id"].as_str())
            .collect();
        let added: Vec<_> = allowed.difference(&listed).copied().collect();
        let choices = json!({"preferred":default,"hidden":[],"added":added});
        add_choices(&mut vendor, Some(&choices));
        vendor["models"]
            .as_array_mut()
            .unwrap()
            .retain(|model| model["id"].as_str().is_some_and(|id| allowed.contains(id)));
        vendor["has_key"] = true.into();
        vendors.push(vendor);
    }
    Ok(CompanyCatalogue {
        vendors,
        policy: Some(policy),
    })
}
/// The CLIs on this computer, whether each is signed in and what it can run: all of the providers
/// page that is the computer's own. Another desktop answers it for work computers.
async fn engines(a: &App, machine: bool, preview: Option<u8>) -> Value {
    // The login shell may take seconds. No CLI can be probed or offered for
    // installation until its location is known, but API settings are independent.
    if preview != Some(0) {
        crate::service::wait_terminal_path().await;
    }
    let locating = preview == Some(0) && !crate::service::terminal_path_known();
    let mut providers = runner::catalog(a);
    let ids: Vec<String> = providers
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|provider| usable(a, provider))
        .collect();
    let mut found = if locating {
        BTreeMap::new()
    } else {
        answers(a, &ids, machine, preview).await
    };
    for provider in providers.as_array_mut().into_iter().flatten() {
        let id = provider["id"].as_str().unwrap_or_default();
        if locating
            || (preview.is_some()
                && !found.contains_key(id)
                && ids.iter().any(|usable| usable == id))
        {
            if locating {
                provider["installed"] = Value::Null;
                provider["installable"] = false.into();
            }
            provider["checking"] = json!(true);
            provider["signed_in"] = Value::Null;
            provider["account"] = Value::Null;
            provider["models"] = json!([]);
            continue;
        }
        let answer = found.remove(id).unwrap_or_default();
        let unconfirmed = provider["installed"] == true && a.probes.login_unconfirmed(id);
        let uninstall_reason = (provider["installed"] == true)
            .then(|| cli_setup::uninstall_reason(a, id))
            .flatten();
        let signed_in = if machine && runner::machine_provider(id) {
            let subscription = answer.machine_subscription(id);
            if let Some(reason) = subscription.reason {
                provider["bots_unavailable"] = reason.into();
            }
            Some(subscription.ready)
        } else {
            answer.status(id, false)
        };
        if let Some(reason) = uninstall_reason {
            provider["uninstall_reason"] = reason.into();
        }
        let Found {
            account, models, ..
        } = answer;
        let (signed_in, account) = if unconfirmed && signed_in != Some(false) {
            provider["login_unconfirmed"] = json!(true);
            (None, None)
        } else {
            (
                signed_in,
                account.filter(|_| !machine || signed_in == Some(true)),
            )
        };
        // Running on its free models with no account: usable, and still offered a sign-in.
        provider["free"] =
            json!(provider["id"] == "opencode" && signed_in == Some(true) && account.is_none());
        provider["signed_in"] = json!(signed_in);
        provider["account"] = json!(account);
        provider["models"] = Value::Array(models);
    }
    providers
}
/// The final job snapshot stops remote polling. If setup invalidated the first
/// read, use the refreshed answers with that snapshot, never the old sign-in.
async fn engines_with_jobs(a: &App, machine: bool, preview: Option<u8>) -> (Value, Vec<Value>) {
    let era = a.probes.heard.lock().unwrap().era;
    let mut providers = engines(a, machine, preview).await;
    let jobs = a.cli.snapshot();
    if a.probes.heard.lock().unwrap().era != era {
        providers = engines(a, machine, preview).await;
    }
    (providers, jobs)
}
/// The preset API vendors a providers page offers.
pub fn preset_catalogue(company: bool) -> Vec<Value> {
    preset_catalogue_for(company, false)
}
/// The preset API vendors for a personal, team, or company providers page.
pub fn preset_catalogue_for(company: bool, team: bool) -> Vec<Value> {
    PRESETS
        .iter()
        .filter(|p| match p.id {
            OPENCODE_CONSOLE => company,
            id if is_local_vendor(id) => !company && !team,
            _ => true,
        })
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "engine": p.engine,
                "keys_page": p.keys_page,
                "key_optional": is_key_optional_vendor(p.id),
            })
        })
        .collect()
}
fn is_machine_owner(a: &App, target: &hooks::RemoteTarget) -> bool {
    a.desktop_primary.as_ref().is_some_and(|primary| {
        target.own()
            && a.hooks.lifecycle().remote_target_is_team_admin(target)
            && primary.owner == target.owner
            && a.hooks.policy().account(a).as_deref() == Some(target.owner.as_str())
    })
}

pub fn current_machine_owner(a: &App, target: &hooks::RemoteTarget) -> bool {
    a.hooks
        .lifecycle()
        .with_current_target(a, target, || is_machine_owner(a, target))
        .unwrap_or(false)
}

/// This Mac's CLIs are the computer's: on its team node only its owner installs, signs in and
/// upgrades them, with the same jobs as its own providers page.
fn machine_owner(a: &App, node: &NodeContext) -> Result<(), ApiError> {
    current_machine_owner(a, &node.0)
        .then_some(())
        .ok_or_else(|| ApiError(StatusCode::FORBIDDEN, INSTALL_NODE_OWNER.into()))
}

fn with_machine_owner<T>(
    a: &App,
    node: &NodeContext,
    action: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    a.hooks
        .lifecycle()
        .with_current_target(a, &node.0, || {
            if !is_machine_owner(a, &node.0) {
                return Err(ApiError(StatusCode::FORBIDDEN, INSTALL_NODE_OWNER.into()));
            }
            action()
        })
        .ok_or_else(|| ApiError(StatusCode::FORBIDDEN, INSTALL_NODE_OWNER.into()))?
}

pub async fn install_machine_cli(
    State(a): State<App>,
    Path(id): Path<String>,
    axum::Extension(node): axum::Extension<NodeContext>,
) -> ApiResult {
    with_machine_owner(&a, &node, || {
        cli_setup::install_now(&a, &id, cli_setup::LoginTarget::Machine)
    })
}

pub async fn cancel_machine_cli(
    State(a): State<App>,
    Path(id): Path<String>,
    axum::Extension(node): axum::Extension<NodeContext>,
) -> ApiResult {
    with_machine_owner(&a, &node, || cli_setup::cancel_now(&a, &id))
}

pub async fn sign_in_machine_cli(
    State(a): State<App>,
    Path(id): Path<String>,
    axum::Extension(node): axum::Extension<NodeContext>,
) -> ApiResult {
    crate::service::wait_terminal_path().await;
    with_machine_owner(&a, &node, || {
        cli_setup::sign_in_now(&a, &id, cli_setup::LoginTarget::Machine)
    })
}

pub async fn logout_machine_cli(
    State(a): State<App>,
    Path(id): Path<String>,
    axum::Extension(node): axum::Extension<NodeContext>,
) -> ApiResult {
    cli_setup::logout_for(&a, &id, || machine_owner(&a, &node)).await
}

pub async fn uninstall_machine_cli(
    State(a): State<App>,
    Path(id): Path<String>,
    axum::Extension(node): axum::Extension<NodeContext>,
) -> ApiResult {
    cli_setup::uninstall_for(&a, &id, || machine_owner(&a, &node)).await
}

pub async fn submit_machine_cli_code(
    State(a): State<App>,
    Path(id): Path<String>,
    axum::Extension(node): axum::Extension<NodeContext>,
    form: Json<cli_setup::SignInCode>,
) -> ApiResult {
    cli_setup::submit_code_for(
        &a,
        &id,
        form,
        |action| with_machine_owner(&a, &node, action),
        || machine_owner(&a, &node),
    )
    .await
}

pub async fn save_machine_opencode_key(
    State(a): State<App>,
    axum::Extension(node): axum::Extension<NodeContext>,
    form: Json<cli_setup::OpenCodeKey>,
) -> ApiResult {
    cli_setup::save_opencode_key_for(&a, form, || machine_owner(&a, &node)).await
}

pub async fn upgrade_machine_clis(
    State(a): State<App>,
    axum::Extension(node): axum::Extension<NodeContext>,
) -> ApiResult {
    with_machine_owner(&a, &node, || cli_setup::upgrade_now(&a))
}
/// A settings request on the existing fixed-path desktop transport.
#[derive(Clone, Copy)]
pub struct SettingsPreview(pub u8);

/// `GET /api/providers` as a work computer answers it: its CLIs, jobs and local vendor catalogue.
pub async fn engines_here(
    State(a): State<App>,
    preview: Option<axum::Extension<SettingsPreview>>,
    node: Option<axum::Extension<NodeContext>>,
) -> ApiResult {
    let preview = preview.map(|axum::Extension(SettingsPreview(n))| n);
    if let Some(axum::Extension(node)) = node.as_ref().filter(|_| a.desktop_primary.is_some()) {
        // Its owner sees this Mac's CLIs as its own providers page has them; other admins only
        // which there are, with no sign-in or account of the owner's.
        let owner = current_machine_owner(&a, &node.0);
        let (mut providers, cli_jobs) = if owner {
            engines_with_jobs(&a, true, preview).await
        } else {
            // No probe is allowed on another owner's behalf.
            if preview != Some(0) {
                crate::service::wait_terminal_path().await;
            }
            (runner::catalog(&a), Vec::new())
        };
        let (choices, cli_updates) = if owner {
            a.hooks
                .lifecycle()
                .with_current_target(&a, &node.0, || {
                    if !is_machine_owner(&a, &node.0) {
                        return Err(ApiError(StatusCode::FORBIDDEN, "团队服务器已切换".into()));
                    }
                    Ok((
                        json!(saved_choices(&a.db.lock().unwrap())?),
                        cli_setup::updates(&a),
                    ))
                })
                .ok_or_else(|| ApiError(StatusCode::FORBIDDEN, "团队服务器已切换".into()))??
        } else {
            (json!({}), Vec::new())
        };
        for row in providers.as_array_mut().into_iter().flatten() {
            row["machine_cli"] =
                (owner && row["id"].as_str().is_some_and(runner::machine_provider)).into();
            if !owner {
                if preview == Some(0) && !crate::service::terminal_path_known() {
                    row["installed"] = Value::Null;
                    row["checking"] = true.into();
                }
                row["installable"] = false.into();
                row["models"] = json!([]);
            }
            if row["id"] == "opencode" {
                row["bots_unavailable"] = TEAM_OPENCODE_NODE_UNAVAILABLE.into();
            }
        }
        return Ok(Json(json!({
            "providers": providers,
            "cli_jobs": cli_jobs,
            "cli_updates": cli_updates,
            "choices": choices,
            "vendors": node_vendors::rows(&a, node),
            "presets": preset_catalogue_for(false, true),
            "node_vendors": true,
            "isolated_primary": true,
            "machine_cli_subscriptions": owner
        })));
    }
    let choices = saved_choices(&a.db.lock().unwrap())?;
    let (providers, cli_jobs) = engines_with_jobs(&a, false, preview).await;
    Ok(Json(json!({
        "providers": providers,
        "cli_jobs": cli_jobs,
        "cli_updates": cli_setup::updates(&a),
        // What the owner chose for this computer's CLIs, as the primary last sent it.
        "choices": choices,
        "vendors": node.as_ref().map(|node| node_vendors::rows(&a, node)).unwrap_or_default(),
        "presets": preset_catalogue_for(false, node.is_some()),
        "node_vendors": node.is_some(),
    })))
}
/// Who supplies the catalogue and resolves choices for the selected execution device.
/// A managed personal workbench keeps the published catalogue on a remote computer.
/// A shared workbench instead uses the selected computer's own subscriptions and keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSource {
    Local,
    Computer,
    Company,
}

impl ModelSource {
    pub fn resolve(company_models: bool, shared: bool, remote: bool) -> Self {
        match (company_models, shared, remote) {
            (true, _, false) | (true, false, true) => Self::Company,
            (_, _, true) => Self::Computer,
            _ => Self::Local,
        }
    }

    pub fn for_device(a: &App, remote: bool) -> Self {
        let policy = a.hooks.policy();
        Self::resolve(policy.company_models(a), policy.shared(a), remote)
    }
}

/// Which computer a providers request is for: none is this one. A team's `?bot=` rides along.
#[derive(Default, Deserialize)]
pub struct On {
    /// Settings only. Zero asks for a first paint, then the number of rows
    /// still checking. Unset means a complete result (e.g. for model selection).
    #[serde(default)]
    pub preview: Option<u8>,
    #[serde(default)]
    pub computer: Option<String>,
}
/// The request as the desktop it names answers it; `None` for one meant for here.
async fn there(
    a: &App,
    on: On,
    uri: &axum::http::Uri,
    method: &str,
    body: Option<Value>,
) -> Option<Response> {
    let computer = on.computer?;
    let request = json!({"method":method,"path":uri.path(),"body":body});
    Some(a.hooks.execution().forward(a, &computer, request).await)
}
pub async fn list(State(a): State<App>, Query(on): Query<On>) -> ApiResult {
    listed(&a, on, None, true).await
}

#[cfg(unix)]
pub async fn list_for(
    a: &App,
    computer: String,
    owner: String,
    own_cli: bool,
    preview: Option<u8>,
) -> ApiResult {
    listed(
        a,
        On {
            preview,
            computer: Some(computer),
        },
        Some(owner),
        own_cli,
    )
    .await
}

async fn listed(a: &App, on: On, owner: Option<String>, own_cli: bool) -> ApiResult {
    // An administrator-run shared Bot is the only exception to the company catalogue.
    if ModelSource::for_device(a, on.computer.is_some()) == ModelSource::Company {
        let catalogue = company_catalogue(a, &a.db.lock().unwrap())?;
        return Ok(Json(json!({
            "company":true, "providers":[], "vendors":catalogue.vendors,
            "default_model":catalogue.default_model(),
            "policy_revision":catalogue.policy.map(|policy| policy.revision),
        })));
    }
    let (mut providers, mut jobs) = match &on.computer {
        None => (engines(a, false, on.preview).await, None),
        Some(computer) => {
            let mut request = json!({"method":"GET","path":"/api/providers"});
            if let Some(previous) = on.preview {
                request["preview"] = previous.into();
            }
            let (status, mut there) = a
                .hooks
                .execution()
                .ask_for(
                    a,
                    computer,
                    owner,
                    hooks::AskKind::Desktop,
                    request,
                    Duration::from_secs(25),
                    #[cfg(unix)]
                    None,
                )
                .await?;
            if status != 200 {
                let error = there["error"].as_str().unwrap_or("那台电脑没能读取 CLI");
                return Err(bad(error.to_owned()));
            }
            let mut remote = there["providers"].take();
            let providers = Value::Array(
                runner::ENGINES
                    .into_iter()
                    .map(|(id, name, binary)| {
                        remote
                            .as_array_mut()
                            .into_iter()
                            .flatten()
                            .find(|row| row["id"] == id)
                            .map(Value::take)
                            .unwrap_or_else(|| {
                                json!({
                                    "id":id, "name":name, "binary":binary, "enabled":false,
                                    "installed":null, "installable":false, "models":[],
                                    "unavailable_reason":"那台电脑没能读取 CLI"
                                })
                            })
                    })
                    .collect(),
            );
            (providers, Some(there))
        }
    };
    let isolated = jobs.as_ref().is_some_and(|jobs| {
        jobs["isolated_primary"] == true
            || on.computer.as_deref().is_some_and(|id| {
                a.hooks
                    .execution()
                    .desktop_owner_if(a, id, |_, isolated| isolated)
                    .is_some()
            })
    });
    let (mut vendors, mut saved) = {
        let c = a.db.lock().unwrap();
        let saved = saved_on(&c, on.computer.as_deref())?;
        let vendors = if on.computer.is_none() {
            vendor_rows(a, &c)?
        } else {
            Vec::new()
        };
        (vendors, saved)
    };
    if let Some(there) = jobs.as_mut() {
        vendors = there["vendors"]
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        mark_copies(a, &mut vendors);
    } else {
        vendors.retain(|vendor| {
            !vendor["id"].as_str().is_some_and(|id| team_vendor(a, id)) || vendor["has_key"] == true
        });
        for vendor in &mut vendors {
            let choices = vendor["id"].as_str().and_then(|id| saved.get(id));
            add_choices(vendor, choices);
        }
    }
    if !own_cli && isolated {
        saved.clear();
    } else if a.hooks.policy().shared(a) {
        saved = jobs
            .as_mut()
            .and_then(|jobs| serde_json::from_value(jobs["choices"].take()).ok())
            .unwrap_or_default();
    }
    for provider in providers.as_array_mut().into_iter().flatten() {
        if !own_cli {
            if provider["installed"] == false
                && provider["installable"]
                    .as_bool()
                    .unwrap_or(provider["enabled"] == true)
                && provider["unavailable_reason"].is_null()
            {
                provider["unavailable_reason"] = INSTALL_NODE_OWNER.into();
            }
            provider["installable"] = false.into();
            if isolated {
                provider["account"] = Value::Null;
                provider["models"] = json!([]);
            }
        }
        // Only the Bots' model menus grey it out (`bots_unavailable`); the CLI stays usable
        // here, to install, sign in and update.
        if a.hooks.policy().in_team(a) && provider["id"] == "opencode" {
            provider["bots_unavailable"] = if on.computer.is_some() {
                TEAM_OPENCODE_NODE_UNAVAILABLE
            } else {
                TEAM_OPENCODE_COMPANY_ONLY
            }
            .into();
        }
        if !provider["models"].is_array() {
            provider["models"] = json!([]);
        }
        if !own_cli && isolated {
            continue;
        }
        if !a.hooks.policy().in_team(a)
            && provider["id"] == "opencode"
            && !saved.contains_key("opencode")
        {
            let defaults = opencode_defaults(
                &a.db.lock().unwrap(),
                on.computer.as_deref(),
                provider["models"].as_array().unwrap(),
            );
            if let Some(choices) = defaults {
                saved.insert("opencode".into(), choices);
            }
        }
        let choices = provider["id"].as_str().and_then(|id| saved.get(id));
        add_choices(provider, choices);
    }
    let mut listed = json!({
        "presets": preset_catalogue_for(false, a.hooks.policy().in_team(a) || on.computer.is_some()),
    });
    listed["providers"] = providers;
    listed["vendors"] = Value::Array(vendors);
    if on.computer.is_none() {
        listed["default_provider"] = settings::default_provider(&a.db.lock().unwrap())?.into();
    }
    if let Some(jobs) = jobs {
        listed["cli_jobs"] = if own_cli {
            jobs["cli_jobs"].clone()
        } else {
            json!([])
        };
        listed["cli_updates"] = if own_cli {
            jobs["cli_updates"].clone()
        } else {
            json!([])
        };
        listed["node_vendors"] = jobs["node_vendors"].clone();
        if isolated {
            listed["isolated_primary"] = true.into();
            if jobs["machine_cli_subscriptions"] == true {
                listed["machine_cli_subscriptions"] = true.into();
            }
        }
    }
    Ok(Json(listed))
}
async fn choose_default(State(a): State<App>, Path(id): Path<String>) -> ApiResult {
    if id == "gemini" {
        return Err(bad(GEMINI_SOURCE_REQUIRED));
    }
    if !runner::known(&id) {
        return Err(bad("未知的服务商"));
    }
    if !runner::enabled(&id) {
        return Err(bad(runner::UNAVAILABLE));
    }
    if a.hooks.policy().in_team(&a) && id == "opencode" {
        return Err(bad(TEAM_OPENCODE_COMPANY_ONLY));
    }
    settings::set(&a.db.lock().unwrap(), "default_provider", &id)?;
    Ok(Json(json!({"default_provider": id})))
}
fn saved_choices(c: &Connection) -> rusqlite::Result<BTreeMap<String, Value>> {
    saved_on(c, None)
}
/// The primary's stored choices, or its record of what an owner chose for a remote CLI.
fn saved_on(c: &Connection, computer: Option<&str>) -> rusqlite::Result<BTreeMap<String, Value>> {
    let mut q = match computer {
        None => {
            c.prepare("SELECT id,preferred,hidden,added FROM provider_choices WHERE ?1 IS NULL")?
        }
        Some(_) => c.prepare(
            "SELECT id,preferred,hidden,added FROM computer_provider_choices WHERE computer=?1",
        )?,
    };
    let rows = q
        .query_map([computer], |r| {
            Ok((r.get::<_, String>(0)?, read_choices(r)?))
        })?
        .collect();
    rows
}

fn read_choices(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let list = |i: usize| {
        r.get::<_, String>(i)
            .map(|text| serde_json::from_str(&text).unwrap_or_else(|_| json!([])))
    };
    Ok(json!({"preferred": r.get::<_, Option<String>>(1)?, "hidden": list(2)?, "added": list(3)?}))
}
fn choices_for(c: &Connection, id: &str) -> rusqlite::Result<Option<Value>> {
    c.query_row(
        "SELECT id,preferred,hidden,added FROM provider_choices WHERE id=?1",
        [id],
        read_choices,
    )
    .optional()
}

/// Manually added models take a vendor's options or the CLI's first model's options.
fn add_choices(row: &mut Value, choices: Option<&Value>) {
    let Some(choices) = choices else {
        row["preferred"] = Value::Null;
        row["hidden"] = json!([]);
        row["added"] = json!([]);
        return;
    };
    for field in ["preferred", "hidden", "added"] {
        row[field] = choices[field].clone();
    }
    // Keep hidden rows when the CLI cannot list any models. Otherwise a hidden source
    // would reappear as a single default entry in chat.
    let models = row["models"].as_array().unwrap();
    let hidden = choices["hidden"].as_array().filter(|_| models.is_empty());
    let mut ids = hidden
        .into_iter()
        .flatten()
        .chain(choices["added"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .peekable();
    if ids.peek().is_none() {
        return;
    }
    let mut known: BTreeSet<_> = models.iter().filter_map(|m| m["id"].as_str()).collect();
    let like: &Value = if row.get("engine").is_some() {
        row
    } else {
        &row["models"][0]
    };
    let options = |field: &str| like[field].as_array().cloned().unwrap_or_default().into();
    let additions: Vec<_> = ids
        .filter(|id| known.insert(id))
        .map(|id| {
            let mut row = model(
                id.into(),
                id.into(),
                "".into(),
                options("efforts"),
                options("speeds"),
            );
            row["listed"] = false.into();
            row
        })
        .collect();
    row["models"].as_array_mut().unwrap().extend(additions);
}
/// Fast/light model tiers ordered from most economical to general fast variants.
const FAST_TIERS: &[&str] = &[
    "haiku",
    "flash-lite",
    "luna",
    "flash",
    "gpt-5.4-mini",
    "gpt-5-mini",
    "gpt-4.1-mini",
    "gpt-4o-mini",
    "o4-mini",
    "o3-mini",
    "-mini",
    "-nano",
    "-lite",
    "lite",
    "-small",
    "-instant",
    "instant",
    "-turbo",
];

const EXTRA_NON_CHAT: &[&str] = &[
    "imagen",
    "veo",
    "lyria",
    "aqa",
    "guard",
    "vision-preview",
    "computer-use",
    "robotics",
];

fn is_quick_chat_model(id: &str) -> bool {
    if !bot_config::valid_choice(id) {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    !NOT_CHAT.iter().any(|bad| lower.contains(bad))
        && !EXTRA_NON_CHAT.iter().any(|bad| lower.contains(bad))
}

fn model_family(id: &str) -> Option<&'static str> {
    let lower = id.to_ascii_lowercase();
    let base = lower.rsplit_once('/').map_or(lower.as_str(), |(_, b)| b);
    if lower.starts_with("anthropic/") || base.contains("claude") {
        Some("claude")
    } else if lower.starts_with("google/") || base.contains("gemini") {
        Some("gemini")
    } else if base.contains("deepseek") {
        Some("deepseek")
    } else if base.contains("qwen") {
        Some("qwen")
    } else if lower.starts_with("zhipu/")
        || lower.starts_with("zai/")
        || lower.starts_with("thudm/")
        || base.contains("glm")
    {
        Some("glm")
    } else if base.contains("kimi") || base.contains("moonshot") {
        Some("kimi")
    } else if base.contains("minimax") || base.starts_with("m3") {
        Some("minimax")
    } else if lower.starts_with("x-ai/") || lower.starts_with("xai/") || base.contains("grok") {
        Some("grok")
    } else if base.contains("doubao") {
        Some("doubao")
    } else if lower.starts_with("openai/")
        || base.contains("gpt-")
        || base.starts_with("o1-")
        || base.starts_with("o3-")
        || base.starts_with("o4-")
        || matches!(base, "o1" | "o3" | "o4")
    {
        Some("openai")
    } else {
        None
    }
}

fn pick_fast_model<'a>(candidates: &[&'a str], current: Option<&str>) -> Option<&'a str> {
    if let Some(cur) = current {
        let cur_lower = cur.to_ascii_lowercase();
        if cur_lower.contains("deepseek-reasoner") || cur_lower.contains("deepseek-r1") {
            if let Some(chat) = candidates.iter().copied().find(|id| {
                let low = id.to_ascii_lowercase();
                low == "deepseek-chat" || low.ends_with("/deepseek-chat")
            }) {
                return Some(chat);
            }
        }
        if let Some(family) = model_family(cur) {
            let same_family: Vec<&str> = candidates
                .iter()
                .copied()
                .filter(|id| model_family(id) == Some(family))
                .collect();
            if let Some(found) = FAST_TIERS.iter().find_map(|tier| {
                same_family
                    .iter()
                    .copied()
                    .find(|id| id.to_ascii_lowercase().contains(tier))
            }) {
                return Some(found);
            }
        }
    }
    FAST_TIERS.iter().find_map(|tier| {
        candidates
            .iter()
            .copied()
            .find(|id| id.to_ascii_lowercase().contains(tier))
    })
}

fn model_row_supports_low(models: &[Value], model_id: Option<&str>) -> bool {
    let Some(target) = model_id else {
        return false;
    };
    models
        .iter()
        .find(|m| m["id"].as_str() == Some(target))
        .and_then(|m| m["efforts"].as_array())
        .is_some_and(|efforts| efforts.iter().any(|e| e == "low"))
}

fn cached_cli_models(a: &App, provider: &str) -> Vec<Value> {
    let heard = a.probes.heard.lock().unwrap();
    heard
        .models
        .get(provider)
        .map(|(_, models)| models.clone())
        .or_else(|| heard.found.get(provider).map(|found| found.models.clone()))
        .unwrap_or_default()
}

/// The quickest, cheapest model the bot's engine or API vendor offers, for reactions and auxiliary
/// background tasks too small to spend flagship tokens on.
pub fn quick_choice(
    a: &App,
    provider: &str,
    bot: bot_config::ModelChoice,
) -> bot_config::ModelChoice {
    if let Some(ref vendor_id) = bot.vendor {
        let vendor_row: Option<Value> = {
            let c = a.read_db();
            if a.hooks.policy().company_models(a) {
                company_catalogue(a, &c)
                    .ok()
                    .and_then(|cat| cat.vendor(vendor_id).cloned())
                    .filter(|v| v["engine"].as_str() == Some(provider))
            } else {
                let sql = format!("SELECT {VENDOR_COLUMNS} FROM model_vendors WHERE id=?1");
                c.query_row(&sql, [vendor_id], |r| vendor_options(r, None))
                    .ok()
                    .filter(|v| v["engine"].as_str() == Some(provider))
                    .map(|mut row| {
                        let saved = choices_for(&c, vendor_id).ok().flatten();
                        add_choices(&mut row, saved.as_ref());
                        row
                    })
            }
        };
        let all_models = vendor_row
            .as_ref()
            .and_then(|r| r["models"].as_array())
            .cloned()
            .unwrap_or_default();
        let hidden: BTreeSet<&str> = vendor_row
            .as_ref()
            .and_then(|r| r["hidden"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let chat_ids: Vec<&str> = all_models
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|id| {
                is_quick_chat_model(id)
                    && (!hidden.contains(id) || Some(*id) == bot.model.as_deref())
            })
            .collect();
        let model = if chat_ids.len() >= 2 {
            pick_fast_model(&chat_ids, bot.model.as_deref())
                .map(str::to_owned)
                .or_else(|| bot.model.clone())
                .or_else(|| chat_ids.first().map(|id| (*id).to_owned()))
        } else {
            // Single-model or unlisted vendor: keep the bot's configured model so requests never 404.
            bot.model
                .clone()
                .or_else(|| chat_ids.first().map(|id| (*id).to_owned()))
        };
        let engine_preset = match provider {
            "codex" => Some("openai"),
            "claude" => Some("anthropic"),
            "gemini" => Some(GOOGLE),
            _ => None,
        };
        let vendor_effort_filter_blocks_low = vendor_row
            .as_ref()
            .and_then(|r| r["efforts"].as_array())
            .is_some_and(|e| !e.is_empty() && !e.iter().any(|v| v == "low"));
        let supports_low = model_row_supports_low(&all_models, model.as_deref())
            || (!vendor_effort_filter_blocks_low
                && model.as_deref().is_some_and(|m| {
                    documented_effort(vendor_id, m)
                        .or_else(|| engine_preset.and_then(|p| documented_effort(p, m)))
                        .is_some_and(|(levels, _)| levels.contains(&"low"))
                }));
        return bot_config::ModelChoice {
            model,
            effort: supports_low.then(|| "low".to_owned()),
            speed: None,
            vendor: Some(vendor_id.clone()),
        };
    }

    #[cfg(windows)]
    if provider == "opencode" {
        return bot_config::ModelChoice {
            model: Some(WINDOWS_OPENCODE_MODEL.to_owned()),
            effort: None,
            speed: None,
            vendor: None,
        };
    }

    let listed = match provider {
        "codex" => {
            let from_disk = codex_models(a, &a.profile);
            if from_disk.is_empty() {
                cached_cli_models(a, "codex")
            } else {
                from_disk
            }
        }
        "antigravity" | "gemini" | "cursor" | "opencode" => cached_cli_models(a, provider),
        _ => Vec::new(),
    };
    let chat_ids: Vec<&str> = listed
        .iter()
        .filter_map(|m| m["id"].as_str())
        .filter(|id| is_quick_chat_model(id))
        .collect();
    let model = if provider == "claude" {
        Some("haiku".to_owned())
    } else if chat_ids.len() >= 2 || (chat_ids.len() == 1 && bot.model.is_none()) {
        pick_fast_model(&chat_ids, bot.model.as_deref())
            .map(str::to_owned)
            .or_else(|| bot.model.clone())
            .or_else(|| chat_ids.first().map(|id| (*id).to_owned()))
    } else if provider == "gemini" && listed.is_empty() {
        match bot.model.as_deref() {
            Some(cur) if is_quick_chat_model(cur) && cur.to_ascii_lowercase().contains("flash") => {
                Some(cur.to_owned())
            }
            Some(cur) if cur.to_ascii_lowercase().starts_with("gemini-3") => {
                Some("gemini-3-flash".to_owned())
            }
            _ => Some("gemini-2.5-flash".to_owned()),
        }
    } else {
        bot.model
    };
    let effort = match provider {
        "codex" => {
            let blocked = listed
                .iter()
                .find(|m| m["id"].as_str() == model.as_deref())
                .and_then(|m| m["efforts"].as_array())
                .is_some_and(|e| !e.is_empty() && !e.iter().any(|v| v == "low"));
            (!blocked).then(|| "low".to_owned())
        }
        "antigravity" | "gemini" | "cursor" | "opencode" => {
            model_row_supports_low(&listed, model.as_deref()).then(|| "low".to_owned())
        }
        _ => None,
    };
    bot_config::ModelChoice {
        model,
        effort,
        speed: None,
        vendor: None,
    }
}

/// `word` where a word starts in `lower` and, when `whole`, ends there too.
fn contains_ascii_word(lower: &str, word: &str, whole: bool) -> bool {
    let bytes = lower.as_bytes();
    lower.match_indices(word).any(|(at, _)| {
        let end = at + word.len();
        (at == 0 || !bytes[at - 1].is_ascii_alphanumeric())
            && (!whole || end == bytes.len() || !bytes[end].is_ascii_alphanumeric())
    })
}

fn has_file_line_reference(lower: &str) -> bool {
    for ext in [
        ".rs:", ".ts:", ".tsx:", ".js:", ".jsx:", ".py:", ".go:", ".swift:", ".java:", ".cpp:",
        ".c:", ".h:", ".toml:", ".sql:",
    ] {
        if let Some(idx) = lower.find(ext) {
            let after = &lower[idx + ext.len()..];
            if after.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn count_file_like_tokens(text: &str) -> usize {
    const EXTS: &[&str] = &[
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".py", ".go", ".swift", ".java", ".kt", ".c", ".cc",
        ".cpp", ".h", ".hpp", ".toml", ".yaml", ".yml", ".json", ".sql", ".sh", ".ps1", ".md",
        ".css", ".html",
    ];
    let mut seen = BTreeSet::new();
    for raw in text.split_whitespace() {
        let token = raw.trim_matches(|c: char| {
            matches!(
                c,
                '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';' | ':'
            )
        });
        let token = token.split(':').next().unwrap_or(token);
        if token.is_empty() || token.starts_with("http://") || token.starts_with("https://") {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        let has_sep = (token.contains('/') || token.contains('\\'))
            && token.len() >= 4
            && !token.ends_with('/')
            && token
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'?' | b'*' | b'|'));
        let has_ext = EXTS.iter().any(|ext| {
            lower.ends_with(ext)
                && lower.len() > ext.len()
                && lower.as_bytes()[lower.len() - ext.len() - 1].is_ascii_alphanumeric()
        });
        if has_sep || has_ext {
            seen.insert(lower);
        }
    }
    seen.len()
}

/// Selects an effective reasoning effort for `prompt` unless the caller explicitly configured a
/// non-auto effort level.
pub(crate) fn auto_effort_for_prompt(
    prompt: &str,
    configured: Option<&str>,
    has_attachments: bool,
) -> Option<String> {
    if let Some(level) = configured.filter(|l| {
        let t = l.trim();
        !t.is_empty() && !t.eq_ignore_ascii_case("auto")
    }) {
        return Some(level.to_owned());
    }

    let trimmed = prompt.trim();
    let chars = trimmed.chars().count();
    let lower = trimmed.to_ascii_lowercase();
    let file_count = count_file_like_tokens(trimmed);

    let has_stack_or_error_trace = lower.contains("stack backtrace:")
        || lower.contains("traceback (most recent call last)")
        || lower.contains("panicked at")
        || lower.contains("exception in thread")
        || lower.contains("segmentation fault")
        || lower.contains("error[e")
        || has_file_line_reference(&lower);

    let has_deep_cjk = [
        "架构",
        "重构",
        "根因",
        "死锁",
        "性能",
        "安全",
        "审计",
        "证明",
        "并发",
        "竞态",
        "内存泄漏",
        "漏洞",
        "瓶颈",
        "排查",
        "报错",
        "崩溃",
        "调试",
        "多文件",
        "アーキテクチャ",
        "リファクタ",
        "原因調査",
        "デバッグ",
    ]
    .iter()
    .any(|kw| trimmed.contains(kw));

    let has_deep_en = lower.contains("root cause")
        || [
            "bug",
            "bugs",
            "debug",
            "debugging",
            "panic",
            "panics",
            "race",
            "races",
            "deadlock",
            "deadlocks",
            "security",
            "audit",
            "prove",
            "proof",
            "benchmark",
            "benchmarks",
            "concurrency",
        ]
        .iter()
        .any(|w| contains_ascii_word(&lower, w, true))
        || [
            "architect",
            "refactor",
            "optimiz",
            "optimis",
            "vulnerab",
            "bottleneck",
        ]
        .iter()
        .any(|p| contains_ascii_word(&lower, p, false));

    if chars > 600
        || trimmed.contains("```")
        || has_stack_or_error_trace
        || file_count >= 2
        || has_deep_cjk
        || has_deep_en
    {
        return Some("high".into());
    }

    let has_error_marker =
        lower.contains("error:") || lower.contains("failed:") || lower.contains("errno");
    if chars <= 60 && !has_attachments && file_count == 0 && !has_error_marker {
        return Some("low".into());
    }

    Some("medium".into())
}
/// Saved API vendors that have a non-empty API key in `connectors.store` (or are key-optional
/// local runtimes like Ollama / LM Studio) and at least one listed or manually added model,
/// returning `(vendor_id, engine, preferred_or_first_model)`.
pub fn cat_vendor_candidates(a: &App, c: &Connection) -> Vec<(String, String, Option<String>)> {
    let Ok(mut query) = c.prepare(
        "SELECT id,engine,models,error,base_url FROM model_vendors ORDER BY created_at,rowid",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = query.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
        ))
    }) else {
        return Vec::new();
    };
    #[cfg(not(windows))]
    let opencode_installed = {
        let catalog = runner::catalog(a);
        let installed = bot_config::installed_bot_engines(&catalog, a.hooks.policy().in_team(a))
            .any(|id| id == "opencode");
        installed
    };
    let saved = saved_choices(c).unwrap_or_default();
    let mut out = Vec::new();
    for row in rows {
        let Ok((id, engine, models, error, base_url)) = row else {
            return Vec::new();
        };
        if !bot_config::valid_choice(&id)
            || (is_local_vendor(&id) && a.hooks.policy().in_team(a))
            || !runner::known(&engine)
            || !runner::enabled(&engine)
            || error.is_some_and(|e| !e.trim().is_empty())
        {
            continue;
        }
        #[cfg(windows)]
        if engine == "opencode" {
            continue;
        }
        #[cfg(not(windows))]
        if engine == "opencode" && !opencode_installed && id != OPENCODE_CONSOLE {
            continue;
        }
        let company = team_vendor(a, &id);
        let key = if company {
            company_key(a, &id)
        } else {
            stored_key(a, &id)
        };
        if (company || !key_optional(&id, &base_url))
            && !key.as_deref().is_some_and(|k| !k.trim().is_empty())
        {
            continue;
        }
        let listed: Vec<Value> = serde_json::from_str(&models).unwrap_or_default();
        if let Some(model) = preferred_vendor_model(&listed, saved.get(&id), false) {
            out.push((id, engine, Some(model)));
        }
    }
    out
}

/// Old clients could leave an API-only Bot with just its engine. Reattach a
/// single personal preset, never replace an explicit selection or choose between accounts.
fn restore_gemini_source(a: &App, c: &Connection, bot: &str) -> rusqlite::Result<bool> {
    let Some(id) = c
        .query_row(
            "SELECT id FROM model_vendors WHERE engine='gemini'
         GROUP BY engine HAVING count(*)=1 AND error IS NULL",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    if !matches!(id.as_str(), GOOGLE | VERTEX)
        || team_vendor(a, &id)
        || stored_key(a, &id).is_none()
        || initial_vendor_model(c, &id).is_none()
    {
        return Ok(false);
    }
    Ok(c.execute(
        "UPDATE bot_metadata SET vendor=?2 WHERE bot_id=?1 AND vendor IS NULL
         AND EXISTS (SELECT 1 FROM bots WHERE id=?1 AND provider='gemini')",
        params![bot, id],
    )? == 1)
}

/// An API run cannot use a CLI's default. Resolve only within the selected vendor.
pub(crate) fn initial_vendor_model(c: &Connection, id: &str) -> Option<String> {
    let raw: String = c
        .query_row("SELECT models FROM model_vendors WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .ok()?;
    let listed: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
    let choices = choices_for(c, id).ok().flatten();
    preferred_vendor_model(&listed, choices.as_ref(), true)
}

pub fn preferred(c: &Connection, id: &str) -> Option<String> {
    c.query_row(
        "SELECT preferred FROM provider_choices WHERE id=?1",
        [id],
        |r| r.get(0),
    )
    .ok()
    .flatten()
}
/// [`preferred`] for a CLI on another of the owner's desktops.
pub fn preferred_on(c: &Connection, computer: &str, id: &str) -> Option<String> {
    c.query_row(
        "SELECT preferred FROM computer_provider_choices WHERE computer=?1 AND id=?2",
        [computer, id],
        |r| r.get(0),
    )
    .ok()
    .flatten()
}
/// Match exact model IDs first. Antigravity also lists individual effort variants
/// as `<base>-<effort>`, which run with separate model and effort flags.
fn catalogue_entry<'a>(
    models: &'a [Value],
    model: Option<&str>,
    grouped: bool,
) -> Option<(&'a Value, Option<&'a str>)> {
    if let Some(entry) = models.iter().find(|entry| entry["id"].as_str() == model) {
        return Some((entry, None));
    }
    if !grouped {
        return None;
    }
    let (base, effort) = model?.rsplit_once('-')?;
    models
        .iter()
        .filter(|entry| !base.is_empty() && entry["id"] == base)
        .find_map(|entry| {
            let level = entry["efforts"]
                .as_array()?
                .iter()
                .find(|level| *level == effort)?;
            Some((entry, level.as_str()))
        })
}

/// A level or speed the model about to run doesn't list (kept from another model, or dropped since
/// by its CLI or vendor) is left out, so the model runs at its own rather than being refused.
/// Nothing changes where nothing says what the model offers: no list heard yet, or a model the
/// owner added by hand.
pub fn fit_choice(a: &App, c: &Connection, provider: &str, choice: &mut bot_config::ModelChoice) {
    let grouped = provider == "antigravity" && choice.vendor.is_none();
    if !grouped && choice.effort.is_none() && choice.speed.is_none() {
        return;
    }
    if let Some(id) = &choice.vendor {
        let Some(selected) = &choice.model else {
            return;
        };
        let sql = format!("SELECT {VENDOR_COLUMNS} FROM model_vendors WHERE id=?1");
        if let Ok(row) = c.query_row(&sql, [id], |r| vendor_options(r, Some(selected))) {
            if let Some(model) = row["models"].get(0) {
                fit_model(model, choice);
            }
        }
        return;
    }
    let heard = a.probes.heard.lock().unwrap();
    let listed = heard
        .models
        .get(provider)
        .map(|(_, models)| models)
        .or_else(|| heard.found.get(provider).map(|found| &found.models));
    if let Some(models) = listed.filter(|models| !models.is_empty()) {
        fit_listed(models, grouped, choice);
    } else if provider == "codex" {
        drop(heard);
        fit_listed(&codex_models(a, &a.profile), false, choice);
    }
}

fn fit_listed(listed: &[Value], grouped: bool, choice: &mut bot_config::ModelChoice) {
    let Some((entry, effort)) = catalogue_entry(listed, choice.model.as_deref(), grouped) else {
        return;
    };
    fit_model(entry, choice);
    if let Some(effort) = effort {
        choice.model = entry["id"].as_str().map(str::to_owned);
        choice.effort.get_or_insert_with(|| effort.to_owned());
    }
}

fn fit_model(row: &Value, choice: &mut bot_config::ModelChoice) {
    let offers = |key: &str, value: &str| {
        let options = row[key].as_array().into_iter().flatten();
        options.clone().any(|v| v == value || v["id"] == value)
    };
    if choice
        .effort
        .as_deref()
        .is_some_and(|e| !offers("efforts", e))
    {
        choice.effort = None;
    }
    if choice
        .speed
        .as_deref()
        .is_some_and(|s| !offers("speeds", s))
    {
        choice.speed = None;
    }
}

/// The entry projects the published Console models into the administrator's
/// ordinary choices. A saved choice may have been hidden or removed since then.
pub(crate) fn published_console_model(c: &Connection, model: &str) -> bool {
    c.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM model_vendors v JOIN provider_choices p ON p.id=v.id
           WHERE v.id=?1 AND v.engine='opencode'
             AND NOT EXISTS(SELECT 1 FROM json_each(p.hidden) WHERE value=?2)
             AND (EXISTS(SELECT 1 FROM json_each(p.added) WHERE value=?2)
               OR EXISTS(SELECT 1 FROM json_each(v.models) WHERE value->>'id'=?2))
         )",
        [OPENCODE_CONSOLE, model],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// A saved selection must still be offered by the CLI/vendor, or explicitly added by the owner.
/// The same for a Bot's choice: one that runs on another computer is checked there, by that
/// computer's CLI, when it starts the run.
pub async fn validate_for(
    a: &App,
    bot: &str,
    provider: &str,
    choice: &bot_config::ModelChoice,
) -> Result<(), String> {
    let team_opencode = provider == "opencode" && a.hooks.policy().in_team(a);
    let use_node = ModelSource::for_device(a, true) == ModelSource::Computer;
    let on_node = (team_opencode || use_node)
        && a.hooks
            .execution()
            .chosen(a, &a.db.lock().unwrap(), bot)
            .is_some();
    if team_opencode {
        if on_node {
            return Err(TEAM_OPENCODE_NODE_UNAVAILABLE.into());
        }
        if !(choice.vendor.as_deref() == Some(OPENCODE_CONSOLE)
            && a.hooks.execution().team_opencode(a).is_some())
        {
            return Err(TEAM_OPENCODE_COMPANY_ONLY.into());
        }
    }
    if use_node && on_node && (provider != "gemini" || choice.vendor.is_some()) {
        return Ok(());
    }
    validate_choice(a, provider, choice).await
}

pub async fn validate_choice(
    a: &App,
    provider: &str,
    choice: &bot_config::ModelChoice,
) -> Result<(), String> {
    let p = &*a.probes;
    #[cfg(windows)]
    if provider == "opencode"
        && (choice.vendor.is_some()
            || choice
                .model
                .as_deref()
                .is_some_and(|id| id != WINDOWS_OPENCODE_MODEL))
    {
        return Err("Windows 上的 OpenCode 只用 DeepSeek V4.1 Flash Free".into());
    }
    if ModelSource::for_device(a, false) == ModelSource::Company {
        return company_choice(a, &a.db.lock().unwrap(), provider, &mut choice.clone());
    }
    if provider == "gemini" && choice.vendor.is_none() {
        return Err(GEMINI_SOURCE_REQUIRED.into());
    }
    require_company_vendor_key(a, choice)?;
    if provider == "opencode" && a.hooks.policy().in_team(a) {
        // Creation and thread-only changes can inherit the model. The launch
        // policy rechecks the concrete model after inheritance.
        if choice.vendor.as_deref() == Some(OPENCODE_CONSOLE)
            && choice
                .model
                .as_deref()
                .is_none_or(|id| published_console_model(&a.read_db(), id))
        {
            return Ok(());
        }
        return Err(TEAM_OPENCODE_COMPANY_ONLY.into());
    }
    let Some(model) = &choice.model else {
        return Ok(());
    };
    let normalized_model = if matches!(choice.vendor.as_deref(), Some(GOOGLE | VERTEX)) {
        Some(crate::gemini_bridge::normalize_model_id(model))
    } else {
        None
    };
    let effective_model = normalized_model.as_deref().unwrap_or(model.as_str());
    if !runner::enabled(provider) && choice.vendor.is_none() {
        return Err(runner::UNAVAILABLE.into());
    }
    let listed = {
        let c = a.db.lock().unwrap();
        let source = choice.vendor.as_deref().unwrap_or(provider);
        let added = c
            .query_row(
                "SELECT added FROM provider_choices WHERE id=?1",
                [source],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| "无法读取模型设置")?;
        let explicit = added
            .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
            .is_some_and(|ids| ids.iter().any(|id| id == model || id == effective_model));
        if let Some(id) = &choice.vendor {
            if vendor_engine(&c, id)
                .map_err(|_| "无法读取模型供应商")?
                .as_deref()
                != Some(provider)
            {
                return Err(if provider == "gemini" {
                    GEMINI_SOURCE_REQUIRED
                } else {
                    "模型供应商不可用，请重新选择"
                }
                .into());
            }
            if explicit {
                return Ok(());
            }
            Some(
                c.query_row("SELECT models FROM model_vendors WHERE id=?1", [id], |r| {
                    r.get::<_, String>(0)
                })
                .ok()
                .and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok())
                .unwrap_or_default(),
            )
        } else {
            if explicit {
                return Ok(());
            }
            None
        }
    };
    let live = listed.is_none();
    let models = match listed {
        Some(models) => models,
        None => match provider {
            "claude" => remembered(p, "claude", claude_models(a)).await,
            "codex" => codex_models_now(a).await,
            "cursor" => remembered(p, "cursor", cursor_models(a)).await,
            "antigravity" => {
                let modified = cli_setup::antigravity_login_times(a);
                p.heard.lock().unwrap().check_antigravity(modified);
                remembered(p, "antigravity", antigravity_models(a)).await
            }
            "opencode" => remembered(p, "opencode", opencode_models(a)).await,
            _ => return Err("Unknown provider".into()),
        },
    };
    in_catalogue(provider, &models, effective_model, live)
}
/// Whether a chosen model may run, given what was listed. A vendor's saved list is the whole
/// answer. A CLI's own list that came back empty was not read (its command timed out, say), so
/// the turn goes on and the CLI refuses a model it doesn't have.
pub fn in_catalogue(
    provider: &str,
    models: &[Value],
    model: &str,
    live: bool,
) -> Result<(), String> {
    if (live && models.is_empty())
        || catalogue_entry(models, Some(model), provider == "antigravity").is_some()
        || (provider == "gemini" && {
            let clean = crate::gemini_bridge::normalize_model_id(model);
            clean != model && catalogue_entry(models, Some(&clean), false).is_some()
        })
    {
        Ok(())
    } else {
        Err("模型已不可用，请重新选择。".into())
    }
}
#[derive(Default, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderChoices {
    #[serde(default)]
    preferred: Option<String>,
    #[serde(default)]
    hidden: Vec<String>,
    #[serde(default)]
    added: Vec<String>,
    #[serde(default)]
    efforts: Option<Vec<String>>,
    #[serde(default)]
    fast: bool,
}
pub(crate) const GEMINI_SOURCE_REQUIRED: &str =
    "请在模型菜单中选择 Google 或 Vertex AI 下的 Gemini 模型";
pub const COMPANY_MODEL_REQUIRED: &str = "只能用管理员开放的模型，请在模型菜单里重新选";

pub fn company_default_engine(a: &App, c: &Connection) -> Result<Option<String>, ApiError> {
    let catalogue = company_catalogue(a, c)?;
    Ok(company_model_ref(&catalogue, None, Default::default())
        .ok()
        .map(|(engine, _)| engine))
}

/// A policy reference carries no independent CLI or credentials. The company connection
/// chooses the engine and the same vendor catalogue says what can run on it.
pub fn company_model_ref(
    catalogue: &CompanyCatalogue,
    model: Option<&hooks::ModelRef>,
    mut choice: bot_config::ModelChoice,
) -> Result<(String, bot_config::ModelChoice), String> {
    let refused = || COMPANY_MODEL_REQUIRED.to_owned();
    let default;
    let model = match model {
        Some(model) => model,
        None => {
            default = catalogue.default_model().ok_or_else(refused)?;
            &default
        }
    };
    let vendor = catalogue.vendor(&model.vendor).ok_or_else(refused)?;
    let row = vendor["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == model.model)
        .ok_or_else(refused)?;
    let provider = vendor["engine"].as_str().ok_or_else(refused)?;
    choice.vendor = Some(model.vendor.clone());
    choice.model = Some(model.model.clone());
    fit_model(row, &mut choice);
    Ok((provider.into(), choice))
}

/// Resolves an explicit or default choice against the same models the company menu offers.
/// A default always resolves to a concrete model before it reaches a CLI.
pub fn company_choice(
    a: &App,
    c: &Connection,
    provider: &str,
    choice: &mut bot_config::ModelChoice,
) -> Result<(), String> {
    let catalogue = company_catalogue(a, c).map_err(|_| "无法读取模型设置")?;
    let reference = choice
        .vendor
        .clone()
        .zip(choice.model.clone())
        .map(|(vendor, model)| hooks::ModelRef { vendor, model });
    let (engine, selected) = company_model_ref(&catalogue, reference.as_ref(), choice.clone())?;
    if engine != provider || selected.vendor != choice.vendor {
        return Err(COMPANY_MODEL_REQUIRED.into());
    }
    *choice = selected;
    Ok(())
}

/// Recheck the concrete selection just before launching. The company can change its list
/// while a turn prepares its workspace or finishes on the previous engine.
pub fn check_company_launch(
    a: &App,
    provider: &str,
    choice: &bot_config::ModelChoice,
) -> Result<(), String> {
    if !a.hooks.policy().company_models(a) {
        return Ok(());
    }
    if choice.model.is_none() {
        return Err(COMPANY_MODEL_REQUIRED.into());
    }
    company_choice(a, &a.db.lock().unwrap(), provider, &mut choice.clone())
}
/// The whole set each time, so two tabs settle on the last one saved.
pub async fn set_choices(
    State(a): State<App>,
    Path(id): Path<String>,
    Query(on): Query<On>,
    Json(choices): Json<ProviderChoices>,
) -> ApiResult {
    let copy = json!({"preferred":choices.preferred,"hidden":choices.hidden,"added":choices.added});
    let (on_desktop, reset) = {
        let c = a.db.lock().unwrap();
        let tx = c.unchecked_transaction()?;
        let cli = vendor_engine(&tx, &id)?.is_none();
        let computer = on.computer.filter(|_| cli);
        let changed = cli
            && match &computer {
                Some(node) => preferred_on(&tx, node, &id),
                None => preferred(&tx, &id),
            } != choices.preferred;
        match &computer {
            Some(node) => write_choices_on(&tx, node, &id, choices)?,
            None => write_choices(&tx, &id, choices)?,
        }
        let mut reset = Vec::new();
        // A standalone executor has provider settings but no Bot workbench.
        if changed && crate::schema::table_exists(&tx, "bots")? {
            let assigned = a.hooks.execution().chosen_all(&a, &tx)?;
            let mut bots = tx.prepare("SELECT id FROM bots WHERE provider=?1")?;
            for bot in bots.query_map([&id], |r| r.get::<_, String>(0))? {
                let bot = bot?;
                if assigned.get(&bot) == computer.as_ref()
                    && bot_config::reset_cli_models(&tx, &bot)?
                {
                    reset.push(bot);
                }
            }
        }
        tx.commit()?;
        (computer, reset)
    };
    if !reset.is_empty() {
        a.sync.bump_bots();
        for bot in reset {
            a.sync.bump_chat(&bot);
        }
    }
    // A CLI's choices are the computer's: in a team the entry forwards them with owner checks;
    // here a personal workbench forwards best effort to the owner's desktop.
    // Known limit: best effort; a desktop away keeps the old copy until they are saved again.
    if let Some(computer) =
        on_desktop.filter(|_| a.hooks.policy().member(&a).is_some() && !a.hooks.policy().shared(&a))
    {
        let request = json!({"method":"PATCH","path":format!("/api/providers/{id}"),"body":copy});
        let _ = a.hooks.execution().ask(&a, &computer, request).await;
    }
    Ok(Json(json!({ "id": id })))
}
/// [`write_choices`] for a CLI on another of the owner's desktops.
fn write_choices_on(
    c: &Connection,
    computer: &str,
    id: &str,
    choices: ProviderChoices,
) -> Result<(), ApiError> {
    choices.validate_ids()?;
    if !runner::known(id) {
        return Err(ApiError(StatusCode::NOT_FOUND, "未知的引擎".into()));
    }
    c.execute(
        "INSERT INTO computer_provider_choices(computer,id,preferred,hidden,added) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(computer,id) DO UPDATE SET preferred=excluded.preferred,hidden=excluded.hidden,added=excluded.added",
        params![
            computer,
            id,
            choices.preferred,
            json!(choices.hidden).to_string(),
            json!(choices.added).to_string()
        ],
    )?;
    Ok(())
}
impl ProviderChoices {
    fn model_ids(&self) -> impl Iterator<Item = &String> {
        self.preferred.iter().chain(&self.hidden).chain(&self.added)
    }

    fn validate_ids(&self) -> Result<(), ApiError> {
        if self.hidden.len().max(self.added.len()) > MAX_VENDOR_MODELS
            || !self
                .model_ids()
                .all(|model| bot_config::valid_choice(model))
        {
            return Err(bad("模型 ID 无效"));
        }
        Ok(())
    }
}

fn validate_choices(_id: &str, choices: &ProviderChoices) -> Result<(), ApiError> {
    #[cfg(windows)]
    if _id == "opencode"
        && choices
            .model_ids()
            .any(|model| model != WINDOWS_OPENCODE_MODEL)
    {
        return Err(bad("Windows 上的 OpenCode 只用 DeepSeek V4.1 Flash Free"));
    }
    choices.validate_ids()?;
    if choices
        .efforts
        .iter()
        .flatten()
        .any(|l| !LEVELS.contains(&l.as_str()))
    {
        return Err(bad("思考强度无效"));
    }
    Ok(())
}

fn decode_company_provider_choices(id: &str, choices: &Value) -> Result<ProviderChoices, ApiError> {
    let choices = serde_json::from_value(choices.clone()).map_err(|_| bad("模型设置无效"))?;
    validate_choices(id, &choices)?;
    Ok(choices)
}

/// The complete settings payload accepted by the personal vendor editor.
#[cfg(unix)]
pub fn company_provider_choices(id: &str, choices: &Value) -> Result<Value, ApiError> {
    Ok(json!(decode_company_provider_choices(id, choices)?))
}

fn write_choices(c: &Connection, id: &str, choices: ProviderChoices) -> Result<(), ApiError> {
    validate_choices(id, &choices)?;
    let vendor = vendor_engine(c, id)?.is_some();
    if !vendor && !runner::known(id) {
        return Err(ApiError(StatusCode::NOT_FOUND, "未知的引擎".into()));
    }
    c.execute(
        "INSERT INTO provider_choices(id,preferred,hidden,added) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET preferred=excluded.preferred,hidden=excluded.hidden,added=excluded.added",
        params![
            id,
            choices.preferred,
            json!(choices.hidden).to_string(),
            json!(choices.added).to_string()
        ],
    )?;
    if vendor {
        c.execute(
            "UPDATE model_vendors SET efforts=?2,fast=?3 WHERE id=?1",
            params![
                id,
                choices.efforts.map(|levels| json!(levels).to_string()),
                choices.fast
            ],
        )?;
    }
    Ok(())
}
/// A vendor's saved choices as [`set_choices`] takes them.
#[cfg(test)]
fn choices_of(c: &Connection, id: &str) -> rusqlite::Result<Value> {
    let none = json!({"preferred":null,"hidden":[],"added":[]});
    let mut choices = choices_for(c, id)?.unwrap_or(none);
    let (efforts, fast) = c
        .query_row(
            "SELECT efforts,fast FROM model_vendors WHERE id=?1",
            [id],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?
        .unwrap_or_default();
    choices["efforts"] = efforts
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    choices["fast"] = fast.into();
    Ok(choices)
}
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn local_vendor_choices(c: &Connection, id: &str, choices: &Value) -> Result<(), ApiError> {
    let choices = serde_json::from_value(choices.clone()).map_err(|_| bad("模型设置无效"))?;
    write_choices(c, id, choices)
}

#[cfg(test)]
mod tests;
