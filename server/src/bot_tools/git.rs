//! A Bot changes code on GitHub with git, not file by file through the API: `github_clone`
//! clones with the GitHub connector's token, and `github_push` puts what the Bot committed on
//! an action that follows the Bot's approval settings. The token only ever sits in the environment of a
//! git the server runs, never in the clone, and nothing of the Bot's repository (its config,
//! its hooks) runs here: the Bot's repository is the Bot's, so untrusted.
use super::*;
use crate::attachments::workspace_files::{
    one_link, open_workspace_child, open_workspace_list_dir, open_workspace_root,
    workspace_names_up_to, CloneDestination,
};
use crate::connectors::GitHubGrant;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// The method of a push's approval request. `connectors::Hub::classify` refuses it, so only
/// `github_push` makes one.
pub const PUSH: &str = "PUSH";
/// Inside the 120 seconds the run's bridge gives a tool call.
const TIMEOUT: Duration = Duration::from_secs(100);
/// Only a single selected branch travels between a team workbench and its node.
pub const BUNDLE_LIMIT: u64 = 256 * 1024 * 1024;

/// Which repository each clone came from: a push goes back there, whatever the clone's remote
/// says by then.
pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS github_clones(bot_id TEXT NOT NULL,path TEXT NOT NULL,repo TEXT NOT NULL,base TEXT NOT NULL,repo_id INTEGER,PRIMARY KEY(bot_id,path));")
}

#[cfg(unix)]
pub const SANDBOX_GIT_CONFIG: &str = "workspace.gitconfig";

/// The team service owns new checkouts, while Git runs as the member's sandbox UID. The
/// sandbox's read-only run inputs carry only the exact checkouts this workspace can see.
#[cfg(unix)]
pub fn write_sandbox_git_config(
    c: &Connection,
    bot: &str,
    root: &Path,
    input: &Path,
) -> std::io::Result<()> {
    use std::io::{Error, Write};
    use std::os::unix::fs::PermissionsExt;

    let mut query = c
        .prepare("SELECT path FROM github_clones WHERE bot_id=?1 ORDER BY path")
        .map_err(Error::other)?;
    let paths = query
        .query_map([bot], |row| row.get::<_, String>(0))
        .map_err(Error::other)?;
    let mut config = tempfile::NamedTempFile::new_in(input)?;
    writeln!(config, "[safe]")?;
    for path in paths {
        let path = path.map_err(Error::other)?;
        if Path::new(&path).parent() == Some(root) {
            let path = path
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\t', "\\t")
                .replace('\n', "\\n");
            writeln!(config, "    directory = \"{path}\"")?;
        }
    }
    config
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o640))?;
    config.persist(input.join(SANDBOX_GIT_CONFIG))?;
    Ok(())
}

fn repo_name(repo: &str) -> Option<&str> {
    let (owner, name) = repo.split_once('/')?;
    (crate::bot_pulls::part(owner, b"")
        && crate::bot_pulls::part(name, b"._")
        && !name.starts_with('.'))
    .then_some(name)
}

/// A branch name git and GitHub both take, which git can't read as an option.
fn branch_ok(branch: &str) -> bool {
    branch.len() <= 200
        && !branch.contains("..")
        && branch.split('/').all(|part| {
            crate::bot_pulls::part(part, b"._")
                && !part.starts_with(['-', '.'])
                && !part.ends_with(".lock")
        })
}

/// git as the server runs it: no system or user config, no hooks or fsmonitor, no lazy fetch,
/// no prompts, and only HTTPS (plus local file in unit tests). `settings` go in the environment,
/// so they are never written into a repository or shown in a process list.
fn git(settings: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new("git");
    cmd.env_clear();
    if let Some(path) = crate::service::resolved_path() {
        cmd.env("PATH", path);
    }
    for name in ["SYSTEMROOT", "TMPDIR", "TEMP"]
        .into_iter()
        .chain(crate::service::PROXY_VARS)
    {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    let mut all: Vec<(&str, &str)> = vec![
        ("core.hooksPath", "/dev/null"),
        ("core.fsmonitor", "false"),
        // The owner reads the changed files' names on the push card.
        ("core.quotePath", "false"),
        // A team member's folder belongs to their sandbox's user, not the service's.
        ("safe.directory", "*"),
        ("protocol.allow", "never"),
        ("protocol.https.allow", "always"),
    ];
    #[cfg(test)]
    all.push(("protocol.file.allow", "always"));
    #[cfg(windows)]
    all.push(("http.sslBackend", "schannel"));
    all.extend_from_slice(settings);
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_CONFIG_COUNT", all.len().to_string());
    for (i, (key, value)) in all.into_iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{i}"), key)
            .env(format!("GIT_CONFIG_VALUE_{i}"), value);
    }
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    cmd
}

