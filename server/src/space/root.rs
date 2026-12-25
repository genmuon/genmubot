//! Storage location (docs/space.md): the one folder a personal server keeps everything a Bot
//! sees in, My files and every Bot's own folder under `Bot/`, named after it. Choosing another
//! folder moves it all there as the backend starts again: then no Bot runs and nothing is open,
//! and a move cut off half way goes on from where it was at the next start.
use super::*;
use std::time::Duration;

/// The chosen folder, written in the data folder; without it, `~/Genmubot`.
const CHOSEN: &str = "space-root";
/// A move asked for, `from` and `to` on two lines, until it is done.
const MOVING: &str = "space-move";
const FAILED: &str = "space-move-failed";
/// Where in the new folder a copy to another disk is made, until it is all there.
const PART: &str = ".genmubot-moving";
pub const BOTS: &str = "Bot";
/// Beside them, the one folder all the owner's own Bots may change below full access: a
/// repository one Bot cloned and built, another goes on with. A member's is in their data folder.
pub const PROJECTS: &str = "Projects";

/// The shared projects folder beside a folder of Bots' folders.
pub fn projects(workspaces: &FsPath) -> Option<PathBuf> {
    Some(workspaces.parent()?.join(PROJECTS))
}

/// `name` is the Bots' folder however it is spelled: macOS and Windows match names in any case,
/// and Windows drops dots and spaces at the end.
pub fn is_bots(name: &str) -> bool {
    name.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(BOTS)
}

pub fn chosen(data: &FsPath, home: &FsPath) -> PathBuf {
    std::fs::read_to_string(data.join(CHOSEN))
        .ok()
        .map(|text| PathBuf::from(text.trim_end_matches(['\r', '\n'])))
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join("Genmubot"))
}

pub fn failed(data: &FsPath) -> Option<String> {
    std::fs::read_to_string(data.join(FAILED)).ok()
}

/// At start, before anything opens: a move asked for, then every Bot folder still elsewhere
/// (older releases kept them in the data folder) into `Bot/`. The space to use is returned.
/// `wait` tells the app, which gives a start two minutes, that a long copy is still going.
pub fn settle(c: &Connection, data: &FsPath, home: &FsPath, wait: bool) -> PathBuf {
    std::thread::scope(|s| {
        let (_beating, stop) = std::sync::mpsc::channel::<()>();
        if wait {
            s.spawn(move || {
                while stop.recv_timeout(Duration::from_secs(5))
                    == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    println!("GENMUBOT_DESKTOP_WAIT");
                }
            });
        }
        settle_now(c, data, home)
    })
}

#[derive(serde::Serialize, Deserialize)]
struct PlannedMove {
    from: String,
    to: String,
}

fn parse_planned_move(asked: &str) -> Option<(PathBuf, PathBuf)> {
    if let Ok(plan) = serde_json::from_str::<PlannedMove>(asked) {
        return Some((PathBuf::from(plan.from), PathBuf::from(plan.to)));
    }
    let mut lines = asked.lines().map(PathBuf::from);
    Some((lines.next()?, lines.next()?))
}

/// Drops Windows' `\\?\` prefix so canonicalized paths match plain paths.
fn plain(path: &FsPath) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_owned()
}

fn canonical(path: &FsPath) -> PathBuf {
    path.canonicalize()
        .map(|p| plain(&p))
        .unwrap_or_else(|_| plain(path))
}

