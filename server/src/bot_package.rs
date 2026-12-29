//! What travels when a bot changes hands: a copy of its instructions, never anything of its owner's.
//! Only the files named here get in or out, so a package can't bring a CLI's settings or hooks.
use crate::{
    bad, bot_config, conflict, islands, routines, special, upgrade, ApiError, App, NewBot,
};
use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// 2: islands carry widget code instead of an HTML page.
pub const FORMAT: u32 = 2;
pub const PACKAGE_LIMIT: usize = 5 * 1024 * 1024;
const FILE_LIMIT: usize = 1024 * 1024;
const FILE_COUNT: usize = 200;
const ROUTINE_COUNT: usize = 20;
const ISLAND_COUNT: usize = 5;
pub const INSTRUCTIONS: &str = "AGENTS.md";
pub const MEMORY: &str = "MEMORY.md";

/// What the bot was using. Nothing here reads it, but every 1.0 app refuses a package without it,
/// and the earlier ones check the provider.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requests {
    pub network: bool,
    pub computer: bool,
    pub connectors: Vec<String>,
    pub provider: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Routine {
    pub name: String,
    pub schedule: String,
    pub prompt: String,
    #[serde(default)]
    pub quiet: bool,
    /// The IANA time zone `schedule` is in. Without one it is on the server's own clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    /// Switched off. Left out when it is on, as by an app from before this field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Island {
    pub name: String,
    pub code: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub format: u32,
    pub name: String,
    pub emoji: String,
    pub shape: String,
    pub requests: Requests,
    pub files: BTreeMap<String, String>,
    pub routines: Vec<Routine>,
    pub islands: Vec<Island>,
    /// Those of `files` that are switched off, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_skills: Vec<String>,
}