/// What git printed on success; its complaint, with `secrets` blotted out, on failure.
async fn run(cmd: &mut Command, secrets: &[&str]) -> Result<String, String> {
    let output = tokio::time::timeout(TIMEOUT, cmd.output())
        .await
        .map_err(|_| "git 超过 100 秒没做完".to_owned())?
        .map_err(|e| format!("没能运行 git：{e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    let mut said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        said = said.replace(secret, "***");
        if let Some(encoded) = secret.strip_prefix("Authorization: Basic ") {
            said = said.replace(encoded, "***");
        }
    }
    said.truncate(said.floor_char_boundary(2000));
    Err(format!("git 出错：{said}"))
}

/// The header git sends GitHub. Any user name goes with a token; GitHub's own is this one.
fn auth(token: &str) -> String {
    use base64::Engine;
    let pair = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
    format!("Authorization: Basic {pair}")
}

fn get(repo: &str) -> ConnectorRequest {
    ConnectorRequest {
        connector: "github".into(),
        method: "GET".into(),
        path: format!("/repos/{repo}"),
        query: Default::default(),
        body: None,
    }
}

fn default_branch(answer: &Value, repo: &str) -> Result<String, String> {
    answer["data"]["default_branch"]
        .as_str()
        .filter(|_| answer["status"] == 200)
        .map(str::to_owned)
        .ok_or_else(|| format!("GitHub 上找不到 {repo}，或者这个连接看不到它"))
}

fn repository_id(repository: &Value) -> Result<i64, String> {
    repository["id"]
        .as_i64()
        .filter(|&id| id > 0)
        .ok_or_else(|| "GitHub 没有返回可确认的仓库 ID。".into())
}

fn same_repository(repository: &Value, id: i64) -> Result<(), String> {
    if repository_id(repository)? != id {
        return Err("同名 GitHub 仓库已变更，请重新用 github_clone 克隆。".into());
    }
    Ok(())
}

fn unsafe_repository() -> ApiError {
    bad("仓库不是普通的 github_clone 克隆（有软链或指向别处的设置），推不了")
}

const SNAPSHOT_SIZE_ERROR: &str = "Git 仓库对象和引用超出 256 MiB，无法暂存。";
const SNAPSHOT_TREE_ERROR: &str = "Git 仓库的对象或引用目录过大，无法暂存。";

#[derive(Clone, Copy)]
struct SnapshotBudget {
    bytes_left: u64,
    entries_left: usize,
    depth_limit: usize,
}

impl SnapshotBudget {
    #[cfg(any(target_os = "macos", test))]
    const EXPORT: Self = Self {
        bytes_left: BUNDLE_LIMIT,
        // Packed objects need few entries. Loose objects and refs can be numerous.
        entries_left: 100_000,
        depth_limit: 128,
    };

    const LOCAL: Self = Self {
        bytes_left: u64::MAX,
        entries_left: usize::MAX,
        depth_limit: usize::MAX,
    };

    fn names(&mut self, dir: &File) -> Result<Vec<OsString>, ApiError> {
        let names = workspace_names_up_to(dir, self.entries_left.saturating_add(1))
            .map_err(|_| unsafe_repository())?;
        self.entries_left = self
            .entries_left
            .checked_sub(names.len())
            .ok_or_else(|| bad(SNAPSHOT_TREE_ERROR))?;
        Ok(names)
    }

    fn copy(&mut self, mut source: impl Read, mut dest: impl Write) -> Result<(), ApiError> {
        let len = std::io::copy(&mut source.by_ref().take(self.bytes_left), &mut dest)
            .map_err(|_| unsafe_repository())?;
        self.bytes_left -= len;
        // The file may have grown after its metadata was read. Probe without writing extra bytes.
        if self.bytes_left == 0 && source.read(&mut [0]).map_err(|_| unsafe_repository())? != 0 {
            return Err(bad(SNAPSHOT_SIZE_ERROR));
        }
        Ok(())
    }
}

fn copy_snapshot_file(
    dir: &File,
    name: &OsStr,
    dst: &Path,
    budget: &mut SnapshotBudget,
) -> Result<(), ApiError> {
    let source = open_workspace_child(dir, name, false).map_err(|_| unsafe_repository())?;
    let meta = source.metadata().map_err(|_| unsafe_repository())?;
    if !meta.is_file() || !one_link(&source) {
        return Err(unsafe_repository());
    }
    if meta.len() > budget.bytes_left {
        return Err(bad(SNAPSHOT_SIZE_ERROR));
    }
    let dest = File::create_new(dst).map_err(|_| unsafe_repository())?;
    budget.copy(source, dest)
}

/// Copy only from pinned parents. Git runs later against this private destination.
fn copy_plain_tree(
    src: &File,
    dst: &Path,
    objects: bool,
    depth: usize,
    budget: &mut SnapshotBudget,
) -> Result<(), ApiError> {
    if depth > budget.depth_limit {
        return Err(bad(SNAPSHOT_TREE_ERROR));
    }
    let names = budget.names(src)?;
    std::fs::create_dir(dst).map_err(|_| unsafe_repository())?;
    for name in names {
        let name_str = name.to_string_lossy();
        #[cfg(windows)]
        if name_str.ends_with(['.', ' ']) {
            return Err(unsafe_repository());
        }
        if objects {
            let name_str = name_str.to_ascii_lowercase();
            if matches!(name_str.as_str(), "alternates" | "http-alternates") {
                return Err(unsafe_repository());
            }
            if name_str.ends_with(".promisor") {
                continue;
            }
        }
        let dest = dst.join(&name);
        if let Ok(child) = open_workspace_list_dir(src, &name) {
            copy_plain_tree(&child, &dest, objects, depth + 1, budget)?;
        } else {
            copy_snapshot_file(src, &name, &dest, budget)?;
        }
    }
    Ok(())
}

fn copy_repository(
    root: &Path,
    folder: &Path,
    dst: &Path,
    budget: &mut SnapshotBudget,
) -> Result<(), ApiError> {
    let name = folder
        .strip_prefix(root)
        .ok()
        .and_then(|relative| {
            relative
                .file_name()
                .filter(|name| relative == Path::new(name))
        })
        .ok_or_else(unsafe_repository)?;
    let root = open_workspace_root(root).map_err(|_| unsafe_repository())?;
    let folder = open_workspace_child(&root, name, true).map_err(|_| unsafe_repository())?;
    let git =
        open_workspace_list_dir(&folder, OsStr::new(".git")).map_err(|_| unsafe_repository())?;
    let names = budget.names(&git)?;
    let has = |file| names.iter().any(|name| name.eq_ignore_ascii_case(file));
    if has("commondir") {
        return Err(unsafe_repository());
    }
    for name in ["objects", "refs"] {
        let dir =
            open_workspace_list_dir(&git, OsStr::new(name)).map_err(|_| unsafe_repository())?;
        copy_plain_tree(&dir, &dst.join(name), name == "objects", 1, budget)?;
    }
    for name in ["packed-refs", "HEAD", "shallow"] {
        if has(name) {
            copy_snapshot_file(&git, OsStr::new(name), &dst.join(name), budget)?;
        }
    }
    Ok(())
}

/// The Bot's branch, copied directly into a clean bare repository in the server's own temp folder
/// with a server-authored `config`: git never runs against the Bot's `.git/config`.
struct Snapshot {
    dir: tempfile::TempDir,
    head: String,
}

impl Snapshot {
    async fn take(
        root: &Path,
        folder: &Path,
        branch: &str,
        budget: SnapshotBudget,
    ) -> Result<Self, String> {
        let root = root.to_owned();
        let folder = folder.to_owned();
        let copy = move || -> Result<tempfile::TempDir, String> {
            let dir = tempfile::tempdir().map_err(|e| format!("没能建临时文件夹：{e}"))?;
            let dst = dir.path();
            std::fs::write(
                dst.join("config"),
                "[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = true\n",
            )
            .map_err(|e| format!("没能写入临时仓库配置：{e}"))?;
            let mut budget = budget;
            copy_repository(&root, &folder, dst, &mut budget).map_err(|e| e.1)?;
            if !dst.join("HEAD").exists() {
                std::fs::write(dst.join("HEAD"), "ref: refs/heads/main\n")
                    .map_err(|e| format!("没能写入 HEAD：{e}"))?;
            }
            Ok(dir)
        };
        // Git goes on tidying up in the background after a commit, for seconds after a very large
        // one. A file it drops while the folder is copied looks like a broken clone, so that is
        // only believed when it stays so.
        let mut pauses = [200, 1000, 3000].into_iter();
        let dir = loop {
            let copied = tokio::task::spawn_blocking(copy.clone())
                .await
                .map_err(|_| "没能复制仓库快照".to_owned())?;
            match (copied, pauses.next()) {
                (Err(error), Some(pause)) if error == unsafe_repository().1 => {
                    tokio::time::sleep(Duration::from_millis(pause)).await;
                }
                (copied, _) => break copied?,
            }
        };
        let snapshot = Self {
            dir,
            head: String::new(),
        };
        let head = run(
            snapshot
                .git(&[])
                .args(["rev-parse", "--verify"])
                .arg(format!("refs/heads/{branch}^{{commit}}")),
            &[],
        )
        .await
        .map_err(|e| format!("没能读出分支 {branch}：{e}"))?;
        Ok(Self { head, ..snapshot })
    }

    fn git(&self, settings: &[(&str, &str)]) -> Command {
        let mut cmd = git(settings);
        // A push publishes the original objects even if the clone has replacement refs.
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1");
        cmd.arg("-C").arg(self.dir.path());
        cmd
    }

    async fn has(&self, commit: &str) -> bool {
        run(
            self.git(&[])
                .args(["cat-file", "-e"])
                .arg(format!("{commit}^{{commit}}")),
            &[],
        )
        .await
        .is_ok()
    }

    /// Find a remote tip that still contains the clone's base. A shallow boundary alone
    /// would still let Git send the boundary commit, its tree and its files.
    async fn push_anchor(
        &self,
        base: &str,
        main: &str,
        remote: &str,
        settings: &[(&str, &str)],
        secrets: &[&str],
    ) -> Result<(String, String), String> {
        const LOST: &str =
            "GitHub 上的仓库已经没有克隆时的提交了，这次没有推送。请重新用 github_clone 克隆。";
        let refs = run(
            self.git(&[]).args([
                "for-each-ref",
                "--points-at",
                base,
                "--format=%(refname:strip=3)",
                "refs/remotes/origin/",
            ]),
            &[],
        )
        .await?;
        // A tracking ref is only a hint about which branch to ask the recorded remote for.
        let source = refs
            .lines()
            .filter(|name| *name != "HEAD" && branch_ok(name))
            .min_by_key(|name| *name != main)
            .unwrap_or(main);
        let reference = format!("refs/heads/{source}");
        let negotiation = format!("--negotiation-tip={base}");
        let common = run(
            self.git(settings)
                .args(["fetch", "--negotiate-only", &negotiation, "--", remote]),
            secrets,
        )
        .await
        .map_err(|_| LOST)?;
        if !common.lines().any(|id| id == base) {
            return Err(LOST.into());
        }
        // Get only the newer commits from this branch, without their file contents. Git
        // needs to know the path back to the base to omit its objects from the pack.
        run(
            self.git(settings).args([
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--filter=tree:0",
                &negotiation,
                "--",
                remote,
                &reference,
            ]),
            secrets,
        )
        .await?;
        let tip = run(
            self.git(&[])
                .args(["rev-parse", "--verify", "FETCH_HEAD^{commit}"]),
            &[],
        )
        .await?;
        run(
            self.git(&[])
                .args(["merge-base", "--is-ancestor", base, &tip]),
            &[],
        )
        .await
        .map_err(|_| LOST)?;
        Ok((reference, tip))
    }

    async fn contains(&self, base: &str) -> bool {
        commit_ok(base)
            && run(
                self.git(&[])
                    .args(["merge-base", "--is-ancestor", base, &self.head]),
                &[],
            )
            .await
            .is_ok()
    }

    async fn import(bundle: &Path, branch: &str) -> Result<Self, String> {
        let head = bundle_head(bundle, branch)?;
        let dir = tempfile::tempdir().map_err(|_| "没能创建推送临时仓库")?;
        let snapshot = Self { dir, head };
        run(
            snapshot
                .git(&[])
                .args(["init", "--quiet", "--bare", "--template="]),
            &[],
        )
        .await?;
        let reference = format!("refs/heads/{branch}");
        run(
            snapshot
                .git(&[
                    ("protocol.file.allow", "always"),
                    ("fetch.fsckObjects", "true"),
                    ("fetch.unpackLimit", "1"),
                ])
                .args([
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--",
                ])
                .arg(bundle)
                .arg(format!("{reference}:{reference}")),
            &[],
        )
        .await?;
        let imported = run(
            snapshot
                .git(&[])
                .args(["rev-parse", "--verify"])
                .arg(format!("{reference}^{{commit}}")),
            &[],
        )
        .await?;
        if imported != snapshot.head {
            return Err("收到的 Git 包提交与分支不一致。".into());
        }
        Ok(snapshot)
    }

    /// The commits since the clone, newest first, at most 50.
    async fn commits(&self, base: &str) -> Result<Vec<String>, String> {
        let mut cmd = self.git(&[]);
        cmd.args(["log", "--max-count=50", "--format=%h %s", &self.head]);
        if self.has(base).await {
            cmd.arg(format!("^{base}"));
        }
        Ok(run(&mut cmd, &[])
            .await?
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// Every author and committer since the clone, in order of first appearance.
    async fn authors(&self, base: &str, commit: &str) -> Result<Vec<String>, String> {
        let mut cmd = self.git(&[]);
        cmd.args(["log", "--format=%an <%ae>%n%cn <%ce>", commit])
            .arg(format!("^{base}"));
        let output = run(&mut cmd, &[]).await?;
        let mut seen = std::collections::HashSet::new();
        Ok(output
            .lines()
            .filter(|name| seen.insert(*name))
            .map(str::to_owned)
            .collect())
    }

    /// Each changed file with its added and removed lines (at most 40), and the totals.
    async fn changes(&self, base: &str) -> Result<(Vec<String>, String), String> {
        const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        let from = if self.has(base).await {
            base
        } else {
            EMPTY_TREE
        };
        let numbers = run(
            self.git(&[]).args(["diff", "--numstat", from, &self.head]),
            &[],
        )
        .await?;
        let files = numbers
            .lines()
            .take(40)
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let (added, removed, file) = (parts.next()?, parts.next()?, parts.next()?);
                Some(if added == "-" {
                    format!("{file}（二进制）")
                } else {
                    format!("{file} +{added} -{removed}")
                })
            })
            .collect();
        let total = run(
            self.git(&[])
                .args(["diff", "--shortstat", from, &self.head]),
            &[],
        )
        .await?;
        Ok((files, total))
    }
}

fn commit_ok(commit: &str) -> bool {
    commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn folder_ok(name: &str) -> bool {
    crate::bot_pulls::part(name, b"._") && !name.starts_with(['.', '-']) && name.len() <= 100
}

fn bundle_head(bundle: &Path, branch: &str) -> Result<String, String> {
    use std::io::Read;

    if !branch_ok(branch)
        || !std::fs::symlink_metadata(bundle)
            .is_ok_and(|meta| meta.is_file() && meta.len() > 0 && meta.len() <= BUNDLE_LIMIT)
    {
        return Err("Git 包不完整或超出 256 MiB。".into());
    }
    let expected = format!("refs/heads/{branch}");
    let mut prefix = Vec::with_capacity(1024);
    File::open(bundle)
        .and_then(|file| file.take(1024).read_to_end(&mut prefix))
        .map_err(|_| "没能读取 Git 包。")?;
    // A full bundle needs no prerequisites. Admit only the single approved ref before
    // opening the binary pack with Git. The cap keeps a device-supplied header small.
    let invalid = || "Git 包没有且仅有批准的分支。".to_owned();
    let header_end = prefix
        .windows(2)
        .position(|pair| pair == b"\n\n")
        .ok_or_else(invalid)?;
    let mut header = std::str::from_utf8(&prefix[..header_end])
        .map_err(|_| invalid())?
        .lines();
    let reference = match header.next() {
        Some("# v2 git bundle") => header.next(),
        Some("# v3 git bundle") if header.next() == Some("@object-format=sha1") => header.next(),
        _ => return Err(invalid()),
    };
    reference
        .filter(|_| header.next().is_none())
        .and_then(|line| line.split_once(' '))
        .filter(|(head, reference)| commit_ok(head) && *reference == expected)
        .map(|(head, _)| head.to_owned())
        .ok_or_else(invalid)
}

async fn write_bundle(mut git: Command, branch: &str, bundle: &Path) -> Result<(), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let work = async {
        let mut child = git
            .args(["bundle", "create", "-"])
            .arg(format!("refs/heads/{branch}"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "没能打包 Git 分支。")?;
        let mut output = child
            .stdout
            .take()
            .expect("stdout piped")
            .take(BUNDLE_LIMIT + 1);
        let mut file = tokio::fs::File::create(bundle)
            .await
            .map_err(|_| "没能保存 Git 包。")?;
        let len = tokio::io::copy(&mut output, &mut file)
            .await
            .map_err(|_| "没能保存 Git 包。")?;
        if len > BUNDLE_LIMIT {
            return Err("这个分支的 Git 包超出 256 MiB。".into());
        }
        if !child.wait().await.is_ok_and(|status| status.success()) {
            return Err("没能打包 Git 分支。请从完整克隆切分支后重试。".into());
        }
        file.flush().await.map_err(|_| "没能保存 Git 包。".into())
    };
    tokio::time::timeout(TIMEOUT, work)
        .await
        .map_err(|_| "Git 打包超时。".to_owned())?
}

/// Both desktop operations receive a root resolved by the authenticated run, rather than
/// taking a path from the requester. Git only sees a server bundle or a clean bare copy.
#[cfg(any(target_os = "macos", test))]
pub async fn install_bundle(
    root: &Path,
    name: &str,
    branch: &str,
    base: &str,
    bundle: &Path,
    before_publish: impl std::future::Future<Output = Result<(), String>>,
) -> Result<(), String> {
    if !folder_ok(name) || bundle_head(bundle, branch)? != base {
        return Err("收到的 Git 包与要克隆的分支不一致。".into());
    }
    let destination =
        CloneDestination::open(root.to_owned(), OsStr::new(name)).map_err(|e| e.to_string())?;
    let checkout = tempfile::tempdir().map_err(|_| "没能创建 Git 临时检出目录。")?;
    let source = checkout.path().join("repository");
    run(
        git(&[
            ("protocol.file.allow", "always"),
            ("fetch.fsckObjects", "true"),
        ])
        .args([
            "clone",
            "--quiet",
            "--no-local",
            "--no-tags",
            "--single-branch",
            "--branch",
            branch,
            "--",
        ])
        .arg(bundle)
        .arg(&source),
        &[],
    )
    .await?;
    run(
        git(&[])
            .arg("-C")
            .arg(&source)
            .args(["remote", "remove", "origin"]),
        &[],
    )
    .await?;
    let mut staged = tokio::task::spawn_blocking(move || {
        let result = destination.stage(&source, false);
        drop(checkout);
        result
    })
    .await
    .map_err(|_| "没能把克隆放进运行工作区。")?
    .map_err(|e| e.to_string())?;
    before_publish.await?;
    staged.publish(root).map_err(|e| e.to_string())
}

#[cfg(any(target_os = "macos", test))]
pub async fn export_bundle(
    root: &Path,
    name: &str,
    branch: &str,
    bundle: &Path,
) -> Result<(), String> {
    if !folder_ok(name) || !branch_ok(branch) {
        return Err("Git 仓库名称或分支无效。".into());
    }
    let snapshot = Snapshot::take(root, &root.join(name), branch, SnapshotBudget::EXPORT).await?;
    write_bundle(snapshot.git(&[]), branch, bundle).await
}

async fn bundle_hash(path: &Path) -> Result<String, String> {
    let owned = path.to_owned();
    tokio::task::spawn_blocking(move || hash_bundle_file(&owned))
        .await
        .map_err(|_| "没能检查 Git 包。".to_owned())?
}

fn hash_bundle_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut hash = Sha256::new();
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err("找不到批准的 Git 包。".into());
    }
    let mut file = File::open(path)
        .map_err(|_| "找不到批准的 Git 包。")?
        .take(BUNDLE_LIMIT + 1);
    let mut read = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|_| "没能检查 Git 包。")?;
        if count == 0 {
            break;
        }
        read += count as u64;
        hash.update(&buffer[..count]);
    }
    if read == 0 || read > BUNDLE_LIMIT {
        return Err("Git 包不完整或超出 256 MiB。".into());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn bundle_folder(a: &App) -> PathBuf {
    a.data.join("github-push-bundles")
}

fn new_bundle(a: &App) -> Result<tempfile::NamedTempFile, String> {
    let folder = bundle_folder(a);
    crate::service::private_dir(std::fs::DirBuilder::new().recursive(true))
        .create(&folder)
        .map_err(|_| "没能准备批准的 Git 包目录。")?;
    tempfile::NamedTempFile::new_in(folder).map_err(|_| "没能创建 Git 临时包。".into())
}

pub fn sweep_bundles(a: &App, c: &Connection) -> rusqlite::Result<()> {
    let fs_error = |error| rusqlite::Error::ToSqlConversionFailure(Box::new(error));
    let files = match std::fs::read_dir(bundle_folder(a)) {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(fs_error(error)),
    };
    let mut query = c.prepare(
        "SELECT json_extract(request,'$.body.desktop_bundle.id') FROM connector_actions
         WHERE connector='github' AND status IN ('pending','approved')
           AND json_type(request,'$.body.desktop_bundle.id')='text'",
    )?;
    let owned = query
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
    for file in files {
        let file = file.map_err(fs_error)?;
        let name = file.file_name();
        let name = name.to_str().unwrap_or_default();
        if owned.contains(name) || !file.file_type().map_err(fs_error)?.is_file() {
            continue;
        }
        // Published files are installed under the same DB guard as their record.
        // Transfers still being prepared write under a temporary name.
        let grace = if bundle_id_ok(name) {
            Duration::ZERO
        } else if name.starts_with(".tmp") {
            Duration::from_secs(15 * 60)
        } else {
            continue;
        };
        if file
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > grace))
        {
            match std::fs::remove_file(file.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(fs_error(error)),
            }
        }
    }
    Ok(())
}