fn same_path(a: &FsPath, b: &FsPath) -> bool {
    let (a, b) = (plain(a), plain(b));
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn strip_base(path: &FsPath, base: &FsPath) -> Option<PathBuf> {
    let (path, base) = (plain(path), plain(base));
    #[cfg(windows)]
    {
        let mut p = path.components();
        for b in base.components() {
            let part = p.next()?;
            if !part
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
            {
                return None;
            }
        }
        Some(p.as_path().to_owned())
    }
    #[cfg(not(windows))]
    {
        path.strip_prefix(base).ok().map(FsPath::to_owned)
    }
}

fn under_path(path: &FsPath, base: &FsPath) -> bool {
    strip_base(path, base).is_some()
}

fn settle_now(c: &Connection, data: &FsPath, home: &FsPath) -> PathBuf {
    let mut root = chosen(data, home);
    if let Ok(asked) = std::fs::read_to_string(data.join(MOVING)) {
        if let Some((from, to)) = parse_planned_move(&asked) {
            match shift(c, data, home, &from, &to) {
                Ok(()) => {
                    root = to;
                    let _ = std::fs::remove_file(data.join(FAILED));
                }
                Err(error) => {
                    eprintln!("The space did not move: {error}");
                    let _ = std::fs::write(data.join(FAILED), error);
                }
            }
        }
        let _ = std::fs::remove_file(data.join(MOVING));
    }
    if let Err(error) = adopt(c, data, &root.join(BOTS)) {
        eprintln!("Some Bot folders stayed where they were: {error}");
    }
    root
}

/// `path` under `from` is the same place under `to`.
fn moved(path: &str, from: &FsPath, to: &FsPath) -> Option<String> {
    let rest = strip_base(FsPath::new(path), from)?;
    let to = plain(to);
    let new = if rest.as_os_str().is_empty() {
        to
    } else {
        to.join(rest)
    };
    Some(new.to_string_lossy().into_owned())
}

fn shift(
    c: &Connection,
    data: &FsPath,
    home: &FsPath,
    from: &FsPath,
    to: &FsPath,
) -> Result<(), String> {
    let (from, to, data_real) = (plain(from), plain(to), canonical(data));
    if same_path(&from, &to) {
        return Ok(());
    }
    // Asked for after these were checked; the folders may have changed since.
    if under_path(&to, &from)
        || under_path(&from, &to)
        || under_path(&to, &data_real)
        || under_path(&to, data)
    {
        return Err("不能搬进原来的文件夹里面".into());
    }
    let switched = same_path(&chosen(data, home), &to);
    let present = match std::fs::symlink_metadata(&from) {
        Ok(meta) if meta.is_dir() => true,
        Ok(_) => return Err("现在的位置是一个链接，不能搬".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    // Gone without being moved, its disk unplugged say: only a rename cut off before it was
    // written down leaves `to` with the space in it.
    let arrived = std::fs::read_dir(&to)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| entry.file_name() != PART);
    if !present && !switched && !arrived {
        return Err("原来的资料文件夹找不到了，资料没有搬".into());
    }
    let mut moved_by_rename = false;
    if present && !switched {
        let to_exists = match std::fs::symlink_metadata(&to) {
            Ok(meta) if meta.is_dir() => true,
            Ok(_) => return Err("选的位置不是文件夹，资料还在原来的位置".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.to_string()),
        };
        let to_empty = if !to_exists {
            true
        } else {
            match std::fs::read_dir(&to) {
                Ok(mut entries) => entries.next().is_none(),
                Err(_) => false,
            }
        };
        let renamed = to_empty && {
            if to_exists {
                let _ = std::fs::remove_dir(&to);
            }
            std::fs::rename(&from, &to).is_ok()
        };
        moved_by_rename = renamed;
        if !renamed {
            // The copy goes into a folder of its own, so nothing else that turns up in `to`
            // after it was chosen is ever deleted or written over.
            let part = to.join(PART);
            let others = match std::fs::read_dir(&to) {
                Ok(entries) => entries.flatten().any(|entry| entry.file_name() != PART),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.to_string()),
            };
            if others {
                return Err("选的文件夹里多了别的东西，资料还在原来的位置".into());
            }
            let copied = mirror(&from, &part)
                .map_err(|e| e.to_string())
                .and_then(|()| same(&from, &part))
                .and_then(|()| lift(&part, &to));
            if let Err(error) = copied {
                let _ = std::fs::remove_dir_all(&part);
                eprintln!("The space copy failed: {error}");
                return Err("没能搬完，资料还在原来的位置".into());
            }
        }
    }
    if let Err(e) = std::fs::create_dir_all(&to) {
        if moved_by_rename {
            let _ = std::fs::rename(&to, &from);
        }
        return Err(e.to_string());
    }
    if let Err(e) = crate::backup::rewrite(c, |path| moved(path, &from, &to), false) {
        if moved_by_rename {
            let _ = std::fs::rename(&to, &from);
        }
        return Err(e.to_string());
    }
    let write_chosen = (|| -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(data)?;
        std::io::Write::write_all(&mut file, to.to_string_lossy().as_bytes())?;
        file.persist(data.join(CHOSEN)).map_err(|e| e.error)?;
        Ok(())
    })();
    if let Err(e) = write_chosen {
        let _ = crate::backup::rewrite(c, |path| moved(path, &to, &from), false);
        if moved_by_rename {
            let _ = std::fs::rename(&to, &from);
        }
        return Err(e.to_string());
    }
    // A copy is complete and in use, so a part that cannot be deleted only takes room.
    if std::fs::symlink_metadata(&from).is_ok() {
        if let Err(error) = std::fs::remove_dir_all(&from) {
            eprintln!("The old space was not all deleted: {error}");
        }
    }
    Ok(())
}

