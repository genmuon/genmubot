//! Package verification, installation, updates and installed-bot controls.
use super::*;

// ---- Bringing one in ----

fn verified(a: &App, reply: &Value) -> Result<Package, ApiError> {
    let text = reply["package"].as_str().unwrap_or("");
    let (listing, version, hash) = (
        reply["listing"].as_str().unwrap_or(""),
        reply["version"].as_str().unwrap_or(""),
        reply["hash"].as_str().unwrap_or(""),
    );
    let key = state(&a.db.lock().unwrap(), "key")?;
    let forged = || bad("这个包没有市场的签名");
    let engine = base64::engine::general_purpose::STANDARD;
    let key: [u8; 32] = key
        .and_then(|key| engine.decode(key).ok())
        .and_then(|key| key.try_into().ok())
        .ok_or_else(forged)?;
    let signature: [u8; 64] = engine
        .decode(reply["signature"].as_str().unwrap_or(""))
        .ok()
        .and_then(|s| s.try_into().ok())
        .ok_or_else(forged)?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key)
        .verify(
            market_server::signed_text(listing, version, hash).as_bytes(),
            &signature,
        )
        .map_err(|_| forged())?;
    if package::hash(text) != hash {
        return Err(forged());
    }
    package::decode(text).map_err(bad)
}
/// Which files came with the package, so an update replaces those and leaves the bot's own.
fn file_list(package: &Package) -> String {
    json!(package.files.keys().collect::<Vec<_>>()).to_string()
}
struct Arrival<'a> {
    package: &'a Package,
    listing: &'a str,
    version: &'a str,
    license: Option<&'a str>,
    network: bool,
    provider: Option<String>,
}
/// The limits go on before the stranger's instructions do, so no failure leaves those unlimited.
fn admit(a: &crate::App, c: &Connection, id: &str, arrival: &Arrival) -> Result<usize, ApiError> {
    let package = arrival.package;
    let tx = c.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO market_bots(bot_id,listing_id,version,license,files,network,expires_at) VALUES(?1,?2,?3,?4,?5,?6,NULL)",
        params![
            id,
            arrival.listing,
            arrival.version,
            arrival.license,
            file_list(package),
            arrival.network,
        ],
    )?;
    tx.execute(
        "UPDATE bot_metadata SET access='workspace',connectors='[]',computer_use=0 WHERE bot_id=?1",
        [id],
    )?;
    for routine in &package.routines {
        routines::create(
            &tx,
            id,
            &routine.name,
            &routine.schedule,
            &routine.prompt,
            routine.quiet,
        )
        .map_err(bad)?;
    }
    // Known limit: past the shared island limit the rest are dropped; the bot still works without them.
    let islands = package
        .islands
        .iter()
        .filter(|i| islands::save(a, &tx, id, None, &i.name, &i.code).is_ok())
        .count();
    tx.commit()?;
    Ok(islands)
}
fn unpack(project: &FsPath, package: &Package) -> Result<(), ApiError> {
    package::write_files(project, &package.files).map_err(bad)?;
    scrub(project).map_err(|_| bad("准备 Bot 文件夹失败"))
}
async fn install(a: &App, arrival: Arrival<'_>) -> ApiResult {
    let package = arrival.package;
    let provider = {
        let c = a.db.lock().unwrap();
        let main: Option<String> = c
            .query_row(
                "SELECT b.provider FROM bots b JOIN bot_metadata m ON m.bot_id=b.id WHERE m.is_main=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        // Only Codex and Claude wall a bot in, so an owner on another engine gets Claude for these.
        arrival
            .provider
            .clone()
            .or(main)
            .filter(|p| runner::walled(p))
            .unwrap_or_else(|| "claude".into())
    };
    let Json(bot) = bot_config::create(
        a.clone(),
        NewBot {
            purpose: String::new(),
            idempotency_key: None,
            name: package.name.clone(),
            provider: Some(provider),
            vendor: None,
            project: None,
            avatar_shape: Some(package.shape.clone())
                .filter(|v| bot_config::valid_shape(v))
                .unwrap_or_else(bot_config::shape),
            avatar_emoji: Some(package.emoji.clone())
                .filter(|v| bot_config::valid_emoji(v))
                .unwrap_or_else(bot_config::emoji),
            avatar_angle: bot_config::ANGLE,
            avatar_body: String::new(),
            avatar_face: String::new(),
            avatar_material: String::new(),
        },
    )
    .await?;
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let project = FsPath::new(bot["project"].as_str().unwrap_or(""));
    let admitted = admit(a, &a.db.lock().unwrap(), &id, &arrival);
    let placed = admitted.and_then(|islands| unpack(project, package).map(|_| islands));
    let islands = match placed {
        Ok(islands) => islands,
        Err(failure) => {
            let _ = bot_config::delete(State(a.clone()), Path(id)).await;
            return Err(failure);
        }
    };
    let c = a.db.lock().unwrap();
    let mut bot = bot_workbench::bot(a, &c, &id)?;
    task_context::enrich(a, &c, &mut bot)?;
    if a.hooks.telemetry().enabled(a) {
        let count = crate::hooks::count_active_bots(&c);
        a.hooks.telemetry().track(
            a,
            "bot.created",
            json!({"source": "market", "member_count": 1}),
        );
        a.hooks
            .telemetry()
            .update_user(a, "user_set", json!({"active_bots_count": count}));
    }
    Ok(Json(json!({"bot":bot,"islands":islands})))
}
fn engine(provider: Option<String>) -> Result<Option<String>, ApiError> {
    match provider.as_deref() {
        None | Some("codex") | Some("claude") => Ok(provider),
        Some(_) => Err(bad("市场的 Bot 只能用 Codex 或 Claude")),
    }
}
pub async fn install_license(
    State(a): State<App>,
    Path(license): Path<String>,
    Json(choice): Json<Install>,
) -> ApiResult {
    let provider = engine(choice.provider)?;
    let token = token(&a)?;
    let present: bool = a.db.lock().unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM market_bots m JOIN bot_metadata b ON b.bot_id=m.bot_id WHERE m.license=?1 AND b.deleted_at IS NULL)",
        [&license],
        |r| r.get(0),
    )?;
    if present {
        return Err(conflict("已经安装了"));
    }
    let Json(reply) = call(
        reqwest::Method::GET,
        &format!("/v1/licenses/{}/package", query(&license)),
        Some(&token),
        None,
    )
    .await?;
    let package = verified(&a, &reply)?;
    install(
        &a,
        Arrival {
            package: &package,
            listing: reply["listing"].as_str().unwrap_or(""),
            version: reply["version"].as_str().unwrap_or(""),
            license: Some(&license),
            network: choice.network,
            provider,
        },
    )
    .await
}
/// A file from a friend is still a stranger's instructions, so it arrives the same way.
pub async fn import(State(a): State<App>, Json(file): Json<Import>) -> ApiResult {
    let provider = engine(file.provider)?;
    let package = package::decode(&file.package).map_err(bad)?;
    let version = package::hash(&file.package);
    install(
        &a,
        Arrival {
            package: &package,
            listing: IMPORTED,
            version: &version,
            license: None,
            network: file.network,
            provider,
        },
    )
    .await
}