fn bundle_id_ok(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn bundle_key(task: &str, repo: &str, branch: &str, head: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{:x}",
        Sha256::digest(json!([task, repo, branch, head]).to_string())
    )
}

impl Scope {
    /// The desktop process gets only a relative name. The registry belongs to one
    /// real execution node, Bot, member and conversation, including across turns.
    fn desktop_checkout(&self, name: &str) -> Result<Option<(String, String)>, String> {
        if !self.app.shared() {
            return Ok(None);
        }
        let (author, thread) = {
            let c = self.app.db();
            let read_error = |_| "没能确认团队执行节点的 Git 工作区。";
            let is_team_node = c.query_row(
                "SELECT coalesce(json_extract(caps,'$.team_run'),0)=1 FROM runs WHERE task_id=?1",
                [&self.task], |row| row.get::<_, bool>(0),
            ).optional().map_err(read_error)?;
            if is_team_node.is_none()
                && c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='running'
                 AND json_type(data,'$.execution_node')='text'
                 AND json_extract(data,'$.execution_node')<>?2)",
                    params![self.task, crate::node::SERVER],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(read_error)?
            {
                return Err("这段任务的团队执行节点已离线或已停用。".into());
            }
            if is_team_node != Some(true) {
                return Ok(None);
            }
            if !folder_ok(name) {
                return Err("请给出 github_clone 返回的仓库文件夹名称。".into());
            }
            let author = bot_workbench::author_of(&c, &self.task)
                .map_err(read_error)?
                .ok_or("没能确认团队执行节点的 Git 工作区。")?;
            let thread = bot_workbench::thread_of(&c, &self.task).map_err(read_error)?;
            (author, thread)
        };
        let node = self
            .app
            .hooks
            .execution()
            .active_team_node(&self.app, &self.task)?;
        let key = format!("desktop:{}", json!([node, author, thread, name]));
        Ok(Some((node, key)))
    }

    fn github_still_open(
        &self,
        c: &Connection,
        repo: &str,
        grant: &GitHubGrant,
    ) -> Result<(), String> {
        if self.app.hooks.policy().capped(&self.app, self.access) == Access::ReadOnly {
            return Err("这个 Bot 是只读权限，不能把仓库克隆进工作目录。".into());
        }
        if fleet::stopped(c, &self.task).map_err(|_| "Could not check task access")? {
            return Err("This task is no longer running".into());
        }
        let connectors = connectors_for_task(&self.app, c, &self.task, self.connectors.clone())?;
        permitted(&self.app, connectors.as_deref(), "github")?;
        repos_open(c, &self.task, &get(repo))?;
        self.app.connectors.github_token_for_git(grant)?;
        Ok(())
    }

    /// Where this run may put a clone: a team conversation's own work folder, else the Bot's.
    fn clone_root(&self) -> Result<PathBuf, String> {
        self.clone_root_with(&self.app.db.lock().unwrap())
    }

    fn clone_root_with(&self, c: &Connection) -> Result<PathBuf, String> {
        let error = |_| "Could not find this run's folder".to_owned();
        let home = self
            .app
            .hooks
            .execution()
            .task_home(&self.app, c, &self.bot, &self.task)
            .map_err(error)?;
        if let Some(home) = home {
            let work = home.join(attachments::WORK);
            if std::fs::symlink_metadata(&work).is_ok_and(|meta| meta.is_dir()) {
                return Ok(work);
            }
            // A limited turn's Bot directory is mounted read-only.
            if self
                .app
                .hooks
                .policy()
                .central_limited_turn(&self.app, c, &self.task)
                .map_err(error)?
            {
                return Err("这次对话没有可写的文件夹，克隆不了".into());
            }
        }
        let bot = bot_workbench::live_bot_meta(&self.app, c, &self.bot).map_err(|e| e.1)?;
        attachments::inside(&self.app, &bot.project, "").map_err(|_| "Bot 的工作目录不可用".into())
    }

    /// The repository as GitHub shows it to this run, through every check a connector read
    /// passes: the Bot's connectors, its repositories, the team's installation.
    async fn github_repo(&self, repo: &str) -> Result<(Value, GitHubGrant), String> {
        let request = get(repo);
        self.check("github")?;
        repos_open(&self.app.read_db(), &self.task, &request)?;
        let (answer, grant) = self
            .app
            .connectors
            .github_repo_for_git(&self.app, &request)
            .await?;
        self.check("github")?;
        repos_open(&self.app.read_db(), &self.task, &request)?;
        default_branch(&answer, repo)?;
        Ok((answer["data"].clone(), grant))
    }

    /// `github_clone`: a read, so it runs at once.
    pub(super) async fn github_clone(&self, arguments: &Value) -> Result<Value, String> {
        let repo = arguments["repo"].as_str().unwrap_or_default();
        let name = repo_name(repo).ok_or("repo 写成 owner/name")?;
        if self.app.hooks.policy().capped(&self.app, self.access) == Access::ReadOnly {
            return Err("这个 Bot 是只读权限，不能把仓库克隆进工作目录。".into());
        }
        let (found, grant) = self.github_repo(repo).await?;
        // GitHub's spelling, so the repository lists and the push match it.
        let repo = found["full_name"]
            .as_str()
            .filter(|full| full.eq_ignore_ascii_case(repo))
            .unwrap_or(repo);
        let branch = match arguments["branch"].as_str() {
            Some(branch) => branch,
            None => found["default_branch"].as_str().unwrap_or_default(),
        };
        if !branch_ok(branch) {
            return Err(format!("{branch} 不是能用的分支名"));
        }
        let desktop = self.desktop_checkout(name)?;
        let repo_id = desktop
            .as_ref()
            .map(|_| repository_id(&found))
            .transpose()?;
        let root = desktop.is_none().then(|| self.clone_root()).transpose()?;
        let folder = root.as_deref().unwrap_or_else(|| Path::new("")).join(name);
        let exists = || {
            format!(
                "{} 已经有了。要接着用就直接在里面改；要重新克隆先删掉它。",
                folder.display()
            )
        };
        if root.is_some() && std::fs::symlink_metadata(&folder).is_ok() {
            return Err(exists());
        }
        let unavailable = |error| format!("没能把 GitHub 仓库放进 Bot 的工作目录：{error}");
        let destination = root
            .map(|root| CloneDestination::open(root, OsStr::new(name)))
            .transpose()
            .map_err(unavailable)?;
        let checkout = tempfile::Builder::new()
            .prefix("github-clone-")
            .tempdir_in(if self.app.data.as_os_str().is_empty() {
                std::env::temp_dir()
            } else {
                self.app.data.as_ref().clone()
            })
            .map_err(|_| "没能准备 GitHub 临时克隆")?;
        let source = checkout.path().join("repo");
        let token = self.app.connectors.github_token_for_git(&grant)?;
        let header = auth(token);
        let mut settings = vec![("http.extraHeader", header.as_str())];
        if desktop.is_some() {
            settings.push(("http.followRedirects", "false"));
        }
        let mut clone = git(&settings);
        clone.current_dir(checkout.path()).args([
            "clone",
            "--quiet",
            "--no-tags",
            "--no-hardlinks",
            "--branch",
            branch,
        ]);
        if desktop.is_some() {
            clone.arg("--single-branch");
        } else if arguments["full"] != true {
            clone.args(["--depth", "1"]);
        }
        #[cfg(windows)]
        let windows_link_placeholders = destination
            .as_ref()
            .is_some_and(|destination| !destination.supports_native_links(checkout.path()));
        #[cfg(windows)]
        if windows_link_placeholders {
            clone.args(["--config", "core.symlinks=false"]);
        }
        clone
            .arg("--")
            .arg(self.app.connectors.github_remote(repo))
            .arg(&source);
        run(&mut clone, &[token, &header]).await?;
        let base = run(
            git(&[]).arg("-C").arg(&source).args(["rev-parse", "HEAD"]),
            &[],
        )
        .await?;
        let mut next = "在这个文件夹里改代码、跑测试，新建分支 git commit，然后用 github_push 推送。这个克隆没有推送权限，不要改远程地址，也不要找令牌。".to_owned();
        if self.app.shared() {
            next.push_str(&format!(
                "并行任务请用带本任务编号的分支，例如 `genmubot/{}`。",
                self.task
            ));
        }
        if let Some((node, key)) = desktop {
            let repo_id = repo_id.expect("desktop clone has verified repository ID");
            let bundle = checkout.path().join("git.bundle");
            let mut pack = git(&[]);
            pack.arg("-C").arg(&source);
            write_bundle(pack, branch, &bundle).await?;
            let (current, current_grant) = self.github_repo(repo).await?;
            same_repository(&current, repo_id)?;
            self.app
                .hooks
                .execution()
                .git_install(&self.app, &self.task, name, branch, &base, &bundle)
                .await?;
            if self.desktop_checkout(name)? != Some((node, key.clone())) {
                return Err("团队执行节点的授权已变化。".into());
            }
            let c = self.app.db();
            self.github_still_open(&c, repo, &current_grant)?;
            c.execute(
                "INSERT OR REPLACE INTO github_clones(bot_id,path,repo,base,repo_id) VALUES(?1,?2,?3,?4,?5)",
                params![self.bot, key, repo, base, repo_id],
            )
            .map_err(|_| "没能记下这次克隆")?;
            let next =
                format!("{next} 当前执行节点只克隆所选分支的历史。选择其他分支时请指定 branch。");
            return Ok(json!({"path":name,"repo":repo,"branch":branch,"commit":base,"next":next}));
        }
        let destination = destination.expect("local destination resolved");
        let shared = self.app.in_team();
        let mut staged = tokio::task::spawn_blocking(move || {
            let staged = destination.stage(&source, shared);
            drop(checkout);
            staged
        })
        .await
        .map_err(|_| "GitHub 克隆未完成")?
        .map_err(unavailable)?;
        let path = folder.to_string_lossy().into_owned();
        let c = self.app.db.lock().unwrap();
        self.github_still_open(&c, repo, &grant)?;
        let current_root = self.clone_root_with(&c)?;
        staged.publish(&current_root).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                exists()
            } else {
                unavailable(error)
            }
        })?;
        c.execute(
            "INSERT OR REPLACE INTO github_clones(bot_id,path,repo,base) VALUES(?1,?2,?3,?4)",
            params![self.bot, path, repo, base],
        )
        .map_err(|_| "没能记下这次克隆".to_owned())?;
        #[cfg(unix)]
        if self.app.in_team() {
            let run: Option<String> = c
                .query_row(
                    "SELECT run FROM runs WHERE task_id=?1 AND node=?2",
                    params![self.task, crate::node::SERVER],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| "仓库已克隆，但未找到团队沙盒的 Git 配置")?;
            if let Some(input) = run
                .and_then(|run| self.app.hooks.execution().run_dir(&self.app, &run))
                .map(|dir| dir.join(crate::hooks::TEAM_RUN_IN))
            {
                write_sandbox_git_config(&c, &self.bot, &current_root, &input)
                    .map_err(|_| "仓库已克隆，但无法更新团队沙盒的 Git 配置")?;
            }
        }
        #[cfg(windows)]
        let next = if windows_link_placeholders {
            format!("{next} 当前 Windows 的这次克隆将符号链接检出为文本占位文件，Git 索引仍记录为符号链接。")
        } else {
            next
        };
        Ok(json!({
            "path": path,
            "repo": repo,
            "branch": branch,
            "commit": base,
            "next": next
        }))
    }

    /// `github_push`: record the exact branch and use the Bot's approval settings.
    pub(super) async fn github_push(&self, arguments: &Value) -> Result<Value, String> {
        let branch = arguments["branch"]
            .as_str()
            .filter(|branch| branch_ok(branch))
            .ok_or("branch 要是一个能用的分支名")?;
        let given = arguments["path"]
            .as_str()
            .ok_or("给出 github_clone 返回的 path")?;
        if self.app.hooks.policy().capped(&self.app, self.access) == Access::ReadOnly {
            return Err("这个 bot 是只读权限，不能提交写操作。告诉用户需要什么改动，由用户在 bot 设置里调高权限。".into());
        }
        let given = given.trim_end_matches(['/', '\\']);
        let desktop = self.desktop_checkout(given)?;
        let root = desktop.is_none().then(|| self.clone_root()).transpose()?;
        let folder = root.as_deref().unwrap_or_else(|| Path::new("")).join(given);
        let path = folder.to_string_lossy().into_owned();
        let not_cloned = || {
            format!("{given} 不是这次对话里用 github_clone 克隆的仓库。先用 github_clone 克隆，在那里提交。")
        };
        // Only this conversation's clones: another person's tab of the same team Bot has its own.
        if root
            .as_deref()
            .is_some_and(|root| folder.parent() != Some(root))
        {
            return Err(not_cloned());
        }
        let (repo, base, repo_id): (String, String, Option<i64>) = self
            .app
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT repo,base,repo_id FROM github_clones WHERE bot_id=?1 AND path=?2",
                params![self.bot, desktop.as_ref().map_or(&path, |(_, key)| key)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|_| not_cloned())?;
        let (found, grant) = self.github_repo(&repo).await?;
        let repo_id = if desktop.is_some() {
            let id = repo_id.ok_or_else(not_cloned)?;
            same_repository(&found, id)?;
            Some(id)
        } else {
            None
        };
        let main = found["default_branch"].as_str().unwrap_or_default();
        if branch.eq_ignore_ascii_case(main) {
            return Err(format!(
                "不能推到默认分支 {main}。新建一个分支提交，推上去再开 PR。"
            ));
        }
        let bundle = if desktop.is_some() {
            let file = new_bundle(&self.app)?;
            self.app
                .hooks
                .execution()
                .git_export(&self.app, &self.task, given, branch, file.path())
                .await?;
            Some(file)
        } else {
            None
        };
        let snapshot = match &bundle {
            Some(file) => Snapshot::import(file.path(), branch).await?,
            None => {
                Snapshot::take(
                    root.as_deref().expect("local root resolved"),
                    &folder,
                    branch,
                    SnapshotBudget::LOCAL,
                )
                .await?
            }
        };
        let includes_base = if bundle.is_some() {
            snapshot.contains(&base).await
        } else {
            snapshot.has(&base).await
        };
        if !includes_base {
            return Err(format!(
                "{branch} 已经不包含克隆时的提交，请从克隆时的提交重新切分支提交后再推送。"
            ));
        }
        let commits = snapshot.commits(&base).await?;
        if commits.is_empty() {
            return Err(format!("{branch} 上没有新的提交，先 git commit。"));
        }
        let (files, changes) = snapshot.changes(&base).await?;
        let mut body = json!({
            "repo": repo,
            "branch": branch,
            "authors": snapshot.authors(&base, &snapshot.head).await?,
            "commits": commits,
            "changes": changes,
            "files": files,
            "folder": path,
            "commit": snapshot.head,
        });
        let prepared = if let Some(file) = bundle {
            if self.desktop_checkout(given)? != desktop {
                return Err("团队执行节点的授权已变化。".into());
            }
            self.github_still_open(&self.app.db(), &repo, &grant)?;
            let key = bundle_key(&self.task, &repo, branch, &snapshot.head);
            let destination = bundle_folder(&self.app).join(&key);
            let hash = bundle_hash(file.path()).await?;
            body["desktop_bundle"] = json!({"id":key,"sha256":hash,"base":base,"repo_id":repo_id});
            let (node, _) = desktop.expect("desktop bundle came from the active node");
            body["node"] = json!(node);
            Some((file, destination))
        } else {
            body["base"] = json!(base);
            None
        };
        if let Some(title) = arguments["title"].as_str().filter(|t| !t.trim().is_empty()) {
            body["pull_request"] = json!({
                "title": title,
                "body": arguments["body"].as_str().unwrap_or_default(),
                "draft": arguments["draft"] == true,
            });
        }
        let request = ConnectorRequest {
            connector: "github".into(),
            method: PUSH.into(),
            path: format!("/repos/{repo}/git/refs/heads/{branch}"),
            query: Default::default(),
            body: Some(body),
        };
        approvals::submit_prepared(&self.app, &self.bot, &self.task, &request, move || {
            if let Some((file, destination)) = prepared {
                file.persist_noclobber(&destination).map_err(|error| {
                    if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                        bad("这次任务已为该提交保留 Git 包，请查看已有推送审批。")
                    } else {
                        bad("没能保留待审批的 Git 包。")
                    }
                })?;
            }
            Ok(())
        })
        .map_err(|error| error.1)
    }
}