/// A copy's contents, out of their own folder and into `to`, none over anything already there.
/// Known limit: cut off half way, what was lifted stays beside the next try; the space itself is
/// still whole where it was.
fn lift(part: &FsPath, to: &FsPath) -> Result<(), String> {
    let text = |e: std::io::Error| e.to_string();
    for entry in std::fs::read_dir(part).map_err(text)? {
        let entry = entry.map_err(text)?;
        let target = to.join(entry.file_name());
        if std::fs::symlink_metadata(&target).is_ok() {
            return Err(format!("{} is already there", target.display()));
        }
        std::fs::rename(entry.path(), target).map_err(text)?;
    }
    let kept = std::fs::metadata(part).map_err(text)?.permissions();
    std::fs::remove_dir(part).map_err(text)?;
    std::fs::set_permissions(to, kept).map_err(text)
}

#[cfg(unix)]
fn remove_existing(path: &FsPath) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(old) if old.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Makes `to` the same as `from`, copying only what differs, so it can start again half way.
fn mirror(from: &FsPath, to: &FsPath) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target = std::fs::read_link(from)?;
            let same_link = std::fs::symlink_metadata(to).ok().is_some_and(|old| {
                old.file_type().is_symlink()
                    && std::fs::read_link(to).ok().as_deref() == Some(target.as_path())
            });
            if !same_link {
                remove_existing(to)?;
                std::os::unix::fs::symlink(target, to)?;
            }
        }
        return Ok(());
    }
    if !meta.is_dir() {
        let current = std::fs::symlink_metadata(to).ok();
        let fresh = current.as_ref().is_some_and(|old| {
            old.is_file() && old.len() == meta.len() && old.modified().ok() >= meta.modified().ok()
        });
        if !fresh {
            if let Some(old) = current {
                if old.is_dir() {
                    std::fs::remove_dir_all(to)?;
                } else {
                    #[cfg(not(unix))]
                    #[cfg_attr(
                        windows,
                        expect(
                            clippy::permissions_set_readonly_false,
                            reason = "Windows clears the read-only attribute without changing the ACL"
                        )
                    )]
                    if old.permissions().readonly() {
                        let mut perms = old.permissions();
                        perms.set_readonly(false);
                        let _ = std::fs::set_permissions(to, perms);
                    }
                    std::fs::remove_file(to)?;
                }
            }
            std::fs::copy(from, to)?;
        }
        return Ok(());
    }
    if std::fs::symlink_metadata(to).is_ok_and(|old| !old.is_dir()) {
        std::fs::remove_file(to)?;
    }
    std::fs::create_dir_all(to)?;
    let mut names = std::collections::HashSet::new();
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        if crate::attachments::workspace_files::is_special(entry.file_type()?) {
            continue;
        }
        names.insert(entry.file_name());
        mirror(&entry.path(), &to.join(entry.file_name()))?;
    }
    for entry in std::fs::read_dir(to)? {
        let entry = entry?;
        if !names.contains(&entry.file_name()) {
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(path)?;
            } else {
                std::fs::remove_file(path)?;
            }
        }
    }
    std::fs::set_permissions(to, meta.permissions())
}

