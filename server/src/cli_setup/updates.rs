use super::*;

/// npm's name for each CLI whose newest version it can tell. Cursor publishes no such number, and
/// Antigravity updates itself.
pub(super) fn package(provider: &str) -> Option<&'static str> {
    match provider {
        "claude" => Some("@anthropic-ai/claude-code"),
        "codex" => Some("@openai/codex"),
        "opencode" => Some("opencode-ai"),
        _ => None,
    }
}
/// The first `1.2.3` in what a CLI prints, whatever it puts around it.
pub fn version(text: &str) -> Option<Vec<u64>> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|word| word.trim_matches('.'))
        .find_map(|word| {
            let parts = word
                .split('.')
                .map(str::parse)
                .collect::<Result<Vec<u64>, _>>()
                .ok()?;
            (parts.len() == 3).then_some(parts)
        })
}
pub(super) fn shown(version: &[u64]) -> String {
    version
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}
// OpenCode 1 and 2 share an executable name but each has its own update channel.
fn update_package(provider: &str, installed: &[u64]) -> Option<&'static str> {
    match (provider, installed.first()) {
        ("opencode", Some(1)) => package(provider),
        ("opencode", Some(2)) => Some("@opencode/cli"),
        ("opencode", _) => None,
        _ => package(provider),
    }
}

fn same_version_line(provider: &str, one: &[u64], other: &[u64]) -> bool {
    provider != "opencode" || one.first() == other.first()
}

fn is_update(provider: &str, current: &[u64], latest: &[u64]) -> bool {
    latest > current && same_version_line(provider, current, latest)
}

pub(super) async fn newest(
    client: &reqwest::Client,
    timeout: Duration,
    user_agent: &str,
    provider: &str,
    current: &[u64],
) -> Option<Vec<u64>> {
    let url = format!(
        "https://registry.npmjs.org/{}/latest",
        update_package(provider, current)?
    );
    let answer: Value = client
        .get(url)
        .timeout(timeout)
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let latest = version(answer["version"].as_str()?)?;
    same_version_line(provider, current, &latest).then_some(latest)
}
async fn current(a: &crate::App, binary: &str) -> Option<Vec<u64>> {
    let output = timeout(
        Duration::from_secs(10),
        providers::cli(a, binary).arg("--version").output(),
    )
    .await
    .ok()?
    .ok()?;
    output
        .status
        .success()
        .then(|| version(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}
fn is_single_segment(part: &str) -> bool {
    let mut components = std::path::Path::new(part).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}
/// Resolves a target under `root` only if every intermediate directory is a real directory (never
/// a symlink). The leaf itself may be a symlink (npm links `bin/<binary>` into `node_modules`).
pub(super) fn safe_target_under(
    root: &std::path::Path,
    parts: &[&str],
) -> Option<std::path::PathBuf> {
    let (&leaf, parents) = parts.split_last()?;
    let mut current = root.to_path_buf();
    for &part in parents {
        if !is_single_segment(part) {
            return None;
        }
        current.push(part);
        let meta = std::fs::symlink_metadata(&current).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
    }
    if !is_single_segment(leaf) {
        return None;
    }
    current.push(leaf);
    std::fs::symlink_metadata(&current).ok()?;
    Some(current)
}
fn provider_busy(
    c: &Connection,
    stops: &Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
    provider: &str,
) -> rusqlite::Result<bool> {
    // A desktop working for another primary has no tasks, only the runs it was given.
    let keeps_tasks = crate::schema::table_exists(c, "tasks")?;
    let runs_here = crate::default_lifecycle_hooks().work_computer_runs_here(provider);
    if runs_here || !keeps_tasks {
        return Ok(runs_here);
    }
    let active: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks t JOIN task_context x ON x.task_id=t.id WHERE x.provider=?1 AND t.status IN ('queued','running'))",
        [provider],
        |row| row.get(0),
    )?;
    let cleaning = stops.lock().unwrap().keys().any(|task| {
        c.query_row(
            "SELECT provider=?1 FROM task_context WHERE task_id=?2",
            params![provider, task],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(true)
    });
    Ok(active || cleaning)
}
pub(super) struct CleanupGuard {
    cli: Arc<Jobs>,
    provider: String,
}
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        self.cli.0.lock().unwrap().cleaning.remove(&self.provider);
    }
}
/// Reserves a cleanup slot under the same DB -> stops -> CLI lock order as `reserve()`, then
/// releases all mutexes so the sandboxed removal runs without holding any lock.
pub(super) fn reserve_cleanup(a: &App, provider: &str) -> Option<CleanupGuard> {
    let c = a.db.lock().unwrap();
    if provider_busy(&c, &a.stops, provider).unwrap_or(true) {
        return None;
    }
    let mut state = a.cli.0.lock().unwrap();
    if a.cli.1.load(Ordering::SeqCst)
        || state.jobs.get(provider).is_some_and(Job::active)
        || state.cleaning.contains(provider)
    {
        return None;
    }
    state.cleaning.insert(provider.to_owned());
    Some(CleanupGuard {
        cli: a.cli.clone(),
        provider: provider.to_owned(),
    })
}
/// A host can have several signed-in workbenches using one program. Hold their
/// existing task reservations for the change, without sharing any login jobs.
pub fn hold_cli_users(a: &App, peers: &[App], providers: &[&str]) -> Result<impl Drop, ApiError> {
    let mut held = Vec::new();
    for peer in peers.iter().filter(|p| !Arc::ptr_eq(&p.cli, &a.cli)) {
        for id in providers {
            held.push(
                reserve_cleanup(peer, id)
                    .ok_or_else(|| conflict("CLI 正在处理消息或设置中，请稍后再试。"))?,
            );
        }
    }
    Ok(held)
}