/// An approved push: exactly the commit on the card, to the branch on the card, of the
/// repository the clone came from, never forced; then the PR, when the card asked for one.
/// The caller has checked the connector and the Bot's repositories again.
pub async fn push(
    a: &crate::App,
    task: &str,
    request: &ConnectorRequest,
    may_run: impl Fn() -> Result<(), String>,
) -> Result<Value, String> {
    let body = request.body.as_ref().ok_or("保存的操作无效")?;
    let text = |key: &str| body[key].as_str().ok_or("保存的操作无效");
    let (repo, branch, folder, commit) = (
        text("repo")?,
        text("branch")?,
        text("folder")?,
        text("commit")?,
    );
    let pack = body["desktop_bundle"].as_object();
    let node = pack.map(|_| text("node")).transpose()?;
    let repo_id = pack
        .map(|pack| {
            pack.get("repo_id")
                .and_then(Value::as_i64)
                .ok_or("批准的 Git 包缺少仓库 ID。")
        })
        .transpose()?;
    let target = || async {
        let (answer, grant) = a.connectors.github_repo_for_git(a, &get(repo)).await?;
        let main = default_branch(&answer, repo)?;
        if let Some(id) = repo_id {
            same_repository(&answer["data"], id)?;
        }
        if !branch_ok(branch) || branch.eq_ignore_ascii_case(&main) {
            return Err(format!("不能推到默认分支 {main}"));
        }
        Ok((main, grant))
    };
    let authorized = || {
        may_run()?;
        if let Some(node) = node {
            recorded_node_allowed(a, task, node)?;
        }
        Ok::<_, String>(())
    };
    let local_target = if node.is_none() {
        Some(target().await?)
    } else {
        None
    };
    let snapshot = if let Some(pack) = pack {
        authorized()?;
        let id = pack
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| bundle_id_ok(id))
            .ok_or("批准的 Git 包标识无效。")?;
        if !a.shared() {
            return Err("只有团队 Bot 可以使用这个 Git 包。".into());
        }
        let bundle = bundle_folder(a).join(id);
        let sha = bundle_hash(&bundle).await?;
        if pack.get("sha256").and_then(Value::as_str) != Some(&sha) {
            return Err("批准的 Git 包已经变化，请重新提交推送。".into());
        }
        let snapshot = Snapshot::import(&bundle, branch).await?;
        let base = pack
            .get("base")
            .and_then(Value::as_str)
            .ok_or("批准的 Git 包信息不完整。")?;
        if snapshot.head != commit || !snapshot.contains(base).await {
            return Err("批准的提交与 Git 包不一致。".into());
        }
        snapshot
    } else {
        let folder = Path::new(folder);
        Snapshot::take(
            folder.parent().unwrap_or(folder),
            folder,
            branch,
            SnapshotBudget::LOCAL,
        )
        .await?
    };
    if !commit_ok(commit) || !snapshot.has(commit).await {
        return Err("批准的提交已经不在这个分支上了，请让 Bot 重新提交".into());
    }
    if pack.is_none() {
        // A different shallow boundary can expose more history under the same commit.
        let base = body["base"]
            .as_str()
            .filter(|id| commit_ok(id))
            .ok_or("This push approval lacks the original base. Request a new approval.")?;
        if body["authors"] != json!(snapshot.authors(base, commit).await?) {
            return Err(
                "The push would publish different identities. Request a new approval.".into(),
            );
        }
    }
    let (main, grant) = match local_target {
        Some(target) => target,
        None => target().await?,
    };
    authorized()?;
    let token = a.connectors.github_token_for_git(&grant)?;
    let header = auth(token);
    let mut settings = vec![("http.extraHeader", header.as_str())];
    if node.is_some() {
        settings.push(("http.followRedirects", "false"));
    }
    let remote = a.connectors.github_remote(repo);
    let mut push = snapshot.git(&settings);
    push.args(["push", "--quiet"]);
    let destination = format!("refs/heads/{branch}");
    if pack.is_none() {
        let (anchor, tip) = snapshot
            .push_anchor(text("base")?, &main, &remote, &settings, &[token, &header])
            .await?;
        // Bind the check to the advertisement used for packing. A distinct anchor is
        // strictly a no-op: the expected and proposed IDs must be identical. When updating
        // the anchor itself, require a fast-forward from that exact ID before taking a lease.
        push.arg(format!("--force-with-lease={anchor}:{tip}"));
        if anchor == destination {
            run(
                snapshot
                    .git(&[])
                    .args(["merge-base", "--is-ancestor", &tip, commit]),
                &[],
            )
            .await
            .map_err(|_| "The remote branch has diverged. Update it before pushing.")?;
            push.arg(&remote);
        } else {
            push.arg("--atomic")
                .arg(&remote)
                .arg(format!("{tip}^{{commit}}:{anchor}"));
        }
        // A bare object ID in a refspec can resolve to a branch of that name.
        push.arg(format!("{commit}^{{commit}}:{destination}"));
        authorized()?;
        a.connectors.github_token_for_git(&grant)?;
    } else {
        push.arg(&remote).arg(format!("{commit}:{destination}"));
    }
    run(&mut push, &[token, &header]).await?;
    let pushed = json!({"branch": branch, "commit": commit});
    let Some(pull) = body["pull_request"].as_object() else {
        return Ok(json!({"status": 200, "data": {"pushed": pushed}}));
    };
    let partial = |error| format!("已经推送了 {branch}，但没能开 PR：{error}");
    let (main, grant) = if node.is_some() {
        target().await.map_err(partial)?
    } else {
        (main, grant)
    };
    authorized().map_err(partial)?;
    let opened = a
        .connectors
        .github_pull_for_git(
            &grant,
            &ConnectorRequest {
                connector: "github".into(),
                method: "POST".into(),
                path: pulls(repo),
                query: Default::default(),
                body: Some(json!({
                    "title": pull.get("title"),
                    "body": pull.get("body"),
                    "draft": pull.get("draft"),
                    "head": branch,
                    "base": main,
                })),
            },
        )
        .await;
    let mut opened = match opened {
        // The pull request may be open all the same.
        Err(error) if crate::connector_widgets::answer_lost(&error) => json!({
            "status": 502,
            "error": format!("已经推送了 {branch}，但不知道 PR 开了没有：{error}"),
        }),
        opened => opened.map_err(partial)?,
    };
    opened["pushed"] = pushed;
    Ok(opened)
}