/// Every name, kind and size in `from` is in `to` too.
fn same(from: &FsPath, to: &FsPath) -> Result<(), String> {
    fn list(root: &FsPath, at: &FsPath, out: &mut Vec<(PathBuf, u8, u64)>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(at)? {
            let entry = entry?;
            let meta = std::fs::symlink_metadata(entry.path())?;
            #[cfg(not(unix))]
            if meta.file_type().is_symlink() {
                continue;
            }
            // Neither `mirror` nor `copy_tree` brings one.
            if crate::attachments::workspace_files::is_special(meta.file_type()) {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(&entry.path())
                .to_owned();
            let kind = if meta.file_type().is_symlink() {
                2
            } else if meta.is_dir() {
                1
            } else {
                0
            };
            out.push((relative, kind, if meta.is_file() { meta.len() } else { 0 }));
            if meta.is_dir() {
                list(root, &entry.path(), out)?;
            }
        }
        Ok(())
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    list(from, from, &mut a).map_err(|e| e.to_string())?;
    list(to, to, &mut b).map_err(|e| e.to_string())?;
    a.sort();
    b.sort();
    if a == b {
        Ok(())
    } else {
        Err("the copy differs".into())
    }
}

/// A folder name for a Bot called `name`, on any system.
pub fn folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut cleaned = cleaned
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' '])
        .trim()
        .to_owned();
    while cleaned.len() > 200 {
        cleaned.pop();
    }
    cleaned = cleaned.trim_end_matches(['.', ' ']).to_owned();
    let stem = cleaned.split('.').next().unwrap_or(&cleaned);
    let reserved = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
        || (stem.len() == 4
            && stem.get(..3).is_some_and(|head| {
                head.eq_ignore_ascii_case("COM") || head.eq_ignore_ascii_case("LPT")
            })
            && stem.as_bytes()[3].is_ascii_digit());
    if cleaned.is_empty() || reserved {
        cleaned = format!("Bot {cleaned}").trim().to_owned();
    }
    cleaned
}

fn is_own(candidate: &FsPath, own: Option<&FsPath>) -> bool {
    let Some(own) = own else {
        return false;
    };
    #[cfg(any(target_os = "macos", windows))]
    {
        own == candidate
            || (own.parent() == candidate.parent()
                && own
                    .file_name()
                    .zip(candidate.file_name())
                    .is_some_and(|(a, b)| {
                        a.to_string_lossy()
                            .eq_ignore_ascii_case(&b.to_string_lossy())
                    }))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        own == candidate
    }
}

/// The first of `name`, `name 2`, `name 3`… not in `dir`; `own` counts as free.
pub fn free(dir: &FsPath, name: &str, own: Option<&FsPath>) -> PathBuf {
    let base = folder_name(name);
    (1..)
        .map(|n| {
            dir.join(if n == 1 {
                base.clone()
            } else {
                format!("{base} {n}")
            })
        })
        .find(|path| is_own(path, own) || std::fs::symlink_metadata(path).is_err())
        .unwrap_or_else(|| dir.join(base))
}