const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// When the updates were last looked for, what was found, and whether a look is under way.
#[derive(Default)]
pub(super) struct Found {
    pub(super) list: Mutex<(Option<std::time::Instant>, Vec<Value>)>,
    checking: std::sync::atomic::AtomicBool,
}
async fn check(a: App) {
    crate::service::wait_terminal_path().await;
    let mut found = Vec::new();
    let client = crate::http_client::shared();
    for (id, name, binary) in runner::ENGINES {
        let present = crate::readiness::installed(&a, binary);
        if package(id).is_none() || !runner::enabled(id) || !present {
            continue;
        }
        // Probing never repairs or removes an installation, even on a transient failure.
        let Some(now) = current(&a, binary).await else {
            continue;
        };
        let Some(latest) = newest(
            client,
            Duration::from_secs(10),
            "Genmubot CLI updates",
            id,
            &now,
        )
        .await
        else {
            continue;
        };
        if is_update(id, &now, &latest) {
            #[cfg(not(windows))]
            if upgrade_command(&a, id, binary, &latest).is_none() {
                continue;
            }
            #[cfg(windows)]
            if readiness::external_provider(id) && external_upgrade(&a, id, &latest).is_none() {
                continue;
            }
            found.push(json!({"id":id,"name":name,"current":shown(&now),"latest":shown(&latest)}));
        }
    }
    let last = &a.cli.2;
    *last.list.lock().unwrap() = (Some(std::time::Instant::now()), found);
    last.checking
        .store(false, std::sync::atomic::Ordering::SeqCst);
}
/// Answers at once from the last look, and looks again in the background when that is old.
pub fn updates(a: &App) -> Vec<Value> {
    let last = &a.cli.2;
    let (at, list) = last.list.lock().unwrap().clone();
    let stale = at.is_none_or(|at| at.elapsed() > CHECK_EVERY);
    if stale
        && !cfg!(test)
        && !a.hooks.test().is_some_and(|t| t.skip_external_network())
        && !last
            .checking
            .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        tokio::spawn(check(a.clone()));
    }
    list
}
/// Pick the same executable as a turn. Never use an unrelated npm prefix or
/// install over a different package just because it occurs later on PATH.
#[cfg(not(windows))]
fn upgrade_command(
    a: &App,
    provider: &str,
    binary: &str,
    target: &[u64],
) -> Option<(Command, Option<tempfile::TempDir>)> {
    let path = a.hooks.execution().cli_path(a)?;
    let link = readiness::executable_on_path(binary, Some(&path))?;
    let real = link.canonicalize().ok()?;
    let scope = a.hooks.execution();
    let root = scope.cli_install_root(a);
    if root
        .as_deref()
        .or_else(|| scope.cli_home(a))
        .is_some_and(|home| !real.starts_with(home) || !link.starts_with(home))
    {
        return None;
    }
    Some((
        selected_upgrade(a, provider, &link, &real, &path, target)?,
        None,
    ))
}