fn recorded_node_allowed(a: &App, task: &str, node: &str) -> Result<(), String> {
    let denied = || "发起这次推送的团队执行节点已停用，或成员权限已撤销。".to_owned();
    if !a.shared() {
        return Err(denied());
    }
    let (bot, author, owner) = {
        let c = a.db();
        let (bot, recorded_node, owner): (String, String, String) = c.query_row(
            "SELECT t.bot_id,json_extract(e.data,'$.execution_node'),json_extract(e.data,'$.execution_owner')
             FROM tasks t JOIN events e ON e.task_id=t.id AND e.kind='running'
             WHERE t.id=?1 ORDER BY e.id DESC LIMIT 1",
            [task], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).map_err(|_| denied())?;
        if recorded_node != node {
            return Err(denied());
        }
        let author = bot_workbench::author_of(&c, task)
            .map_err(|_| denied())?
            .ok_or_else(denied)?;
        (bot, author, owner)
    };
    if a.hooks
        .execution()
        .team_node(a, node, &bot, Some(&author))?
        .as_deref()
        != Some(owner.as_str())
    {
        return Err(denied());
    }
    Ok(())
}

/// Where a push's PR is opened, as `run_results::github_created` reads it.
pub fn pulls(repo: &str) -> String {
    format!("/repos/{repo}/pulls")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir, create_dir_all, read, write};

    async fn repository_git(path: &Path, args: &[&str]) -> String {
        run(
            git(&[
                ("user.name", "Fixture"),
                ("user.email", "fixture@example.test"),
            ])
            .arg("-C")
            .arg(path)
            .args(args),
            &[],
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn managed_checkout_can_edit_export_and_import_the_exact_branch() {
        let authorized = || std::future::ready(Ok(()));
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("server");
        let mac = root.join("mac");
        create_dir(&repo).unwrap();
        create_dir(&mac).unwrap();
        repository_git(&repo, &["init", "--initial-branch=main", "--template="]).await;
        write(repo.join("README"), "seed\n").unwrap();
        repository_git(&repo, &["add", "README"]).await;
        repository_git(&repo, &["commit", "-m", "seed"]).await;
        let base = repository_git(&repo, &["rev-parse", "HEAD"]).await;
        let input = root.join("seed.bundle");
        let mut source = git(&[]);
        source.arg("-C").arg(&repo);
        write_bundle(source, "main", &input).await.unwrap();
        assert!(
            install_bundle(&mac, "../other", "main", &base, &input, authorized())
                .await
                .is_err()
        );
        assert!(install_bundle(
            &mac,
            "repo",
            "main",
            "0000000000000000000000000000000000000000",
            &input,
            authorized(),
        )
        .await
        .is_err());
        assert_eq!(
            install_bundle(&mac, "repo", "main", &base, &input, async {
                Err("revoked".into())
            })
            .await
            .unwrap_err(),
            "revoked"
        );
        assert!(!mac.join("repo").exists());
        install_bundle(&mac, "repo", "main", &base, &input, authorized())
            .await
            .unwrap();
        let checkout = mac.join("repo");
        assert_eq!(read(checkout.join("README")).unwrap(), b"seed\n");
        assert_eq!(repository_git(&checkout, &["remote"]).await, "");
        repository_git(&checkout, &["checkout", "-b", "bot/edit"]).await;
        write(checkout.join("README"), "from Mac\n").unwrap();
        repository_git(&checkout, &["commit", "-am", "edit on Mac"]).await;
        let commit = repository_git(&checkout, &["rev-parse", "HEAD"]).await;
        assert!(
            install_bundle(&mac, "repo", "main", &base, &input, authorized())
                .await
                .is_err()
        );
        assert_eq!(read(checkout.join("README")).unwrap(), b"from Mac\n");

        let output = root.join("edit.bundle");
        export_bundle(&mac, "repo", "bot/edit", &output)
            .await
            .unwrap();
        assert!(Snapshot::import(&output, "main").await.is_err());
        let snapshot = Snapshot::import(&output, "bot/edit").await.unwrap();
        assert_eq!(snapshot.head, commit);
        assert!(snapshot.contains(&base).await);
        assert!(
            !snapshot
                .contains("0000000000000000000000000000000000000000")
                .await
        );
        assert_eq!(
            run(
                snapshot
                    .git(&[])
                    .arg("show")
                    .arg(format!("{commit}:README")),
                &[]
            )
            .await
            .unwrap(),
            "from Mac"
        );
    }

    #[tokio::test]
    async fn a_push_lists_every_identity_once_beyond_the_commit_preview() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        create_dir(&repo).unwrap();
        repository_git(&repo, &["init", "--initial-branch=main", "--template="]).await;
        repository_git(
            &repo,
            &[
                "commit",
                "--allow-empty",
                "--author=Seed <seed@example.test>",
                "-m",
                "seed",
            ],
        )
        .await;
        let base = repository_git(&repo, &["rev-parse", "HEAD"]).await;
        let author = |i| format!("Writer {i} <writer{i}@example.test>");
        for i in 0..51 {
            repository_git(
                &repo,
                &[
                    "commit",
                    "--allow-empty",
                    "--author",
                    &author(i),
                    "-m",
                    "change",
                ],
            )
            .await;
        }
        let snapshot = Snapshot::take(&root, &repo, "main", SnapshotBudget::LOCAL)
            .await
            .unwrap();
        let mut expected: Vec<_> = (0..51).rev().map(author).collect();
        expected.insert(1, "Fixture <fixture@example.test>".to_owned());
        assert_eq!(
            snapshot.authors(&base, &snapshot.head).await.unwrap(),
            expected
        );
    }

    #[tokio::test]
    async fn a_push_shows_the_original_commit_even_with_a_replace_ref() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        create_dir(&repo).unwrap();
        repository_git(&repo, &["init", "--initial-branch=main", "--template="]).await;
        repository_git(&repo, &["commit", "--allow-empty", "-m", "seed"]).await;
        let base = repository_git(&repo, &["rev-parse", "HEAD"]).await;
        let author = "Writer <writer@example.test>";
        repository_git(
            &repo,
            &[
                "commit",
                "--allow-empty",
                "--author",
                author,
                "-m",
                "original",
            ],
        )
        .await;
        repository_git(&repo, &["replace", "HEAD", &base]).await;
        let snapshot = Snapshot::take(&root, &repo, "main", SnapshotBudget::LOCAL)
            .await
            .unwrap();
        assert_eq!(
            snapshot.authors(&base, &snapshot.head).await.unwrap(),
            [author, "Fixture <fixture@example.test>"]
        );
        assert!(snapshot.commits(&base).await.unwrap()[0].ends_with(" original"));
    }

    #[tokio::test]
    async fn a_push_names_changed_files_in_their_own_script() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        create_dir(&repo).unwrap();
        repository_git(&repo, &["init", "--initial-branch=main", "--template="]).await;
        repository_git(&repo, &["commit", "--allow-empty", "-m", "seed"]).await;
        let base = repository_git(&repo, &["rev-parse", "HEAD"]).await;
        write(repo.join("文档.md"), "一\n二\n").unwrap();
        repository_git(&repo, &["add", "."]).await;
        repository_git(&repo, &["commit", "-m", "docs"]).await;
        let snapshot = Snapshot::take(&root, &repo, "main", SnapshotBudget::LOCAL)
            .await
            .unwrap();
        assert_eq!(snapshot.changes(&base).await.unwrap().0, ["文档.md +2 -0"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_push_waits_for_git_to_finish_tidying_up() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        create_dir(&repo).unwrap();
        repository_git(&repo, &["init", "--initial-branch=main", "--template="]).await;
        repository_git(&repo, &["commit", "--allow-empty", "-m", "seed"]).await;
        // A name that is listed and cannot be opened, as one that Git just dropped. Not a name of
        // Git's own: it may still be at work here, and would take it away.
        let dropped = repo.join(".git/objects/dropped");
        std::os::unix::fs::symlink("gone", &dropped).unwrap();
        let take = || Snapshot::take(&root, &repo, "main", SnapshotBudget::LOCAL);
        let tidied = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            std::fs::remove_file(&dropped).unwrap();
        };
        assert!(tokio::join!(take(), tidied).0.is_ok());
        // One that stays is still refused.
        std::os::unix::fs::symlink("gone", &dropped).unwrap();
        assert_eq!(take().await.err(), Some(unsafe_repository().1));
    }

    #[test]
    fn managed_bundles_require_one_complete_branch_header() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("input.bundle");
        let head = "56a09d192b293ec24903a7b830d2b198d3b716f9";
        write(
            &bundle,
            format!("# v2 git bundle\n{head} refs/heads/bot/edit\n\nPACK"),
        )
        .unwrap();
        assert_eq!(bundle_head(&bundle, "bot/edit").unwrap(), head);
        for header in [
            format!("{head} refs/heads/bot/edit\n{head} refs/heads/other"),
            format!("-{head} prerequisite\n{head} refs/heads/bot/edit"),
            format!("{head} refs/heads/other"),
            format!("{head} refs/heads/{}", "x".repeat(1024)),
        ] {
            write(&bundle, format!("# v2 git bundle\n{header}\n\nPACK")).unwrap();
            assert!(bundle_head(&bundle, "bot/edit").is_err());
        }
    }

    #[test]
    fn snapshot_staging_bounds_opened_repository_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let folder = root.join("repo");
        let git = folder.join(".git");
        create_dir_all(git.join("objects/ab")).unwrap();
        create_dir_all(git.join("refs/heads")).unwrap();
        write(git.join("objects/ab/cd"), b"object").unwrap();
        write(git.join("refs/heads/main"), b"branch").unwrap();
        write(git.join("HEAD"), b"head").unwrap();
        let dest = root.join("snapshot");
        create_dir(&dest).unwrap();
        copy_repository(
            &root,
            &folder,
            &dest,
            &mut SnapshotBudget {
                bytes_left: 16,
                entries_left: 7,
                depth_limit: 2,
            },
        )
        .unwrap();
        assert_eq!(read(dest.join("objects/ab/cd")).unwrap(), b"object");
        assert_eq!(read(dest.join("refs/heads/main")).unwrap(), b"branch");
        assert_eq!(read(dest.join("HEAD")).unwrap(), b"head");

        for (bytes_left, entries_left, depth_limit, error) in [
            (15, 7, 2, SNAPSHOT_SIZE_ERROR),
            (16, 6, 2, SNAPSHOT_TREE_ERROR),
            (16, 2, 2, SNAPSHOT_TREE_ERROR),
            (16, 7, 1, SNAPSHOT_TREE_ERROR),
        ] {
            let dest = tempfile::tempdir_in(&root).unwrap();
            let err = copy_repository(
                &root,
                &folder,
                dest.path(),
                &mut SnapshotBudget {
                    bytes_left,
                    entries_left,
                    depth_limit,
                },
            )
            .unwrap_err();
            assert_eq!(err.1, error);
            assert!(!dest.path().join("HEAD").exists());
        }
    }

    #[test]
    fn snapshot_staging_counts_bytes_from_the_open_file() {
        let mut budget = SnapshotBudget {
            bytes_left: 4,
            ..SnapshotBudget::EXPORT
        };
        let mut dest = Vec::new();
        budget.copy(&b"ab"[..], &mut dest).unwrap();
        let error = budget.copy(&b"cde"[..], &mut dest).unwrap_err();
        assert_eq!(error.1, SNAPSHOT_SIZE_ERROR);
        assert_eq!(dest, b"abcd");
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_uses_the_open_directory_and_rejects_links() {
        use std::fs::{hard_link, rename};
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let original = root.join("original");
        create_dir(&original).unwrap();
        write(original.join("plain"), b"first").unwrap();
        let opened = open_workspace_root(&original).unwrap();
        let kept = root.join("kept");
        rename(&original, &kept).unwrap();
        create_dir(&original).unwrap();
        write(original.join("different"), b"second").unwrap();
        let dest = root.join("snapshot");
        let mut budget = SnapshotBudget::EXPORT;
        copy_plain_tree(&opened, &dest, false, 1, &mut budget).unwrap();
        assert_eq!(read(dest.join("plain")).unwrap(), b"first");
        assert!(!dest.join("different").exists());

        symlink(original.join("different"), kept.join("alias")).unwrap();
        hard_link(original.join("different"), kept.join("hard")).unwrap();
        for name in ["alias", "hard"] {
            assert!(
                copy_snapshot_file(&opened, OsStr::new(name), &dest.join(name), &mut budget,)
                    .is_err()
            );
            assert!(!dest.join(name).exists());
        }
    }

    mod clone_repo_name_properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn github_clone_repo_name_never_produces_traversal_or_hidden_directory(
                raw in prop_oneof![
                    any::<String>(),
                    ("[^/]{0,20}", "[^/]{0,20}").prop_map(|(a, b)| format!("{a}/{b}")),
                    Just("owner/..".to_owned()),
                    Just("owner/.".to_owned()),
                    Just("owner/.git".to_owned()),
                    Just("owner/a\\b".to_owned()),
                    Just("owner/a/b".to_owned()),
                ],
            ) {
                if let Some(name) = repo_name(&raw) {
                    prop_assert!(!name.is_empty());
                    prop_assert!(!name.starts_with('.'));
                    prop_assert_ne!(name, ".");
                    prop_assert_ne!(name, "..");
                    prop_assert!(!name.contains(['/', '\\', '\0']));
                    prop_assert_eq!(Path::new(name).file_name(), Some(OsStr::new(name)));
                }
            }
        }
    }
}