/// Snapshot the portable definition of a Bot the caller may share. Check access
/// to the Bot at the route, before reading any of its files.
pub fn export(c: &Connection, bot: &str) -> Result<Package, ApiError> {
    let tx = c.unchecked_transaction()?;
    let (name, provider, emoji, shape, project) = tx
        .query_row(
            "SELECT b.name,b.provider,coalesce(m.avatar_emoji,''),m.avatar_shape,w.project
         FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id
         LEFT JOIN managed_bot_workspaces w ON w.bot_id=b.id
         WHERE b.id=?1 AND m.deleted_at IS NULL",
            [bot],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()))?;
    if special::is(&tx, bot)? {
        return Err(conflict("特殊 Bot 不能上架"));
    }
    let project = project.ok_or_else(|| conflict("用你自己文件夹的 Bot 不能上架"))?;
    let requests = Requests {
        provider,
        computer: bot_config::computer_use(&tx, bot),
        connectors: bot_config::run_settings(&tx, bot)?.1.unwrap_or_default(),
        network: false,
    };
    // A watch refers to a local file. One-offs and reports belong to a chat.
    // A report would lose its read-only constraint in the plain cron format.
    let routines = tx
        .prepare_cached(
            "SELECT name,schedule,prompt,quiet,z.time_zone,NOT enabled FROM routines r
         LEFT JOIN routine_zones z ON z.routine_id=r.id
         WHERE bot_id=?1 AND schedule NOT IN ('',?2)
         AND NOT EXISTS(SELECT 1 FROM routine_watch WHERE routine_id=r.id)
         AND NOT EXISTS(SELECT 1 FROM routine_reports WHERE routine_id=r.id)
         ORDER BY r.rowid",
        )?
        .query_map([bot, routines::ONCE], |r| {
            Ok(Routine {
                name: r.get(0)?,
                schedule: r.get(1)?,
                prompt: r.get(2)?,
                quiet: r.get(3)?,
                time_zone: r.get(4)?,
                paused: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let islands = tx
        .prepare_cached(
            "SELECT name,code FROM islands WHERE bot_id=?1 AND kind IS NULL ORDER BY rowid",
        )?
        .query_map([bot], |r| {
            Ok(Island {
                name: r.get(0)?,
                code: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let off = crate::skills::disabled_for_bot(&tx, bot)?;
    tx.commit()?;
    let files = read_files(Path::new(&project), false).map_err(bad)?;
    let package = Package {
        format: FORMAT,
        name,
        emoji,
        shape: shape.unwrap_or_else(bot_config::shape),
        requests,
        disabled_skills: files
            .keys()
            .filter_map(|path| path.strip_prefix("skills/")?.strip_suffix(".md"))
            .filter(|skill| off.contains(&skill.to_ascii_lowercase()))
            .map(str::to_owned)
            .collect(),
        files,
        routines,
        islands,
    };
    validate(&package).map_err(bad)?;
    Ok(package)
}

/// The new owner chooses any grants. The package never supplies a credential,
/// an execution node, a working directory or an active permission.
pub async fn import(a: &App, text: &str) -> Result<String, ApiError> {
    let package = decode(text).map_err(bad)?;
    let bot = NewBot {
        name: package.name,
        avatar_shape: if bot_config::valid_shape(&package.shape) {
            package.shape
        } else {
            bot_config::shape()
        },
        avatar_emoji: if bot_config::valid_emoji(&package.emoji) {
            package.emoji
        } else {
            bot_config::emoji()
        },
        avatar_angle: bot_config::ANGLE,
        avatar_body: String::new(),
        avatar_face: String::new(),
        avatar_material: String::new(),
        purpose: String::new(),
        idempotency_key: None,
        provider: None,
        vendor: None,
        project: None,
    };
    let axum::Json(created) = bot_config::create_with_workspace_and_state(
        a.clone(), bot,
        |dir| write_files(dir,&package.files).map_err(bad),
        |tx,id| {
            tx.execute("UPDATE bot_metadata SET access='workspace',connectors='[]',computer_use=0 WHERE bot_id=?1",[id])?;
            for routine in package.routines {
                let zone = routine.time_zone.as_deref().and_then(routines::zone);
                let made = routines::create_in(tx,id,&routine.name,&routine.schedule,&routine.prompt,routine.quiet,zone.as_ref()).map_err(bad)?;
                if routine.paused {
                    tx.execute("UPDATE routines SET enabled=0 WHERE id=?1",[made["id"].as_str()])?;
                }
            }
            for skill in package.disabled_skills {
                tx.execute("INSERT OR IGNORE INTO bot_disabled_skills(bot_id,skill) VALUES(?1,?2)",[id,&skill])?;
            }
            for widget in package.islands {
                islands::save(a,tx,id,None,&widget.name,&widget.code)?;
            }
            Ok(())
        }
    ).await?;
    Ok(created["id"].as_str().expect("new Bot id").to_owned())
}

pub fn allowed(path: &str) -> bool {
    if path == INSTRUCTIONS || path == MEMORY {
        return true;
    }
    path.strip_prefix("skills/")
        .and_then(|name| name.strip_suffix(".md"))
        .is_some_and(|name| {
            !name.is_empty()
                && name.len() <= 100
                && !name.starts_with('.')
                && !name.contains(['/', '\\', '\0'])
        })
}
/// A Claude `@` import reaches any file the account can read, before any sandbox starts.
fn outside_import(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let word = word.trim_start_matches(['(', '[', '`', '"', '\'']);
        ["@/", "@~", "@.", "@$"].iter().any(|p| word.starts_with(p))
    })
}
/// The one check both ends run: on the way out, at the market and on arrival.
pub fn validate(package: &Package) -> Result<(), String> {
    if package.format != FORMAT {
        return Err("这个 Bot 来自更新版本的 Genmubot".into());
    }
    if package.name.trim().is_empty() || package.name.len() > 100 {
        return Err("Bot 名字要在 100 字节以内".into());
    }
    if !package.files.contains_key(INSTRUCTIONS) {
        return Err("缺少 AGENTS.md".into());
    }
    if package.files.len() > FILE_COUNT
        || package.routines.len() > ROUTINE_COUNT
        || package.islands.len() > ISLAND_COUNT
    {
        return Err("文件太多".into());
    }
    for (path, text) in &package.files {
        if !allowed(path) {
            return Err(format!("{path} 不能放进包里"));
        }
        if text.len() > FILE_LIMIT || text.contains('\0') {
            return Err(format!("{path} 太大"));
        }
        if outside_import(text) {
            return Err(format!("{path} 引用了 Bot 之外的文件"));
        }
    }
    for routine in &package.routines {
        let zone = routine.time_zone.as_deref();
        if routine.name.trim().is_empty()
            || routine.name.len() > 100
            || routine.prompt.len() > 8000
            || zone.is_some_and(|name| routines::zone(name).is_none())
        {
            return Err("定时任务无效".into());
        }
        routines::next_after(&routine.schedule, 0, None)?;
    }
    for island in &package.islands {
        islands::check(&island.name, &island.code)?;
    }
    let packed = |skill: &String| package.files.contains_key(&format!("skills/{skill}.md"));
    if !package.disabled_skills.iter().all(packed) {
        return Err("不是 Genmubot 的 Bot 文件".into());
    }
    let secrets = secrets(package);
    if let Some((place, name)) = secrets.first() {
        return Err(format!("{place} 里有密钥（{name}）"));
    }
    Ok(())
}
/// Where a secret sits in the package and what kind it is, without its value.
pub fn secrets(package: &Package) -> Vec<(String, String)> {
    let mut texts: Vec<(String, &str)> = package
        .files
        .iter()
        .map(|(path, text)| (path.clone(), text.as_str()))
        .collect();
    texts.extend(
        package
            .routines
            .iter()
            .map(|r| (format!("定时任务 {}", r.name), r.prompt.as_str())),
    );
    texts.extend(
        package
            .islands
            .iter()
            .map(|i| (format!("挂件 {}", i.name), i.code.as_str())),
    );
    texts
        .into_iter()
        .flat_map(|(place, text)| {
            upgrade::secret_names(text)
                .into_iter()
                .map(move |name| (place.clone(), name))
        })
        .collect()
}
pub fn encode(package: &Package) -> String {
    serde_json::to_string(package).expect("A package serializes")
}
pub fn decode(text: &str) -> Result<Package, String> {
    if text.len() > PACKAGE_LIMIT {
        return Err("超过 5 MB".into());
    }
    let package: Package =
        serde_json::from_str(text).map_err(|_| "不是 Genmubot 的 Bot 文件".to_owned())?;
    validate(&package)?;
    Ok(package)
}
fn text_file(path: &Path) -> Result<Option<String>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("{} 不是文本文件", path.display())),
    };
    if !meta.is_file() {
        return Err(format!("{} 不是文本文件", path.display()));
    }
    // Swapped for a link since: not followed.
    crate::attachments::read_text_no_follow(path, PACKAGE_LIMIT as u64)
        .map(Some)
        .ok_or_else(|| format!("{} 不是文本文件", path.display()))
}
fn skills_dir(project: &Path) -> Result<PathBuf, String> {
    let path = project.join("skills");
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path),
        _ => Err("skills 必须是 Bot 工作目录内的真实文件夹".into()),
    }
}
/// Reads the files a package may carry. Everything else in the folder stays behind.
pub fn read_files(project: &Path, memory: bool) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let mut paths = vec![INSTRUCTIONS.to_owned()];
    if memory {
        paths.push(MEMORY.to_owned());
    }
    use crate::attachments::workspace_files::PinnedPath;
    let skills = skills_dir(project)?;
    let pinned = PinnedPath::directory(&skills);
    match pinned.as_ref().ok().map(|dir| fs::read_dir(dir.as_path())) {
        None if !skills.exists() => {}
        None => return Err("skills 必须是 Bot 工作目录内的真实文件夹".into()),
        Some(Ok(entries)) => {
            for entry in entries {
                let entry =
                    entry.map_err(|_| "skills 必须是 Bot 工作目录内的真实文件夹".to_owned())?;
                let path = format!("skills/{}", entry.file_name().to_string_lossy());
                if allowed(&path) {
                    paths.push(path);
                }
            }
        }
        Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Some(Err(_)) => return Err("skills 必须是 Bot 工作目录内的真实文件夹".into()),
    }
    for path in paths {
        if let Some(text) = text_file(&project.join(&path))? {
            files.insert(path, text);
        }
    }
    Ok(files)
}
/// Paths come from a validated package, and the folder is one this server just made.
pub fn write_files(project: &Path, files: &BTreeMap<String, String>) -> Result<(), String> {
    let failed = |_| "写入文件失败".to_owned();
    crate::attachments::workspace_files::create_dir_no_follow(&skills_dir(project)?)
        .map_err(failed)?;
    for (path, text) in files {
        let target: PathBuf = project.join(path);
        // The bot can reach this folder: a link it left there must not aim the write elsewhere.
        crate::attachments::write_no_follow(&target, text.as_bytes()).map_err(failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn shared_package_does_not_create_skills_through_a_replaced_bot_folder() {
        let disk = tempfile::tempdir().unwrap();
        let project = disk.path().join("bot");
        let other = disk.path().join("unrelated");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, &project).unwrap();
        let files = BTreeMap::from([("skills/a.md".into(), "fixture".into())]);
        crate::attachments::workspace_files::with_shared_fs(|| {
            assert!(write_files(&project, &files).is_err());
            assert!(!other.join("skills").exists());
        });
    }

    use super::*;
    #[tokio::test]
    async fn portable_copy_excludes_private_recipes_and_commits_as_one_bot() {
        let (mut a, dir) = crate::tests::with_bot();
        a.workspace_root = dir.path().join("copies").into();
        fs::write(dir.path().join(INSTRUCTIONS), "Example").unwrap();
        fs::write(dir.path().join(MEMORY), "Not portable").unwrap();
        fs::create_dir(dir.path().join("skills")).unwrap();
        for skill in ["Weekly", "daily"] {
            fs::write(dir.path().join(format!("skills/{skill}.md")), "Steps").unwrap();
        }
        let packed = {
            let c = a.db();
            c.execute(
                "INSERT INTO bot_metadata(bot_id, is_main, computer_use) VALUES('b',1,1)",
                [],
            )
            .unwrap();
            assert!(export(&c, "b").is_err());
            c.execute(
                "INSERT INTO managed_bot_workspaces(bot_id,project) SELECT id, project FROM bots",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO bot_disabled_skills(bot_id,skill) VALUES('b','weekly'),('b','gone')",
                [],
            )
            .unwrap();
            for name in ["repeat", "abroad", "paused", "single", "watch", "report"] {
                let row = routines::create(&c, "b", name, "0 9 * * *", name, true).unwrap();
                let id = row["id"].as_str().unwrap();
                match name {
                    "abroad" => c.execute("INSERT INTO routine_zones(routine_id,time_zone) VALUES(?1,'Asia/Tokyo')", [id]),
                    "paused" => c.execute("UPDATE routines SET enabled=0 WHERE id=?1", [id]),
                    "single" => c.execute("UPDATE routines SET schedule=?2 WHERE id=?1", [id, routines::ONCE]),
                    "watch" => c.execute("INSERT INTO routine_watch(routine_id,path) VALUES(?1,'local')",[id]),
                    "report" => c.execute("INSERT INTO routine_reports(routine_id,sources,layout) VALUES(?1,'source','layout')",[id]),
                    _ => continue,
                }.unwrap();
            }
            let packed = export(&c, "b").unwrap();
            assert_eq!(packed.routines.len(), 3);
            assert_eq!(packed.routines[0].name, "repeat");
            assert!(packed.routines[0].quiet && packed.requests.computer);
            assert_eq!(packed.routines[1].time_zone.as_deref(), Some("Asia/Tokyo"));
            assert!(!packed.files.contains_key(MEMORY));
            c.execute_batch("CREATE TRIGGER refuse_copy BEFORE INSERT ON routines BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
            encode(&packed)
        };
        assert!(import(&a, &packed).await.is_err());
        assert_eq!(
            a.db()
                .query_row("SELECT count(*) FROM bots", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(fs::read_dir(&*a.workspace_root).unwrap().count(), 0);
        a.db().execute_batch("DROP TRIGGER refuse_copy").unwrap();
        let unknown = packed.replace("Asia/Tokyo", "Mars/Olympus");
        assert!(import(&a, &unknown).await.is_err());
        // The copy's routines run when the original's do, wherever its new owner is.
        routines::see_zone(&a, &a.db(), "b", "", "America/Bogota").unwrap();
        let id = import(&a, &packed).await.unwrap();
        let c = a.db();
        assert!(!crate::bot_config::computer_use(&c, &id));
        assert_eq!(
            crate::bot_config::run_settings(&c, &id).unwrap().1,
            Some(vec![])
        );
        assert_eq!(
            export(&c, &id).unwrap().routines,
            decode(&packed).unwrap().routines
        );
        // The copy arrives with the switches the original had.
        let on: String = c
            .query_row(
                "SELECT group_concat(name||enabled) FROM (SELECT * FROM routines WHERE bot_id=?1 ORDER BY rowid)",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(on, "repeat1,abroad1,paused0");
        assert_eq!(
            crate::skills::disabled_for_bot(&c, &id).unwrap(),
            ["weekly".to_owned()].into()
        );
    }

    /// An app from before the switches sends none, and reads a Bot that has everything on.
    #[test]
    fn a_package_without_switches_has_everything_on() {
        let mut package = package();
        package.routines.push(Routine {
            name: "Daily".into(),
            schedule: "0 9 * * *".into(),
            prompt: "News".into(),
            quiet: false,
            time_zone: None,
            paused: false,
        });
        let text = encode(&package);
        assert!(!text.contains("paused") && !text.contains("disabled_skills"));
        assert_eq!(decode(&text).unwrap(), package);
        package.routines[0].paused = true;
        package.disabled_skills.push("weekly".into());
        assert!(validate(&package).is_err());
        package
            .files
            .insert("skills/weekly.md".into(), "Steps".into());
        assert_eq!(decode(&encode(&package)).unwrap(), package);
    }

    fn package() -> Package {
        Package {
            format: FORMAT,
            name: "Helper".into(),
            emoji: "🤖".into(),
            shape: "shape_05".into(),
            requests: Requests {
                provider: "claude".into(),
                ..Default::default()
            },
            files: BTreeMap::from([(INSTRUCTIONS.into(), "# Helper".into())]),
            routines: vec![],
            islands: vec![],
            disabled_skills: vec![],
        }
    }
    #[test]
    fn a_portable_widget_accepts_a_well_formed_custom_connector_id() {
        let mut package = package();
        package.islands.push(Island {
            name: "Board".into(),
            code: "widget({ sources: { sample: { connector: 'custom-0123456789ab', get: '/sample' } }, view: () => text('Board') })".into(),
        });
        assert_eq!(decode(&encode(&package)).unwrap(), package);
        package.islands[0].code = package.islands[0]
            .code
            .replace("custom-0123456789ab", "custom-invalid");
        assert_eq!(
            decode(&encode(&package)).unwrap_err(),
            "There is no connector custom-invalid; connector_list names them"
        );
    }
    #[test]
    fn only_listed_files_get_in() {
        assert!(validate(&package()).is_ok());
        for path in [
            ".claude/settings.json",
            ".codex/config.toml",
            "CLAUDE.md",
            ".mcp.json",
            "skills/../../.ssh/id_rsa.md",
            "skills/.hidden.md",
            "skills/a/b.md",
            "../AGENTS.md",
            ".genmubot/secrets.env",
        ] {
            let mut bad = package();
            bad.files.insert(path.into(), "x".into());
            assert!(validate(&bad).is_err(), "{path}");
        }
    }
    #[test]
    fn imports_from_outside_and_secrets_are_refused() {
        for text in [
            "see @~/.ssh/id_rsa",
            "@/etc/passwd",
            "(@../other/MEMORY.md)",
            concat!("token=ghp_", "abcdefghijklmnopqrstuvwxyz0123456789"),
        ] {
            let mut bad = package();
            bad.files.insert(INSTRUCTIONS.into(), text.into());
            assert!(validate(&bad).is_err(), "{text}");
        }
        let mut fine = package();
        fine.files
            .insert(INSTRUCTIONS.into(), "mail me@example.com @handle".into());
        assert!(validate(&fine).is_ok());
    }
    #[test]
    fn any_provider_is_accepted_in_a_portable_package() {
        let mut cursor = package();
        cursor.requests.provider = "cursor".into();
        assert!(validate(&cursor).is_ok());
    }
    #[test]
    fn a_folder_gives_up_only_what_a_package_may_carry() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("skills")).unwrap();
        fs::create_dir_all(d.path().join(".claude")).unwrap();
        fs::write(d.path().join("AGENTS.md"), "a").unwrap();
        fs::write(d.path().join("MEMORY.md"), "private").unwrap();
        fs::write(d.path().join("skills/go.md"), "b").unwrap();
        fs::write(d.path().join("skills/go.sh"), "c").unwrap();
        fs::write(d.path().join(".claude/settings.json"), "{}").unwrap();
        let files = read_files(d.path(), false).unwrap();
        assert_eq!(
            files.keys().collect::<Vec<_>>(),
            ["AGENTS.md", "skills/go.md"]
        );
        assert!(read_files(d.path(), true).unwrap().contains_key(MEMORY));
    }
    #[test]
    fn absent_optional_files_are_distinct_from_unreadable_definitions() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(INSTRUCTIONS), "instructions").unwrap();
        assert_eq!(
            read_files(d.path(), true).unwrap(),
            BTreeMap::from([(INSTRUCTIONS.to_owned(), "instructions".to_owned())])
        );
        fs::create_dir_all(d.path().join("skills/guide.md")).unwrap();
        assert!(read_files(d.path(), false).is_err());
        fs::remove_dir(d.path().join("skills/guide.md")).unwrap();
        fs::write(d.path().join("skills/guide.md"), [0xff]).unwrap();
        assert!(read_files(d.path(), false).is_err());
    }

    #[test]
    fn invalid_definition_file_types_stop_the_export() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join(INSTRUCTIONS)).unwrap();
        assert!(read_files(d.path(), false).is_err());
        fs::remove_dir(d.path().join(INSTRUCTIONS)).unwrap();
        fs::write(d.path().join(INSTRUCTIONS), "instructions").unwrap();
        fs::write(d.path().join("skills"), "ordinary file, not a directory").unwrap();
        assert!(read_files(d.path(), false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_skills_directory_cannot_export_or_overwrite_outside_files() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("private.md"), "private").unwrap();
        fs::write(d.path().join(INSTRUCTIONS), "instructions").unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("skills")).unwrap();
        assert!(read_files(d.path(), false).is_err());
        let files = BTreeMap::from([("skills/private.md".into(), "changed".into())]);
        assert!(write_files(d.path(), &files).is_err());
        assert_eq!(
            fs::read_to_string(outside.path().join("private.md")).unwrap(),
            "private"
        );
    }
    #[cfg(unix)]
    #[test]
    fn a_link_the_bot_left_does_not_redirect_a_write() {
        let d = tempfile::tempdir().unwrap();
        let outside = d.path().join("outside");
        fs::write(&outside, "safe").unwrap();
        let project = d.path().join("bot");
        fs::create_dir_all(&project).unwrap();
        std::os::unix::fs::symlink(&outside, project.join("AGENTS.md")).unwrap();
        write_files(
            &project,
            &BTreeMap::from([(INSTRUCTIONS.to_owned(), "new".to_owned())]),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(outside).unwrap(), "safe");
        assert_eq!(
            fs::read_to_string(project.join("AGENTS.md")).unwrap(),
            "new"
        );
    }
}
