//! Primary-owned workbench settings. Device navigation and credentials never enter this record.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::HashSet;

const KEY: &str = "desktop_workbench_preferences";
#[cfg(any(unix, test))]
const TEAM_REPOSITORIES_KEY: &str = "desktop_team_project_update_repos";
const LIMIT: usize = 32 * 1024;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/desktop/preferences", get(read).patch(patch))
        .layer(DefaultBodyLimit::max(LIMIT))
}

fn choice(value: &Value, choices: &[&str]) -> bool {
    value.as_str().is_some_and(|text| choices.contains(&text))
}

fn number(value: &Value, low: f64, high: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|n| n.is_finite() && (low..=high).contains(&n))
}

fn id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn color(value: &Value) -> bool {
    value.as_str().is_some_and(crate::bot_config::hex_color)
}

fn ids(value: &Value, limit: usize) -> bool {
    let Some(values) = value.as_array().filter(|values| values.len() <= limit) else {
        return false;
    };
    let mut seen = HashSet::new();
    values.iter().all(|value| {
        value
            .as_str()
            .is_some_and(|text| id(text) && seen.insert(text))
    })
}

pub fn repository_selection(value: &Value) -> bool {
    let Some(repos) = value
        .as_array()
        .filter(|repos| repos.len() <= crate::project_updates::MAX_PROJECTS)
    else {
        return false;
    };
    let mut seen = HashSet::new();
    repos.iter().all(|repo| {
        repo.as_str().is_some_and(|repo| {
            crate::bot_config::valid_repo(repo) && seen.insert(repo.to_ascii_lowercase())
        })
    })
}

/// The themes everyone has. A redeem code gives wisteria; which account has it is the picker's
/// to ask, so it is stored like the others.
pub fn free_theme(value: &Value) -> bool {
    choice(
        value,
        &[
            "teal", "ocean", "indigo", "mulberry", "sakura", "coral", "amber", "olive", "pine",
            "graphite",
        ],
    )
}

fn valid(key: &str, value: &Value) -> bool {
    match key {
        "theme" => choice(value, &["dark", "light"]),
        "themeMode" => choice(value, &["system", "dark", "light"]),
        "language" => value
            .as_str()
            .is_some_and(|code| settings::LANGUAGES.iter().any(|(known, _)| *known == code)),
        "developerMode" | "notify" => choice(value, &["on", "off"]),
        "send" => choice(value, &["enter", "mod"]),
        "avatarsOwner" | "avatarsBot" | "notificationPreview" => value.is_boolean(),
        "glassMode" => choice(value, &["flow", "solid", "clay"]),
        // The colours chosen one by one before themes: apps not yet updated still send them.
        "flowPalette" => choice(
            value,
            &[
                "auto", "teal", "mulberry", "olive", "ocean", "theme", "custom",
            ],
        ),
        "glassColors" => value
            .as_array()
            .is_some_and(|colors| colors.len() <= 2 && colors.iter().all(color)),
        "glassSolid" => color(value),
        "glassClay" => choice(value, &["sky", "sakura", "mint", "milk", "wisteria"]),
        "colourTheme" => color(value) || value == "wisteria" || free_theme(value),
        "glassTint" => number(value, 0.0, 100.0),
        "fontSize" => number(value, 12.0, 18.0),
        "uiSize" => number(value, 80.0, 130.0),
        "composerHeight" => value.is_null() || number(value, 34.0, 4000.0),
        "islandOrder" => ids(value, 160),
        "dockColumns" => {
            let Some(columns) = value.as_array().filter(|columns| columns.len() <= 2) else {
                return false;
            };
            let mut all = Vec::new();
            for column in columns {
                let Some(column) = column.as_array().filter(|column| !column.is_empty()) else {
                    return false;
                };
                all.extend(column.iter().cloned());
            }
            ids(&Value::Array(all), 25)
        }
        "dockPanel" => value.as_object().is_some_and(|panel| {
            let side = |key: &&str| number(&value[*key], 0.0, 1_000_000.0);
            panel.len() == 4
                && ["left", "right", "top"].iter().all(side)
                // Apps from 1.0.13 to 1.0.22 name the gap below the panel `bottomGap`.
                && ["bottom", "bottomGap"].iter().any(side)
                && value["right"].as_f64() > value["left"].as_f64()
        }),
        "dockSecondWidth" => value.is_null() || number(value, 230.0, 440.0),
        "dockHeights" => value.as_object().is_some_and(|heights| {
            heights.len() <= 26
                && heights
                    .iter()
                    .all(|(key, height)| id(key) && number(height, 120.0, 1_000_000.0))
        }),
        "projectUpdateRepos" => repository_selection(value),
        "projectUpdateCount" => {
            value.is_null()
                || value
                    .as_u64()
                    .is_some_and(|count| (1..=100).contains(&count))
        }
        _ => false,
    }
}