// ---- Keeping one ----

struct Installed {
    license: String,
    version: String,
    files: Vec<String>,
    project: String,
}
fn installed(c: &Connection, bot: &str) -> Result<Installed, ApiError> {
    c.query_row(
        "SELECT m.license,m.version,m.files,b.project FROM market_bots m JOIN bots b ON b.id=m.bot_id WHERE m.bot_id=?1 AND m.license IS NOT NULL",
        [bot],
        |r| {
            Ok(Installed {
                license: r.get(0)?,
                version: r.get(1)?,
                files: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                project: r.get(3)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "不是市场的 Bot".into()))
}
/// What an update would do. The bot's memory is the owner's by now, so it's never in here.
fn changes(project: &FsPath, before: &[String], package: &Package) -> Value {
    let (mut added, mut changed) = (Vec::new(), Vec::new());
    for (path, text) in &package.files {
        if path == package::MEMORY {
            continue;
        }
        match crate::attachments::read_text_no_follow(&project.join(path), 5 * 1024 * 1024) {
            Some(current) if current == *text => {}
            Some(_) => changed.push(path.clone()),
            None => added.push(path.clone()),
        }
    }
    let removed: Vec<_> = before
        .iter()
        .filter(|path| *path != package::MEMORY && !package.files.contains_key(*path))
        .collect();
    json!({"added":added,"changed":changed,"removed":removed,"requests":package.requests})
}
async fn newest(a: &App, bot: &str) -> Result<(Installed, Value, Package), ApiError> {
    let found = installed(&a.db.lock().unwrap(), bot)?;
    let token = token(a)?;
    let Json(reply) = call(
        reqwest::Method::GET,
        &format!("/v1/licenses/{}/package", query(&found.license)),
        Some(&token),
        None,
    )
    .await?;
    let package = verified(a, &reply)?;
    Ok((found, reply, package))
}
pub async fn update_preview(State(a): State<App>, Path(bot): Path<String>) -> ApiResult {
    let (found, reply, package) = newest(&a, &bot).await?;
    let mut changes = changes(FsPath::new(&found.project), &found.files, &package);
    changes["current"] = json!(found.version == reply["version"].as_str().unwrap_or(""));
    Ok(Json(changes))
}
pub async fn update(State(a): State<App>, Path(bot): Path<String>) -> ApiResult {
    let (_, reply, package) = newest(&a, &bot).await?;
    apply_update(&a, &bot, reply["version"].as_str().unwrap_or(""), &package)
}
fn apply_update(a: &App, bot: &str, version: &str, package: &Package) -> ApiResult {
    let c = a.db.lock().unwrap();
    let found = installed(&c, bot)?;
    if let Some(reason) = task_context::change_blocker(a, &c, bot)? {
        return Err(conflict(reason));
    }
    // Keep this guard until the files are ready, so a new run cannot start halfway through.
    // New instructions lose Full before any write, including an update that later fails.
    c.execute(
        "UPDATE bot_metadata SET access='workspace' WHERE bot_id=?1
            AND (access='full' OR (?2 AND access=?3))",
        params![bot, cfg!(windows), bot_config::WINDOWS_CONFIRMED_FULL],
    )?;
    let project = FsPath::new(&found.project);
    let mut files = package.files.clone();
    files.remove(package::MEMORY);
    // write_files checks the skills directory before any old files can be removed through it.
    package::write_files(project, &files).map_err(bad)?;
    for path in &found.files {
        if path != package::MEMORY && !package.files.contains_key(path) {
            remove(&project.join(path)).map_err(|_| bad("更新文件失败"))?;
        }
    }
    c.execute(
        "UPDATE market_bots SET version=?2,files=?3 WHERE bot_id=?1",
        params![bot, version, file_list(package)],
    )?;
    Ok(Json(json!({"updated":true})))
}
pub async fn set_network(
    State(a): State<App>,
    Path(bot): Path<String>,
    Json(change): Json<Network>,
) -> ApiResult {
    let changed = a.db.lock().unwrap().execute(
        "UPDATE market_bots SET network=?2 WHERE bot_id=?1",
        params![bot, change.network],
    )?;
    if changed == 0 {
        return Err(ApiError(StatusCode::NOT_FOUND, "不是市场的 Bot".into()));
    }
    Ok(Json(json!({"network":change.network})))
}
/// Taken down by the market, kept going by its owner: the owner has been told and decided.
pub async fn resume(State(a): State<App>, Path(bot): Path<String>) -> ApiResult {
    a.db.lock().unwrap().execute(
        "UPDATE market_bots SET paused=0,resumed=1 WHERE bot_id=?1",
        [bot],
    )?;
    Ok(Json(json!({"paused":false})))
}
pub fn spawn_watcher(a: App) {
    tokio::spawn(async move {
        loop {
            if let Ok(Json(reply)) = call(reqwest::Method::GET, "/v1/blocked", None, None).await {
                let c = a.db();
                for id in reply["blocked"].as_array().into_iter().flatten() {
                    let _ = c.execute(
                        "UPDATE market_bots SET paused=1 WHERE listing_id=?1 AND resumed=0",
                        [id.as_str()],
                    );
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(BLOCK_CHECK_SECONDS)).await;
        }
    });
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