fn is_cross_device(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(18)
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17)
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Moves a Bot's folder to `to` and has everything that named it follow.
pub fn rehome(c: &Connection, from: &FsPath, to: &FsPath) -> Result<(), String> {
    match std::fs::rename(from, to) {
        Ok(()) => {
            return crate::backup::rewrite(c, |path| moved(path, from, to), false).map_err(|e| {
                let _ = std::fs::rename(to, from);
                e.to_string()
            });
        }
        Err(e) if !is_cross_device(&e) => return Err(e.to_string()),
        Err(_) => {}
    }
    crate::backup::copy_tree(from, to)
        .and_then(|()| same(from, to).map_err(std::io::Error::other))
        .map_err(|e| {
            let _ = std::fs::remove_dir_all(to);
            e.to_string()
        })?;
    if let Err(e) = crate::backup::rewrite(c, |path| moved(path, from, to), false) {
        let _ = std::fs::remove_dir_all(to);
        return Err(e.to_string());
    }
    if let Err(error) = std::fs::remove_dir_all(from) {
        eprintln!("The old Bot folder was not all deleted: {error}");
    }
    Ok(())
}

/// Every live Bot's folder Genmubot made, moved under `bots` and named after the Bot. A copy of
/// what they were is taken first.
fn adopt(c: &Connection, data: &FsPath, bots: &FsPath) -> Result<(), String> {
    // New Bots are made in it, even on a first start with none to move.
    match crate::service::private_dir(std::fs::DirBuilder::new().recursive(true)).create(bots) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    let rows = c
        .prepare(
            "SELECT b.name,w.project FROM managed_bot_workspaces w JOIN bots b ON b.id=w.bot_id
             LEFT JOIN bot_metadata m ON m.bot_id=b.id
             WHERE m.deleted_at IS NULL ORDER BY b.created_at,b.id",
        )
        .and_then(|mut q| {
            q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(|e| e.to_string())?;
    let here = bots.canonicalize().ok().map(|p| plain(&p));
    let away: Vec<_> = rows
        .into_iter()
        .filter(|(_, project)| {
            let project = FsPath::new(project);
            project.is_dir()
                && !here
                    .as_deref()
                    .is_some_and(|h| project.parent().is_some_and(|p| same_path(p, h)))
        })
        .collect();
    if away.is_empty() {
        return Ok(());
    }
    let bots = bots
        .canonicalize()
        .map(|p| plain(&p))
        .map_err(|e| e.to_string())?;
    crate::backup::take(
        data,
        &data.join("bot-workspaces"),
        // `backup::dir`, beside this data folder.
        &data.with_file_name("backups"),
        "before-space",
        crate::backup::Scope::Daily,
    )
    .map_err(|e| e.to_string())?;
    for (name, project) in away {
        let to = free(&bots, &name, None);
        rehome(c, FsPath::new(&project), &to)?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct Choice {
    path: String,
}

/// Storage location → Change: where to move to, kept for the next start. The chosen folder itself
/// when it is empty, else a new `Genmubot` in it.
pub async fn choose(
    State(a): State<App>,
    headers: HeaderMap,
    Json(choice): Json<Choice>,
) -> ApiResult {
    kept_here(&a, &headers)?;
    // Someone else's folder this one links to: whose it is cannot be told, so it stays.
    if std::fs::symlink_metadata(&a.space.root).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(bad("现在的位置是一个链接，不能搬"));
    }
    let picked = FsPath::new(&choice.path);
    let folder = std::fs::symlink_metadata(picked)
        .ok()
        .filter(|meta| meta.is_dir() && picked.is_absolute())
        .and_then(|_| picked.canonicalize().ok())
        .map(|p| plain(&p))
        .ok_or_else(|| bad("请选一个文件夹"))?;
    let empty = std::fs::read_dir(&folder)
        .map_err(|_| bad("请选一个文件夹"))?
        .next()
        .is_none();
    let to = if empty {
        folder
    } else {
        folder.join("Genmubot")
    };
    if !empty && std::fs::symlink_metadata(&to).is_ok() {
        return Err(bad("那里已经有 Genmubot 文件夹，请换一个"));
    }
    let from = canonical(&a.space.root);
    let data = a
        .data_dir()
        .canonicalize()
        .map(|p| plain(&p))
        .map_err(|_| bad("没能找到应用数据位置"))?;
    if same_path(&to, &from) {
        return Err(bad("资料已经在这里"));
    }
    if under_path(&to, &from) || under_path(&from, &to) || under_path(&to, &data) {
        return Err(bad("不能搬进原来的文件夹里面"));
    }
    {
        let c = a.db.lock().unwrap();
        let busy: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE status IN ('queued','running'))",
            [],
            |r| r.get(0),
        )?;
        if busy {
            return Err(conflict("有 Bot 正在运行，等它做完再换"));
        }
    }
    let asked = serde_json::to_string(&PlannedMove {
        from: from.to_string_lossy().into_owned(),
        to: to.to_string_lossy().into_owned(),
    })
    .map_err(|_| bad("没能记下新的位置"))?;
    std::fs::write(data.join(MOVING), asked).map_err(|_| bad("没能记下新的位置"))?;
    let _ = std::fs::remove_file(data.join(FAILED));
    Ok(Json(json!({"path": shown(&to), "restart_required": true})))
}

/// Only the owner, on the primary itself, and never for a team.
pub fn kept_here(a: &App, headers: &HeaderMap) -> Result<(), ApiError> {
    if !desktop_setup::direct_local(a, headers)
        || !(a.desktop && a.hooks.lifecycle().is_business_mode(a))
        || a.hooks.policy().member(a).is_some()
        || a.hooks.policy().has_team_session(&a.connectors.store)
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "请在本设备上操作".into()));
    }
    Ok(())
}