fn validate(value: &Value) -> Result<(), ApiError> {
    let object = value
        .as_object()
        .ok_or_else(|| bad("工作台偏好必须是对象"))?;
    if object.len() > 25
        || serde_json::to_vec(value)
            .map_err(|_| bad("工作台偏好无效"))?
            .len()
            > LIMIT
    {
        return Err(bad("工作台偏好太大"));
    }
    if !object.iter().all(|(key, value)| valid(key, value)) {
        return Err(bad("未知或无效的工作台偏好"));
    }
    Ok(())
}

fn stored(db: &Connection) -> Result<Value, ApiError> {
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [KEY],
            |row| row.get(0),
        )
        .optional()?;
    let mut value: Value = match raw {
        Some(raw) => serde_json::from_str(&raw).map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "保存的工作台偏好无效".into(),
            )
        })?,
        None => json!({}),
    };
    // The transparent sidebar is gone; older apps saved its switch here. The next save drops it.
    if let Some(saved) = value.as_object_mut() {
        saved.remove("clearSidebar");
    }
    if value.get("language").is_some() {
        return Err(ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "保存的工作台偏好无效".into(),
        ));
    }
    validate(&value).map_err(|_| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "保存的工作台偏好无效".into(),
        )
    })?;
    Ok(value)
}

/// Seed the shared widget once from its owner's previous team widget preferences.
#[cfg(unix)]
pub fn previous_team_widget(db: &Connection) -> Result<(Vec<String>, Option<usize>), ApiError> {
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM app_settings WHERE key=?1",
            [TEAM_REPOSITORIES_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let repos = match raw {
        Some(raw) => serde_json::from_str::<Value>(&raw)
            .ok()
            .filter(repository_selection)
            .and_then(|repos| serde_json::from_value(repos).ok())
            .ok_or_else(|| {
                ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "保存的工作台偏好无效".into(),
                )
            })?,
        None => Vec::new(),
    };
    let count = db
        .query_row(
            "SELECT json_extract(value,'$.projectUpdateCount') FROM app_settings WHERE key=?1",
            [KEY],
            |row| row.get::<_, Option<u8>>(0),
        )
        .optional()?
        .flatten();
    Ok((repos, count.map(usize::from)))
}

fn snapshot(db: &Connection) -> ApiResult {
    let mut preferences = stored(db)?;
    // This is the existing Bot-language setting, not a second copy in our JSON.
    preferences["language"] = json!(settings::language(db).map_or("zh", |(code, _)| code));
    // Older clients reject the entire record if it contains an unknown key. Keep the newer
    // choices beside their preferences and advertise support even on the first read.
    let mut beside = |key: &str, unset: &str| {
        let saved = preferences.as_object_mut().unwrap().remove(key);
        saved.unwrap_or(json!(unset))
    };
    let palette = beside("flowPalette", "auto");
    let theme = beside("colourTheme", "teal");
    Ok(Json(
        json!({"preferences": preferences, "flowPalette": palette, "colourTheme": theme}),
    ))
}