#[cfg(not(windows))]
fn selected_upgrade(
    a: &App,
    provider: &str,
    link: &std::path::Path,
    real: &std::path::Path,
    path: &std::ffi::OsStr,
    target: &[u64],
) -> Option<Command> {
    if let Some(package) = packages::identify(provider, link, real) {
        if let packages::Package::Npm { name, .. } = &package {
            if *name != update_package(provider, target)? {
                return None;
            }
        }
        return package.command(a, Some(path), Some(target));
    }
    let mut command = match provider {
        "claude" => {
            let mut command = providers::cli(a, link);
            command.arg("update");
            command
        }
        "codex" if link == cli_home_of_app(a).join(".local/bin/codex") => {
            let mut command = providers::cli(a, "bash");
            command.args(["-o", "pipefail", "-c", installer(provider)?]);
            command
        }
        "opencode" if real.ends_with(".opencode/bin/opencode") => {
            let home = real.ancestors().nth(3)?;
            let mut command = providers::cli(a, real);
            command
                .args(["upgrade", "--method", "curl", &shown(target)])
                .env("HOME", home);
            command
        }
        _ => return None,
    };
    command.env("NO_COLOR", "1").env("PATH", path);
    Some(command)
}

#[cfg(windows)]
fn external_upgrade(a: &App, provider: &str, target: &[u64]) -> Option<Command> {
    let selected = readiness::windows_program(provider)?;
    let real = selected.canonicalize().ok()?;
    if let Some(package) = packages::identify(provider, &selected, &real) {
        return package.command(a, crate::service::resolved_path().as_deref(), Some(target));
    }
    if provider != "claude" || plan_uninstall_windows(provider).is_err() {
        return None;
    }
    let mut command = providers::cli(a, selected);
    command.arg("update");
    Some(command)
}

#[cfg(windows)]
fn upgrade_command(
    a: &App,
    provider: &str,
    _: &str,
    target: &[u64],
) -> Option<(Command, Option<tempfile::TempDir>)> {
    if readiness::external_provider(provider) {
        return Some((external_upgrade(a, provider, target)?, None));
    }
    let (mut command, stage) = windows::managed_install(a, provider).ok()?;
    if provider == "opencode" {
        command.env(windows::OPENCODE_TARGET, shown(target));
    }
    Some((command, Some(stage)))
}

/// Reserve the complete batch under the same DB mutex that creates queued turns.
/// The immutable execution snapshot (not the bot's current provider) owns a CLI.
fn reserve(a: &App, providers: &[String]) -> Result<Vec<String>, ApiError> {
    let c = a.db.lock().unwrap();
    for provider in providers {
        if provider_busy(&c, &a.stops, provider).map_err(|_| bad("没能检查 CLI 正在进行的任务"))?
        {
            return Err(conflict("CLI 正在处理消息，请等任务结束后再升级。"));
        }
    }
    let mut state = a.cli.0.lock().unwrap();
    if a.cli.1.load(Ordering::SeqCst) {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "服务器正在关闭".into(),
        ));
    }
    if providers
        .iter()
        .any(|id| state.jobs.get(id).is_some_and(Job::active) || state.cleaning.contains(id))
    {
        return Err(conflict("这个 CLI 正在设置中"));
    }
    Ok(providers
        .iter()
        .map(|provider| {
            let id = Uuid::new_v4().to_string();
            state.jobs.insert(
                provider.clone(),
                Job {
                    id: id.clone(),
                    stage: "upgrading",
                    ..Default::default()
                },
            );
            id
        })
        .collect())
}

fn checked_version(
    provider: &str,
    actual: Option<Vec<u64>>,
    expected: &[u64],
) -> Result<(), String> {
    match actual {
        Some(actual)
            if actual.as_slice() >= expected && same_version_line(provider, &actual, expected) =>
        {
            Ok(())
        }
        Some(actual) => Err(format!(
            "升级后的版本仍是 {}，需要 {}。",
            shown(&actual),
            shown(expected)
        )),
        None => Err("升级后无法回读 CLI 版本。".into()),
    }
}
// The user may have updated or switched the active CLI since the last poll.
fn upgrade_needed(provider: &str, current: Option<&[u64]>, target: &[u64]) -> bool {
    current.is_some_and(|current| is_update(provider, current, target))
}

/// Every CLI that has a newer version, one after another: two npm installs at once trip on each other.
pub async fn upgrade(State(a): State<App>) -> ApiResult {
    upgrade_now(&a)
}