/// A path as Explorer and Finder write it.
pub fn shown(path: &FsPath) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_s_folder_is_named_after_it_on_any_system() {
        assert_eq!(folder_name("写作助手"), "写作助手");
        assert_eq!(folder_name(" a/b:c? "), "a b c");
        assert_eq!(folder_name("..."), "Bot");
        assert_eq!(folder_name(". .a"), "a");
        assert_eq!(folder_name("con"), "Bot con");
        assert_eq!(folder_name("CON.txt"), "Bot CON.txt");
        assert_eq!(folder_name("COM1"), "Bot COM1");
        assert_eq!(folder_name("com1.2"), "Bot com1.2");
        assert_eq!(folder_name("a中"), "a中");
        assert!(is_bots("Bot") && is_bots("bot") && is_bots("BOT. ") && !is_bots("Bots"));
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Ann")).unwrap();
        assert_eq!(free(dir.path(), "Ann", None), dir.path().join("Ann 2"));
        let own = dir.path().join("Ann");
        assert_eq!(free(dir.path(), "Ann", Some(&own)), own);
        #[cfg(any(target_os = "macos", windows))]
        assert_eq!(free(dir.path(), "ann", Some(&own)), dir.path().join("ann"));
    }

    fn bot(c: &Connection, id: &str, name: &str, project: &FsPath) {
        let project = project.to_string_lossy();
        c.execute(
            "INSERT INTO bots(id,name,provider,project) VALUES(?1,?2,'codex',?3)",
            [id, name, &project],
        )
        .unwrap();
        c.execute("INSERT INTO bot_metadata(bot_id) VALUES(?1)", [id])
            .unwrap();
        c.execute(
            "INSERT INTO managed_bot_workspaces(bot_id,project) VALUES(?1,?2)",
            [id, &project],
        )
        .unwrap();
    }

    fn project(c: &Connection, id: &str) -> String {
        c.query_row("SELECT project FROM bots WHERE id=?1", [id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_move_asked_for_happens_at_the_next_start_with_every_bot_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let (data, old, new) = (home.join("data"), home.join("Genmubot"), home.join("new"));
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        std::fs::create_dir_all(old.join("Bot/Ann")).unwrap();
        std::fs::write(old.join("mine.md"), "mine").unwrap();
        std::fs::write(old.join("Bot/Ann/MEMORY.md"), "ann").unwrap();
        bot(&c, "ann", "Ann", &old.join("Bot/Ann"));
        // An older release kept this one in the data folder, under its id.
        let id = "0b9d6c5e-6b36-4b1e-9b3a-2f4a52b0c001";
        std::fs::create_dir_all(data.join("bot-workspaces").join(id)).unwrap();
        std::fs::write(data.join("bot-workspaces").join(id).join("MEMORY.md"), "bo").unwrap();
        bot(&c, id, "Bo/Bo", &data.join("bot-workspaces").join(id));
        std::fs::write(data.join(CHOSEN), old.to_string_lossy().as_bytes()).unwrap();
        std::fs::write(
            data.join(MOVING),
            format!("{}\n{}", old.display(), new.display()),
        )
        .unwrap();

        assert_eq!(settle(&c, &data, &home, false), new);
        assert_eq!(chosen(&data, &home), new);
        assert!(!old.exists() && !data.join(MOVING).exists());
        assert_eq!(
            std::fs::read_to_string(new.join("mine.md")).unwrap(),
            "mine"
        );
        assert_eq!(project(&c, "ann"), new.join("Bot/Ann").to_string_lossy());
        assert_eq!(
            std::fs::read_to_string(new.join("Bot/Bo Bo/MEMORY.md")).unwrap(),
            "bo"
        );
        assert_eq!(project(&c, id), new.join("Bot/Bo Bo").to_string_lossy());
        let managed: String = c
            .query_row(
                "SELECT project FROM managed_bot_workspaces WHERE bot_id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(managed, project(&c, id));
        // A copy of how they were is kept first.
        assert!(std::fs::read_dir(home.join("backups"))
            .unwrap()
            .next()
            .is_some());

        // Done already, the next start leaves it all as it is.
        assert_eq!(settle(&c, &data, &home, false), new);
        assert_eq!(project(&c, "ann"), new.join("Bot/Ann").to_string_lossy());
    }

    #[test]
    fn a_move_that_fails_leaves_everything_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let (data, old) = (home.join("data"), home.join("Genmubot"));
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(old.join("Bot/Ann")).unwrap();
        bot(&c, "ann", "Ann", &old.join("Bot/Ann"));
        std::fs::write(data.join(CHOSEN), old.to_string_lossy().as_bytes()).unwrap();
        // Into itself: refused at start too, whatever was asked.
        let inside = old.join("deeper");
        std::fs::write(
            data.join(MOVING),
            format!("{}\n{}", old.display(), inside.display()),
        )
        .unwrap();
        assert_eq!(settle(&c, &data, &home, false), old);
        assert!(failed(&data).is_some());
        assert_eq!(project(&c, "ann"), old.join("Bot/Ann").to_string_lossy());
    }

    #[test]
    fn a_first_start_makes_the_bot_folder_for_new_bots() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let (data, space) = (home.join("data"), home.join("Genmubot"));
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(settle(&c, &data, &home, false), space);
        assert!(space.join(BOTS).is_dir());
    }

    #[test]
    fn a_copy_cut_off_half_way_goes_on_and_ends_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir_all(from.join("Bot/Ann/skills")).unwrap();
        std::fs::write(from.join("Bot/Ann/MEMORY.md"), "remember").unwrap();
        std::fs::write(from.join("notes.md"), "hello").unwrap();
        // Half way: one file there, a stale one, and one that is no longer in `from`.
        std::fs::create_dir_all(to.join("Bot")).unwrap();
        std::fs::write(to.join("notes.md"), "hel").unwrap();
        std::fs::write(to.join("gone.md"), "old").unwrap();
        #[cfg(unix)]
        let _socket = std::os::unix::net::UnixListener::bind(from.join("s")).unwrap();
        mirror(&from, &to).unwrap();
        same(&from, &to).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("notes.md")).unwrap(),
            "hello"
        );
        assert!(!to.join("gone.md").exists());
        assert!(to.join("Bot/Ann/skills").is_dir());
    }

    #[test]
    fn a_copy_leaves_alone_what_else_turned_up_in_the_new_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let (data, old, new) = (home.join("data"), home.join("Genmubot"), home.join("new"));
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("mine.md"), "mine").unwrap();
        std::fs::create_dir_all(new.join(PART)).unwrap();
        std::fs::write(new.join("theirs.md"), "theirs").unwrap();
        assert!(shift(&c, &data, &home, &old, &new).is_err());
        assert_eq!(
            std::fs::read_to_string(new.join("theirs.md")).unwrap(),
            "theirs"
        );
        assert!(old.join("mine.md").exists());
        // The old one unplugged: nothing is moved, it stays the space.
        let away = home.join("away");
        bot(&c, "ann", "Ann", &away.join("Bot/Ann"));
        assert!(shift(&c, &data, &home, &away, &home.join("empty")).is_err());
        assert_eq!(project(&c, "ann"), away.join("Bot/Ann").to_string_lossy());
        assert_ne!(chosen(&data, &home), home.join("empty"));

        // Only its own copy there: it goes on, and the folder ends up as the space.
        std::fs::remove_file(new.join("theirs.md")).unwrap();
        std::fs::write(new.join(PART).join("stale.md"), "x").unwrap();
        std::fs::create_dir_all(old.join("Bot")).unwrap();
        mirror(&old, &new.join(PART)).unwrap();
        lift(&new.join(PART), &new).unwrap();
        assert_eq!(
            std::fs::read_to_string(new.join("mine.md")).unwrap(),
            "mine"
        );
        assert!(!new.join(PART).exists() && !new.join("stale.md").exists());
    }

    #[test]
    fn shift_rejects_file_destination_and_symlink_source_and_mirror_replaces_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let (data, old, file_dest) = (
            home.join("data"),
            home.join("Genmubot"),
            home.join("not-a-dir"),
        );
        let c = Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("mine.md"), "mine").unwrap();
        std::fs::write(&file_dest, "keep me").unwrap();
        // A regular file at `to` must be rejected without touching it.
        assert!(shift(&c, &data, &home, &old, &file_dest).is_err());
        assert_eq!(std::fs::read_to_string(&file_dest).unwrap(), "keep me");
        assert!(old.join("mine.md").exists());

        // JSON planned move preserves special characters such as newlines on Unix.
        let plan = serde_json::to_string(&PlannedMove {
            from: old.to_string_lossy().into_owned(),
            to: home.join("line1\nline2").to_string_lossy().into_owned(),
        })
        .unwrap();
        let (parsed_from, parsed_to) = parse_planned_move(&plan).unwrap();
        assert_eq!(parsed_from, old);
        assert_eq!(parsed_to, home.join("line1\nline2"));

        #[cfg(unix)]
        {
            // A symlink swapped in at `from` is rejected by `shift`.
            let link_from = home.join("linked-space");
            std::os::unix::fs::symlink(&old, &link_from).unwrap();
            assert!(shift(&c, &data, &home, &link_from, &home.join("fresh")).is_err());

            // `mirror` unlinks a symlink at `to` instead of following it and overwriting outside.
            let outside = home.join("outside.txt");
            std::fs::write(&outside, "secret").unwrap();
            let mirror_to = home.join("mirror-to");
            std::fs::create_dir_all(&mirror_to).unwrap();
            std::os::unix::fs::symlink(&outside, mirror_to.join("mine.md")).unwrap();
            mirror(&old, &mirror_to).unwrap();
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), "secret");
            assert_eq!(
                std::fs::read_to_string(mirror_to.join("mine.md")).unwrap(),
                "mine"
            );
            assert!(!std::fs::symlink_metadata(mirror_to.join("mine.md"))
                .unwrap()
                .file_type()
                .is_symlink());
        }
    }
}