pub async fn read(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    let header_lang = headers
        .get("x-genmubot-language")
        .and_then(|value| value.to_str().ok())
        .filter(|code| settings::LANGUAGES.iter().any(|(known, _)| known == code));
    {
        let db = a.read_db();
        if settings::language(&db).is_some() || header_lang.is_none() {
            return snapshot(&db);
        }
    }
    // Nothing picked yet: the language the asking app shows (its system's) becomes the pick,
    // so the workbench, the bots and the widgets agree. A stored pick is never replaced here.
    let db = a.db.lock().unwrap();
    if settings::language(&db).is_none() {
        if let Some(code) = header_lang {
            settings::set_language(&db, code)?;
            a.sync.bump_prefs();
        }
    }
    snapshot(&db)
}

pub async fn patch(State(a): State<App>, Json(changes): Json<Value>) -> ApiResult {
    validate(&changes)?;
    let mut db = a.db.lock().unwrap();
    let transaction = db.transaction()?;
    let mut preferences = stored(&transaction)?;
    let prev_developer = preferences.get("developerMode").cloned();
    let mut changes = changes.as_object().unwrap().clone();
    // Kept by the name that every release reads, since an older primary may take over this data.
    // Under it 72 means the room of the former bar, so that gap is kept a hair smaller.
    if let Some(panel) = changes.get_mut("dockPanel").and_then(Value::as_object_mut) {
        if let Some(gap) = panel.remove("bottomGap") {
            let gap = if gap == 72.0 { json!(71.99) } else { gap };
            panel.insert("bottom".into(), gap);
        }
    }
    let touched_dev = changes.contains_key("developerMode");
    if let Some(language) = changes.remove("language") {
        settings::set_language(&transaction, language.as_str().unwrap())?;
    }
    let changed_json = !changes.is_empty();
    preferences.as_object_mut().unwrap().extend(changes);
    validate(&preferences)?;
    if changed_json {
        settings::set(&transaction, KEY, &preferences.to_string())?;
    }
    let reply = snapshot(&transaction)?;
    transaction.commit()?;
    if a.hooks.telemetry().enabled(&a)
        && touched_dev
        && preferences.get("developerMode") != prev_developer.as_ref()
    {
        a.hooks.telemetry().update_user(
            &a,
            "user_set",
            json!({"developer_mode": preferences["developerMode"] == "on"}),
        );
    }
    drop(db);
    a.sync.bump_prefs();
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> App {
        let db = Connection::open_in_memory().unwrap();
        init_db(&db).unwrap();
        app(db)
    }

    #[tokio::test]
    async fn first_read_does_not_store_client_defaults_and_patches_merge_other_clients_values() {
        let a = fixture();
        assert_eq!(
            read(State(a.clone()), HeaderMap::new()).await.unwrap().0,
            json!({"colourTheme":"teal","flowPalette":"auto","preferences":{"language":"zh"}})
        );
        assert_eq!(
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM app_settings WHERE key IN (?1,?2,'language')",
                    [KEY, TEAM_REPOSITORIES_KEY],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        let _ = patch(
            State(a.clone()),
            Json(json!({"themeMode":"dark","notify":"on"})),
        )
        .await
        .unwrap();
        let changed = patch(State(a.clone()), Json(json!({"language":"ja"})))
            .await
            .unwrap()
            .0;
        assert_eq!(
            changed,
            json!({
                "colourTheme":"teal","flowPalette":"auto","preferences":{"themeMode":"dark","notify":"on","language":"ja"}
            })
        );
        {
            let db = a.db.lock().unwrap();
            assert_eq!(settings::language(&db).unwrap().0, "ja");
            assert!(stored(&db).unwrap().get("language").is_none());
        }
        assert_eq!(read(State(a), HeaderMap::new()).await.unwrap().0, changed);
    }

    #[tokio::test]
    async fn glass_only_and_button_only_patches_preserve_each_other() {
        let a = fixture();
        let mut glass = Value::Null;
        for id in ["theme", "teal", "mulberry", "olive", "ocean"] {
            let buttons = patch(State(a.clone()), Json(json!({"flowPalette":id})))
                .await
                .unwrap()
                .0;
            assert_eq!(buttons["flowPalette"], id);
            assert!(buttons["preferences"].get("flowPalette").is_none());
            assert_eq!(buttons["preferences"]["glassColors"], glass);
            for colours in [json!(["#609090"]), json!([]), json!(["#abcd01", "#234567"])] {
                let reply = patch(State(a.clone()), Json(json!({"glassColors":colours})))
                    .await
                    .unwrap()
                    .0;
                assert_eq!(reply["flowPalette"], id);
                assert_eq!(reply["preferences"]["glassColors"], colours);
                glass = colours;
            }
        }
        assert!(
            patch(State(a.clone()), Json(json!({"flowPalette":"invalid"})))
                .await
                .is_err()
        );
        for id in ["ocean", "graphite", "wisteria", "#7a26d9"] {
            let reply = patch(State(a.clone()), Json(json!({"colourTheme":id})))
                .await
                .unwrap()
                .0;
            assert_eq!(reply["colourTheme"], id);
            assert!(reply["preferences"].get("colourTheme").is_none());
        }
        for id in ["lavender", "#7a26", "red;x"] {
            let refused = patch(State(a.clone()), Json(json!({"colourTheme":id}))).await;
            assert!(refused.is_err(), "{id}");
        }
        let saved = read(State(a), HeaderMap::new()).await.unwrap().0;
        assert_eq!(saved["colourTheme"], "#7a26d9");
        assert_eq!(saved["flowPalette"], "ocean");
        assert_eq!(saved["preferences"]["glassColors"], glass);
    }

    #[tokio::test]
    async fn invalid_unknown_secret_and_navigation_fields_do_not_change_saved_preferences() {
        let a = fixture();
        let _ = patch(State(a.clone()), Json(json!({"fontSize":16})))
            .await
            .unwrap();
        for changes in [
            json!({"credentials":{"api_key":"never-save"}}),
            json!({"token":"never-save"}),
            json!({"code":"never-save"}),
            json!({"drafts":{"bot":"message"}}),
            json!({"pending":{}}),
            json!({"mailDrafts":{}}),
            json!({"selected":"bot"}),
            json!({"language":"invalid"}),
            json!({"fontSize":24}),
            json!({"uiSize":10000}),
            json!({"glassSolid":"red;position:fixed"}),
            json!({"dockColumns":[["same"],["same"]]}),
            json!({"dockPanel":{"left":10,"right":286,"top":10,"bottom":72,"token":"no"}}),
            json!({"projectUpdateRepos":["owner/repo","OWNER/REPO"]}),
            json!({"teamProjectUpdateRepos":["team/repo"]}),
            json!({"projectUpdateCount":0}),
            json!({"projectUpdateCount":101}),
            json!({"projectUpdateCount":10.5}),
        ] {
            assert_eq!(
                patch(State(a.clone()), Json(changes)).await.unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
            assert_eq!(
                read(State(a.clone()), HeaderMap::new()).await.unwrap().0,
                json!({"colourTheme":"teal","flowPalette":"auto","preferences":{"language":"zh","fontSize":16}})
            );
        }
    }

    #[tokio::test]
    async fn composer_height_is_primary_owned_bounded_and_can_reset_to_the_default() {
        let a = fixture();
        for height in [json!(34), json!(240.5), json!(4000), json!(null)] {
            let response = patch(State(a.clone()), Json(json!({"composerHeight":height})))
                .await
                .unwrap()
                .0;
            assert_eq!(response["preferences"]["composerHeight"], height);
            assert_eq!(
                read(State(a.clone()), HeaderMap::new()).await.unwrap().0,
                response
            );
        }
        for height in [
            json!(33.9),
            json!(4000.1),
            json!(-1),
            json!("240"),
            json!({}),
        ] {
            assert_eq!(
                patch(State(a.clone()), Json(json!({"composerHeight":height})))
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::BAD_REQUEST
            );
            assert!(
                read(State(a.clone()), HeaderMap::new()).await.unwrap().0["preferences"]
                    ["composerHeight"]
                    .is_null()
            );
        }
    }

    #[test]
    fn all_current_workbench_settings_are_bounded_and_accepted_without_navigation() {
        let preferences = json!({
            "theme":"light","themeMode":"system","language":"zh","developerMode":"off","send":"mod",
            "avatarsOwner":true,"avatarsBot":false,"glassMode":"flow","flowPalette":"olive","glassColors":["#aabbcc","#123456"],
            "glassSolid":"#ffffff","glassClay":"sakura","glassTint":30,
            "fontSize":14,"uiSize":100,"composerHeight":240,"notify":"on","notificationPreview":true,
            "islandOrder":["bots","market","a-b"],"dockColumns":[["bots"],["a-b"]],
            "dockPanel":{"left":10,"right":286,"top":10,"bottom":72},"dockSecondWidth":null,
            "dockHeights":{"bots":320},"projectUpdateRepos":["owner/repo"],"projectUpdateCount":30
        });
        validate(&preferences).unwrap();
        assert_eq!(preferences.as_object().unwrap().len(), 25);
        validate(&json!({"projectUpdateCount":null})).unwrap();
        assert!(validate(&json!({"clearSidebar":false})).is_err());
        // A hue a redeem code gave is kept like the four everyone has; one nobody drew is not.
        validate(&json!({"glassClay":"wisteria"})).unwrap();
        assert!(validate(&json!({"glassClay":"lavender"})).is_err());
        assert!(validate(&json!({"islandOrder":["x".repeat(LIMIT)]})).is_err());
        let order = |count| (0..count).map(|n| format!("reply-{n}")).collect::<Vec<_>>();
        validate(&json!({"islandOrder":order(160)})).unwrap();
        assert!(validate(&json!({"islandOrder":order(161)})).is_err());
        assert!(repository_selection(&json!([
            "o/r1", "o/r2", "o/r3", "o/r4", "o/r5", "o/r6", "o/r7", "o/r8"
        ])));
        assert!(!repository_selection(&json!([
            "o/r1", "o/r2", "o/r3", "o/r4", "o/r5", "o/r6", "o/r7", "o/r8", "o/r9"
        ])));
    }

    #[tokio::test]
    async fn a_docked_panel_gives_the_gap_below_it_once_by_either_name() {
        let panel = |name: &str, gap: f64| json!({"left":10,"right":286,"top":10,name:gap});
        for (name, gap, kept) in [
            ("bottom", 72.0, 72.0),
            ("bottomGap", 40.0, 40.0),
            ("bottomGap", 72.0, 71.99),
        ] {
            let sent = json!({"dockPanel":panel(name, gap)});
            let reply = patch(State(fixture()), Json(sent)).await.unwrap().0;
            assert_eq!(reply["preferences"]["dockPanel"], panel("bottom", kept));
        }
        for panel in [
            json!({"left":10,"right":286,"top":10}),
            json!({"left":10,"right":286,"top":10,"bottomGap":-1}),
            json!({"left":10,"right":286,"bottom":10,"bottomGap":10}),
            json!({"left":10,"right":286,"top":10,"bottom":10,"bottomGap":10}),
        ] {
            assert!(validate(&json!({"dockPanel":panel})).is_err(), "{panel}");
        }
    }

    /// The app's own test sends exactly this file, so neither side can rename a setting or change
    /// its values alone.
    #[tokio::test]
    async fn every_setting_the_app_sends_is_accepted_and_returned() {
        let mut sent: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/workbench-preferences.json"
        ))
        .unwrap();
        let reply = patch(State(fixture()), Json(sent.clone())).await.unwrap().0;
        let theme = sent.as_object_mut().unwrap().remove("colourTheme");
        assert_eq!(
            reply,
            json!({"preferences":sent,"flowPalette":"auto","colourTheme":theme})
        );
    }

    #[tokio::test]
    async fn an_old_transparent_sidebar_switch_is_dropped_not_refused() {
        let a = fixture();
        settings::set(
            &a.db.lock().unwrap(),
            KEY,
            r#"{"clearSidebar":true,"notify":"off"}"#,
        )
        .unwrap();
        let shown = read(State(a.clone()), HeaderMap::new()).await.unwrap().0;
        assert_eq!(shown["preferences"]["notify"], "off");
        assert!(shown["preferences"].get("clearSidebar").is_none());
        let _ = patch(State(a.clone()), Json(json!({"send":"mod"})))
            .await
            .unwrap();
        let saved: String =
            a.db.lock()
                .unwrap()
                .query_row("SELECT value FROM app_settings WHERE key=?1", [KEY], |r| {
                    r.get(0)
                })
                .unwrap();
        assert!(!saved.contains("clearSidebar"), "{saved}");
    }

    #[tokio::test]
    async fn malformed_stored_record_is_reported_instead_of_overwritten() {
        let a = fixture();
        {
            let db = a.db.lock().unwrap();
            settings::set(&db, KEY, "{broken").unwrap();
        }
        assert_eq!(
            read(State(a.clone()), HeaderMap::new())
                .await
                .unwrap_err()
                .0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert!(patch(State(a.clone()), Json(json!({"notify":"off"})))
            .await
            .is_err());
        let db = a.db.lock().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT value FROM app_settings WHERE key=?1",
                [KEY],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "{broken"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn separate_clients_patch_distinct_keys_without_losing_either_change() {
        let a = fixture();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let one = {
            let (a, barrier) = (a.clone(), barrier.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                let _ = patch(State(a), Json(json!({"notify":"on"}))).await.unwrap();
            })
        };
        let two = {
            let a = a.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                let _ = patch(State(a), Json(json!({"fontSize":16}))).await.unwrap();
            })
        };
        one.await.unwrap();
        two.await.unwrap();
        assert_eq!(
            read(State(a), HeaderMap::new()).await.unwrap().0,
            json!({
                "colourTheme":"teal","flowPalette":"auto","preferences":{"language":"zh","notify":"on","fontSize":16}
            })
        );
    }

    #[tokio::test]
    async fn an_unset_language_follows_the_asking_app_and_a_stored_one_stays() {
        let a = fixture();
        let asking = |code: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-genmubot-language", code.parse().unwrap());
            read(State(a.clone()), headers)
        };
        // An unknown language keeps today's answer and stores nothing.
        assert_eq!(
            asking("sv").await.unwrap().0["preferences"]["language"],
            "zh"
        );
        assert!(settings::language(&a.db.lock().unwrap()).is_none());
        assert_eq!(
            asking("en").await.unwrap().0["preferences"]["language"],
            "en"
        );
        assert_eq!(settings::language(&a.db.lock().unwrap()).unwrap().0, "en");
        assert_eq!(
            asking("ja").await.unwrap().0["preferences"]["language"],
            "en"
        );
        assert_eq!(settings::language(&a.db.lock().unwrap()).unwrap().0, "en");
    }

    #[tokio::test]
    async fn language_and_json_patch_roll_back_together_if_storage_rejects_the_write() {
        let a = fixture();
        {
            let db = a.db.lock().unwrap();
            settings::set(&db, "language", "en").unwrap();
            db.execute_batch("CREATE TRIGGER reject_workbench_preferences BEFORE INSERT ON app_settings WHEN NEW.key='desktop_workbench_preferences' BEGIN SELECT RAISE(ABORT,'fixture rejected preference write'); END;").unwrap();
        }
        assert!(patch(
            State(a.clone()),
            Json(json!({"language":"ja","notify":"on"}))
        )
        .await
        .is_err());
        assert_eq!(
            read(State(a), HeaderMap::new()).await.unwrap().0,
            json!({"colourTheme":"teal","flowPalette":"auto","preferences":{"language":"en"}})
        );
    }
}