pub fn upgrade_now(a: &App) -> ApiResult {
    upgrade_shared(a, &[])
}

pub fn upgrade_shared(a: &App, peers: &[App]) -> ApiResult {
    let a = a.clone();
    let mut due = Vec::new();
    for update in updates(&a) {
        let id = update["id"]
            .as_str()
            .ok_or_else(|| bad("CLI 更新信息无效"))?;
        let binary = runner::ENGINES
            .iter()
            .find(|(provider, _, _)| *provider == id)
            .map(|item| item.2)
            .ok_or_else(|| bad("未知的 CLI 更新"))?;
        let expected = update["latest"]
            .as_str()
            .and_then(version)
            .ok_or_else(|| bad("CLI 更新的版本号无效"))?;
        due.push((id.to_owned(), binary, expected));
    }
    if due.is_empty() {
        return Err(conflict("没有可升级的 CLI，请刷新版本后重试。"));
    }
    let started: Vec<String> = due.iter().map(|item| item.0.clone()).collect();
    let ids: Vec<_> = started.iter().map(String::as_str).collect();
    let held = hold_cli_users(&a, peers, &ids)?;
    let reserved = reserve(&a, &started)?;
    tokio::spawn(async move {
        let _held = held;
        let last = &a.cli.2;
        for ((id, binary, expected), job) in due.into_iter().zip(reserved) {
            let installed = current(&a, binary).await;
            let still_due = upgrade_needed(&id, installed.as_deref(), &expected);
            let command = still_due
                .then(|| upgrade_command(&a, &id, binary, &expected))
                .flatten();
            let outcome = match command {
                Some((command, _stage)) => {
                    match run(&a, &id, &job, command, INSTALL_LIMIT, false).await {
                        Ok(_) => checked_version(&id, current(&a, binary).await, &expected),
                        Err(error) => Err(format!("升级没有完成：{error}")),
                    }
                }
                // A completed terminal update invalidates the offer. An unavailable
                // version check must not silently install over the selected program.
                None if !still_due && installed.is_some() => Ok(()),
                None => Err("无法启动此 CLI 的官方升级程序。".into()),
            };
            // What was just upgraded is no longer due, before the client sees the job end.
            if outcome.is_ok() {
                last.list
                    .lock()
                    .unwrap()
                    .1
                    .retain(|update| update["id"] != id.as_str());
            }
            settle(&a, &id, &job, outcome);
        }
        a.probes.forget();
        a.limits.forget();
        runner::local_vault::clear_native_check_cache();
        runner::command::clear_cursor_plugin_cache();
        crate::readiness::clear_installed_cache();
        a.warm_pool.evict_all();
        a.sync.bump_boot();
        last.list.lock().unwrap().0 = None;
    });
    Ok(Json(json!({ "started": started })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_desktop_without_tasks_of_its_own_can_still_tell_an_engine_is_free() {
        let c = Connection::open_in_memory().unwrap();
        let stops = Mutex::new(HashMap::new());
        assert!(!provider_busy(&c, &stops, "engine-nobody-runs").unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_removal_waits_for_active_tasks_and_does_not_hold_cli_lock() {
        let (a, _dir) = crate::tests::with_bot();
        // Running task blocks cleanup even if the bot's current provider changed.
        a.db.lock()
            .unwrap()
            .execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('run-1','b','x','running','run-1')",
                [],
            )
            .unwrap();
        a.db.lock()
            .unwrap()
            .execute("UPDATE bots SET provider='claude' WHERE id='b'", [])
            .unwrap();
        assert!(reserve_cleanup(&a, "codex").is_none());

        // Queued task also blocks cleanup.
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='queued' WHERE id='run-1'", [])
            .unwrap();
        assert!(reserve_cleanup(&a, "codex").is_none());

        // Stopping/cleaning task in `a.stops` also blocks cleanup.
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='done' WHERE id='run-1'", [])
            .unwrap();
        let (stop, _rx) = tokio::sync::watch::channel(false);
        a.stops.lock().unwrap().insert("run-1".into(), stop);
        assert!(reserve_cleanup(&a, "codex").is_none());
        a.stops.lock().unwrap().clear();

        // Active CLI job blocks cleanup.
        let job = a.cli.begin("codex", "upgrading").unwrap();
        assert!(reserve_cleanup(&a, "codex").is_none());

        // Once settled as failed, cleanup reservation succeeds, keeps the failed job snapshot,
        // does not hold the mutex, and blocks concurrent work until released.
        settle(&a, "codex", &job, Err("upgrade failed".into()));
        {
            let _guard = reserve_cleanup(&a, "codex").expect("cleanup slot should be available");
            assert!(a.cli.0.try_lock().is_ok());
            assert!(a.cli.upgrading("codex"));
            assert!(a.cli.begin("codex", "signing_in").is_err());
            assert!(reserve(&a, &["codex".into()]).is_err());
            assert!(!a.cli.close());
            assert!(cancel(State(a.clone()), Path("codex".into()))
                .await
                .is_err());
            assert!(a
                .cli
                .snapshot()
                .iter()
                .any(|j| j["provider"] == "codex" && j["stage"] == "failed"));
        }
        assert!(!a.cli.upgrading("codex"));
    }

    #[test]
    fn versions_come_out_of_whatever_each_cli_prints() {
        for (printed, wanted) in [
            ("2.1.4 (Claude Code)\n", vec![2, 1, 4]),
            ("codex-cli 0.98.0\n", vec![0, 98, 0]),
            ("0.66.0\n", vec![0, 66, 0]),
            ("opencode 1.19.5", vec![1, 19, 5]),
        ] {
            assert_eq!(version(printed).unwrap(), wanted);
        }
        assert!(version("1.20.0") > version("1.19.5"));
        assert_eq!(version("v2"), None);
        assert_eq!(version("1..3"), None);
        assert_eq!(version("1.2.3.4"), None);
        assert_eq!(shown(&[1, 19, 5]), "1.19.5");
    }

    #[test]
    fn opencode_updates_stay_on_the_installed_version_line() {
        let one = [1, 19, 6];
        let two = [2, 4, 4];
        assert_eq!(update_package("opencode", &one), Some("opencode-ai"));
        assert_eq!(update_package("opencode", &two), Some("@opencode/cli"));
        assert_eq!(update_package("opencode", &[3, 0, 0]), None);
        // The installer checks again in case the executable changed since discovery.
        assert!(!upgrade_needed("opencode", Some(&one), &two));
        assert!(!upgrade_needed("opencode", Some(&two), &one));
        assert!(!upgrade_needed("opencode", None, &one));
        assert!(!upgrade_needed("opencode", Some(&one), &one));
        assert!(upgrade_needed("opencode", Some(&[1, 19, 5]), &one));
        assert!(!is_update("opencode", &one, &two));
        assert!(!is_update("opencode", &one, &one));
        assert!(is_update("opencode", &[1, 19, 5], &one));
        assert!(is_update("opencode", &[2, 4, 3], &two));
        assert!(is_update("claude", &one, &two));
        for provider in ["claude", "codex"] {
            assert!(upgrade_needed(provider, Some(&one), &two));
            assert!(!upgrade_needed(provider, Some(&two), &two));
            assert!(!upgrade_needed(provider, Some(&two), &one));
            assert!(!upgrade_needed(provider, None, &two));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn opencode_updates_the_selected_installation_and_package() {
        use std::{ffi::OsStr, os::unix::fs::PermissionsExt, path::Path};

        let a = crate::solo_app();
        let temp = tempfile::tempdir().unwrap();
        // Match upgrade_command's canonical executable even when TMPDIR is a symlink.
        let prefix = temp
            .path()
            .canonicalize()
            .unwrap()
            .join("selected npm prefix");
        let npm = prefix.join("bin/npm");
        std::fs::create_dir_all(npm.parent().unwrap()).unwrap();
        std::fs::write(&npm, "").unwrap();
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = OsStr::new("/another/npm/bin");
        for (target, package, version) in [
            ([1, 19, 6], "opencode-ai", "1.19.6"),
            ([2, 4, 4], "@opencode/cli", "2.4.4"),
        ] {
            let executable = prefix
                .join("lib/node_modules")
                .join(package)
                .join("bin/opencode");
            let command = selected_upgrade(
                &a,
                "opencode",
                &prefix.join("bin/opencode"),
                &executable,
                path,
                &target,
            )
            .unwrap();
            let command = command.as_std();
            assert_eq!(command.get_program(), npm.as_os_str());
            let release = format!("{package}@{version}");
            assert!(command.get_args().eq([
                OsStr::new("install"),
                OsStr::new("--global"),
                OsStr::new("--prefix"),
                prefix.as_os_str(),
                OsStr::new(&release),
            ]));
        }
        let home = Path::new("/selected home");
        let executable = home.join(".opencode/bin/opencode");
        let native =
            selected_upgrade(&a, "opencode", &executable, &executable, path, &[2, 4, 4]).unwrap();
        let native = native.as_std();
        assert_eq!(native.get_program(), executable.as_os_str());
        assert!(native
            .get_args()
            .eq(["upgrade", "--method", "curl", "2.4.4"]));
        assert_eq!(
            native.get_envs().find(|(key, _)| *key == "HOME"),
            Some((OsStr::new("HOME"), Some(home.as_os_str()))),
        );
        let portable = Path::new("/usr/local/bin/opencode");
        assert!(selected_upgrade(&a, "opencode", portable, portable, path, &[2, 4, 4]).is_none());
    }

    #[test]
    fn an_upgrade_is_successful_only_after_the_new_binary_reports_its_version() {
        assert!(checked_version("claude", Some(vec![2, 1, 319]), &[2, 1, 319]).is_ok());
        assert!(checked_version("claude", Some(vec![2, 1, 320]), &[2, 1, 319]).is_ok());
        assert!(checked_version("claude", Some(vec![2, 1, 318]), &[2, 1, 319]).is_err());
        assert!(checked_version("claude", None, &[2, 1, 319]).is_err());
        assert!(checked_version("opencode", Some(vec![1, 19, 7]), &[1, 19, 6]).is_ok());
        assert!(checked_version("opencode", Some(vec![2, 4, 4]), &[1, 19, 6]).is_err());
    }

    #[test]
    fn upgrades_refuse_an_active_immutable_provider_and_process_cleanup() {
        let (a, _home) = crate::tests::with_bot();
        a.db.lock().unwrap().execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('upgrade-task','b','x','running','upgrade-task')",[]).unwrap();
        // Changing the current bot must not disguise the running Codex process.
        a.db.lock()
            .unwrap()
            .execute("UPDATE bots SET provider='claude' WHERE id='b'", [])
            .unwrap();
        assert!(reserve(&a, &["codex".into()]).is_err());
        a.db.lock()
            .unwrap()
            .execute("UPDATE tasks SET status='done' WHERE id='upgrade-task'", [])
            .unwrap();
        let (stop, _receiver) = tokio::sync::watch::channel(false);
        a.stops.lock().unwrap().insert("upgrade-task".into(), stop);
        assert!(reserve(&a, &["codex".into()]).is_err());
        a.stops.lock().unwrap().clear();
        assert!(reserve(&a, &["codex".into()]).is_ok());
        assert!(a.cli.upgrading("codex"));
    }

    #[test]
    fn shared_program_maintenance_respects_each_workbench_without_sharing_logins() {
        let a = crate::solo_app();
        let alice = crate::solo_app();
        let bob = crate::solo_app();
        let peers = [a.clone(), alice.clone(), bob.clone()];
        let login = bob.cli.begin("claude", "signing_in").unwrap();
        assert!(hold_cli_users(&a, &peers, &["codex", "claude"]).is_err());
        assert!(!alice.cli.upgrading("codex") && !bob.cli.upgrading("codex"));
        settle(&bob, "claude", &login, Ok(()));
        let held = hold_cli_users(&a, &peers, &["claude"]).unwrap();
        assert!(!a.cli.upgrading("claude"));
        assert!(alice.cli.upgrading("claude") && bob.cli.upgrading("claude"));
        assert!(!alice.cli.upgrading("codex"));
        assert!(alice.cli.snapshot().is_empty());
        drop(held);
        assert!(!alice.cli.upgrading("claude") && !bob.cli.upgrading("claude"));
    }

    #[test]
    fn reserving_updates_is_atomic_when_another_setup_is_busy() {
        let (a, _home) = crate::tests::with_bot();
        a.cli.begin("claude", "signing_in").unwrap();
        assert!(reserve(&a, &["codex".into(), "claude".into()]).is_err());
        assert!(!a.cli.upgrading("codex"));
        assert!(!a.cli.0.lock().unwrap().jobs.contains_key("codex"));
    }

    #[tokio::test]
    async fn cancelling_setup_cannot_release_an_active_upgrade_reservation() {
        let (a, _home) = crate::tests::with_bot();
        reserve(&a, &["claude".into()]).unwrap();
        assert!(cancel(State(a.clone()), Path("claude".into()))
            .await
            .is_err());
        assert!(a.cli.upgrading("claude"));
    }
}
