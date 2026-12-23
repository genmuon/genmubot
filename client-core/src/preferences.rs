//! One workbench's temporary device navigation and the last look this device drew.
//! Navigation is scoped to the signed-in account and the workbench it opened.
//! The look is used before the workbench answers, including the startup update gate.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};

const NAVIGATION_KEYS: &[&str] = &[
    "selected",
    "selectionCleared",
    "threadOf",
    "modelHistory",
    "foldedGroups",
    "dockLayouts",
    "chatSide",
    "shelfPreferences",
    "desktopWidgets",
    "replyCards",
    "usageNarrow",
    "selectionBar",
    "drafts",
    "pending",
    "mailDrafts",
    "mailCache",
];

/// The appearance a screen needs before the primary answers, where this device saves
/// downloads (a path of its own, never the primary's), which owner-bar keys this device pins,
/// and which quotas it hides from the side usage bar.
const LOOK_KEYS: &[&str] = &[
    "downloadFolder",
    "ownerBar",
    "usageEdgeHidden",
    "theme",
    "themeMode",
    "glassMode",
    "colourTheme",
    "glassTint",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreferenceScope {
    pub owner: String,
    /// The personal primary ID or the team workbench ID.
    pub primary: String,
}

impl PreferenceScope {
    fn valid(&self) -> bool {
        [&self.owner, &self.primary].iter().all(|part| {
            !part.is_empty() && part.len() <= 200 && !part.chars().any(char::is_control)
        })
    }

    fn value(&self) -> Value {
        serde_json::json!({"owner":self.owner,"primary":self.primary})
    }
}

/// Stable across streaming appends and process restarts. Only this opaque key appears in
/// desktop layout IDs; the actual values live in the scoped device preferences.
pub fn reply_card_id(chat: &str, message: &str, ordinal: usize) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update((chat.len() as u64).to_le_bytes());
    hash.update(chat);
    hash.update(message);
    hash.update((ordinal as u64).to_le_bytes());
    let digest = format!("{:x}", hash.finalize());
    format!("reply-{}", &digest[..32])
}

pub fn navigation_preferences(snapshot: &Value) -> Value {
    Value::Object(
        snapshot
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, _)| NAVIGATION_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

fn look_preferences(snapshot: &Value) -> Value {
    Value::Object(
        snapshot
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, _)| LOOK_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

fn valid_look(value: &Value) -> bool {
    value.as_object().is_some_and(|values| {
        values.keys().all(|key| LOOK_KEYS.contains(&key.as_str()))
            && serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= 4 * 1024)
    })
}

fn valid_navigation(value: &Value) -> bool {
    value.as_object().is_some_and(|values| {
        values
            .keys()
            .all(|key| NAVIGATION_KEYS.contains(&key.as_str()))
            && serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= 2 * 1024 * 1024)
    })
}

#[derive(Clone, Default)]
pub struct Preferences {
    values: Map<String, Value>,
    path: Option<PathBuf>,
}

impl Preferences {
    /// `None` is an in-memory profile (headless scenes). A missing file is a new profile;
    /// unreadable or malformed existing data is an error and is never silently overwritten.
    pub fn load(home: Option<&Path>) -> io::Result<Self> {
        Self::read(home.map(|h| h.join(".genmubot/app/desktop.json")))
    }

    /// Read the current on-disk navigation and appearance snapshot.
    pub fn reload(&mut self) -> io::Result<()> {
        if self.path.is_some() {
            *self = Self::read(self.path.clone())?;
        }
        Ok(())
    }

    fn read(path: Option<PathBuf>) -> io::Result<Self> {
        let mut values = if let Some(path) = &path {
            match fs::read(path) {
                Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                    .map_err(io::Error::other)?
                    .as_object()
                    .cloned()
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "Expected a preference object")
                    })?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
                Err(error) => return Err(error),
            }
        } else {
            Map::new()
        };
        // Legacy desktop.json kept `ownerBar` inside `navigation` (per-workbench), which caused
        // bottom-bar shortcuts like Market to reset on workbench switches and flicker on cold
        // start.
        // Migrate it into device-wide `look` before `valid_navigation` validates the remaining keys.
        let migrated_owner_bar = values
            .get_mut("navigation")
            .and_then(Value::as_object_mut)
            .and_then(|navigation| navigation.remove("ownerBar"));
        if let Some(owner_bar) = migrated_owner_bar {
            if owner_bar.as_array().is_some_and(|items| {
                items.len() <= 20
                    && items
                        .iter()
                        .all(|item| item.as_str().is_some_and(|s| s.len() <= 64))
            }) {
                let look = values
                    .entry("look".to_owned())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(look) = look.as_object_mut() {
                    look.entry("ownerBar".to_owned()).or_insert(owner_bar);
                }
            }
        }
        // No legacy flat bundle is a source for primary settings or unscoped drafts.
        values.retain(|key, value| match key.as_str() {
            "workbenchScoped" => value.as_bool() == Some(true),
            "navigationScope" => value.as_object().is_some_and(|scope| {
                scope.len() == 2
                    && scope.get("owner").is_some_and(Value::is_string)
                    && scope.get("primary").is_some_and(Value::is_string)
            }),
            "navigation" => {
                // Kept while the usage sheet was narrow by default; it would void the rest.
                if let Some(navigation) = value.as_object_mut() {
                    navigation.remove("usageWide");
                }
                valid_navigation(value)
            }
            "look" => {
                // The colour settings one theme replaced; they would void the rest.
                if let Some(look) = value.as_object_mut() {
                    for key in ["flowPalette", "glassColors", "glassSolid", "glassClay"] {
                        look.remove(key);
                    }
                }
                valid_look(value)
            }
            _ => false,
        });
        Ok(Self { values, path })
    }

    /// Scope mismatch returns no navigation or drafts; there is no multi-account registry.
    pub fn navigation(&self, scope: &PreferenceScope) -> Value {
        if !scope.valid() || self.values.get("navigationScope") != Some(&scope.value()) {
            return Value::Object(Map::new());
        }
        self.values
            .get("navigation")
            .filter(|value| valid_navigation(value))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()))
    }

    /// The look last saved on this device, whoever's primary it came from; empty when none.
    pub fn look(&self) -> Value {
        self.values
            .get("look")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()))
    }

    /// An older primary cannot store a theme. Only reuse the local choice for its own workbench.
    pub fn local_colour_theme(&self, scope: &PreferenceScope) -> Option<&str> {
        if !scope.valid() || self.values.get("navigationScope") != Some(&scope.value()) {
            return None;
        }
        self.values.get("look")?.get("colourTheme")?.as_str()
    }

    /// Save a whole UI snapshot: its navigation for `scope`, and its look for this device.
    pub fn save_snapshot(&mut self, scope: &PreferenceScope, snapshot: &Value) -> io::Result<()> {
        let mut look = look_preferences(snapshot);
        if !valid_look(&look) || look.as_object().is_none_or(Map::is_empty) {
            look = self.look();
            if self.values.get("navigationScope") != Some(&scope.value()) {
                look.as_object_mut().map(|o| o.remove("colourTheme"));
            }
        }
        self.write(scope, &navigation_preferences(snapshot), look)
    }

    fn write(
        &mut self,
        scope: &PreferenceScope,
        navigation: &Value,
        look: Value,
    ) -> io::Result<()> {
        if !scope.valid() || !valid_navigation(navigation) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid scoped device navigation",
            ));
        }
        let next = Map::from_iter([
            ("workbenchScoped".into(), Value::Bool(true)),
            ("navigationScope".into(), scope.value()),
            ("navigation".into(), navigation.clone()),
            ("look".into(), look),
        ]);
        self.persist(next)
    }

    /// A failed write keeps both the prior memory and prior file intact.
    fn persist(&mut self, next: Map<String, Value>) -> io::Result<()> {
        if let Some(path) = &self.path {
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("Missing preference directory"))?;
            fs::create_dir_all(parent)?;
            if !self.values.contains_key("workbenchScoped")
                && self.values.contains_key("navigation")
                && self.values.get("navigationScope").is_some_and(|previous| {
                    previous != &next["navigationScope"]
                        && previous["primary"]
                            .as_str()
                            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                })
            {
                // The old format used server IDs for personal and team navigation.
                // A team server ID does not identify the workbench that was open.
                archive_navigation(path, parent)?;
            }
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(&mut file, &next).map_err(io::Error::other)?;
            file.as_file().sync_all()?;
            file.persist(path).map_err(|error| error.error)?;
        }
        self.values = next;
        Ok(())
    }
}

/// Preserve the live snapshot byte for byte before replacing it.
fn archive_navigation(path: &Path, parent: &Path) -> io::Result<()> {
    let original = fs::read(path)?;
    let mut last = 0;
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        let number = match name.to_str() {
            Some("desktop-before-workbench.json") => Some(1),
            Some(name) => name
                .strip_prefix("desktop-before-workbench-")
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|number| number.parse::<u64>().ok())
                .filter(|number| *number > 1),
            None => None,
        };
        let Some(number) = number else { continue };
        if !entry.file_type()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Expected a regular navigation archive file",
            ));
        }
        if fs::read(entry.path())? == original {
            return Ok(());
        }
        last = last.max(number);
    }

    let name = if last == 0 {
        "desktop-before-workbench.json".to_owned()
    } else {
        let number = last
            .checked_add(1)
            .ok_or_else(|| io::Error::other("No further navigation archive names"))?;
        format!("desktop-before-workbench-{number}.json")
    };
    let mut saved = tempfile::NamedTempFile::new_in(parent)?;
    saved.write_all(&original)?;
    saved.as_file().sync_all()?;
    saved
        .persist_noclobber(parent.join(name))
        .map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_is_bound_to_one_owner_and_primary_and_replaces_the_previous_scope() {
        let home = tempfile::tempdir().unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        let a = PreferenceScope {
            owner: "owner-a".into(),
            primary: "1286a2cf-8f19-4821-849f-7090d067898a".into(),
        };
        let b = PreferenceScope {
            owner: "owner-b".into(),
            primary: a.primary.clone(),
        };
        let other_host = PreferenceScope {
            owner: "owner-a".into(),
            primary: "mac-b".into(),
        };
        profile
            .save_snapshot(
                &a,
                &serde_json::json!({"modelHistory":[{"model":"version-a"}],"shelfPreferences":{"combinations":{"bot":["inbox","notion"]}},"drafts":{"bot":"private-a"},"selected":"bot","selectionBar":["copy","bot:b"],"desktopWidgets":{"timer":{"frame":null}},"dockLayouts":{"writing":{"columns":[["bots"]]}},"replyCards":{"edits":[["reply-1",{"read":true}]],"pins":[{"source":"private reply"}]}}),
            )
            .unwrap();
        let loaded = Preferences::load(Some(home.path())).unwrap();
        assert_eq!(loaded.navigation(&a)["drafts"]["bot"], "private-a");
        assert_eq!(
            loaded.navigation(&a)["shelfPreferences"]["combinations"]["bot"],
            serde_json::json!(["inbox", "notion"])
        );
        for scope in [&b, &other_host] {
            assert!(loaded.navigation(scope).get("shelfPreferences").is_none());
        }
        assert_eq!(
            loaded.navigation(&a)["modelHistory"][0]["model"],
            "version-a"
        );
        assert!(crate::workbench_preferences(&loaded.navigation(&a))
            .get("modelHistory")
            .is_none());
        assert_eq!(
            loaded.navigation(&a)["selectionBar"],
            serde_json::json!(["copy", "bot:b"])
        );
        assert_eq!(
            loaded.navigation(&a)["dockLayouts"]["writing"]["columns"][0][0],
            "bots"
        );
        assert!(loaded.navigation(&a)["desktopWidgets"]["timer"].is_object());
        assert_eq!(
            loaded.navigation(&a)["replyCards"]["edits"][0][1]["read"],
            true
        );
        assert_eq!(
            loaded.navigation(&a)["replyCards"]["pins"][0]["source"],
            "private reply"
        );
        assert!(crate::workbench_preferences(&loaded.navigation(&a))
            .get("replyCards")
            .is_none());
        assert!(crate::workbench_preferences(&loaded.navigation(&a))
            .get("desktopWidgets")
            .is_none());
        assert_eq!(loaded.navigation(&b), serde_json::json!({}));
        assert_eq!(loaded.navigation(&other_host), serde_json::json!({}));
        let mut profile = loaded;
        profile
            .save_snapshot(&b, &serde_json::json!({"selected":"other"}))
            .unwrap();
        assert_eq!(profile.navigation(&a), serde_json::json!({}));
        assert_eq!(
            profile.navigation(&b),
            serde_json::json!({"selected":"other"})
        );
        assert!(
            !fs::read_to_string(home.path().join(".genmubot/app/desktop.json"))
                .unwrap()
                .contains("private-a")
        );
        assert!(!home
            .path()
            .join(".genmubot/app/desktop-before-workbench.json")
            .exists());
    }

    #[test]
    fn preserves_the_released_nas_snapshot_without_assigning_it_to_a_workbench() {
        use serde_json::json;

        let team = "d2431335-bcb6-469a-a688-c36f616637aa";
        let owner = format!("team:{team}/tanaka");
        let own = PreferenceScope {
            owner: owner.clone(),
            primary: format!("team:{team}/tanaka"),
        };
        let delegated = PreferenceScope {
            owner: owner.clone(),
            primary: format!("team:{team}/sato"),
        };
        let other = PreferenceScope {
            owner: format!("team:{team}/sato"),
            primary: own.primary.clone(),
        };
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".genmubot/app/desktop.json");
        let archive = path.with_file_name("desktop-before-workbench.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // v0.7.2 desktop bootstrap and save_snapshot: the NAS is the primary even
        // when the displayed workbench has been delegated to this account.
        let original = serde_json::to_vec_pretty(&json!({
            "navigationScope": {"owner":owner,"primary":"b948520e-7c81-4d3f-bbf1-6600fcbaa772"},
            "navigation": {"selected":"main","drafts":{"main":"unsent chat"},
                "mailDrafts":{"mail-1":{"text":"unsent mail"}}},
            "look": {"theme":"dark"}
        }))
        .unwrap();
        fs::write(&path, &original).unwrap();

        let mut profile = Preferences::load(Some(home.path())).unwrap();
        for scope in [&own, &delegated, &other] {
            assert_eq!(profile.navigation(scope), json!({}));
        }
        assert_eq!(profile.look(), json!({"theme":"dark"}));
        assert_eq!(fs::read(&path).unwrap(), original);

        let new_draft = json!({"drafts":{"main":"new draft"}});
        for _ in 0..2 {
            profile.save_snapshot(&own, &new_draft).unwrap();
            assert_eq!(
                fs::read(&archive).expect("original snapshot is recoverable"),
                original
            );
            profile.reload().unwrap();
            assert_eq!(profile.navigation(&own), new_draft);
            assert_eq!(profile.navigation(&delegated), json!({}));
            assert_eq!(profile.navigation(&other), json!({}));
        }

        let mut rolled_back: Value = serde_json::from_slice(&original).unwrap();
        rolled_back["navigation"]["drafts"]["main"] = json!("edited in v0.7.2 after rollback");
        let edited = serde_json::to_vec_pretty(&rolled_back).unwrap();
        let second = path.with_file_name("desktop-before-workbench-2.json");
        for (snapshot, expected_archive, file_count) in [
            (&original, &archive, 2),
            (&edited, &second, 3),
            (&edited, &second, 3),
            (&original, &archive, 3),
        ] {
            fs::write(&path, snapshot).unwrap();
            profile.reload().unwrap();
            assert_eq!(profile.navigation(&own), json!({}));
            profile.save_snapshot(&own, &new_draft).unwrap();
            assert_eq!(
                &fs::read(expected_archive).expect("rollback snapshot is recoverable"),
                snapshot
            );
            assert_eq!(fs::read(&archive).unwrap(), original);
            assert_eq!(
                fs::read_dir(path.parent().unwrap()).unwrap().count(),
                file_count
            );
        }
        // Manual extraction can move an archive out of the profile directory.
        fs::remove_file(&archive).unwrap();
        fs::write(&path, &edited).unwrap();
        profile.reload().unwrap();
        profile.save_snapshot(&own, &new_draft).unwrap();
        assert!(!archive.exists());
        assert_eq!(fs::read(&second).unwrap(), edited);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
    }

    #[test]
    fn an_owner_can_open_personal_first_without_losing_unassigned_team_drafts() {
        use serde_json::json;

        let home = tempfile::tempdir().unwrap();
        let nas = PreferenceScope {
            owner: "gen12345678".into(),
            primary: "b948520e-7c81-4d3f-bbf1-6600fcbaa772".into(),
        };
        let personal = PreferenceScope {
            owner: nas.owner.clone(),
            primary: "1286a2cf-8f19-4821-849f-7090d067898a".into(),
        };
        let path = home.path().join(".genmubot/app/desktop.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = serde_json::to_vec_pretty(&json!({
            "navigationScope": nas.value(),
            "navigation": {"drafts":{"main":"old draft"}},
            "look": {}
        }))
        .unwrap();
        fs::write(&path, &original).unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        let archive = path.with_file_name("desktop-before-workbench.json");
        fs::create_dir(&archive).unwrap();
        let new_draft = json!({"drafts":{"main":"new personal draft"}});
        assert!(profile.save_snapshot(&personal, &new_draft).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(profile.navigation(&personal), json!({}));

        fs::remove_dir(&archive).unwrap();
        profile.save_snapshot(&personal, &new_draft).unwrap();
        assert_eq!(fs::read(&archive).unwrap(), original);
        assert_eq!(profile.navigation(&personal), new_draft);

        let mut rolled_back: Value = serde_json::from_slice(&original).unwrap();
        rolled_back["navigation"]["drafts"]["main"] = json!("edited in v0.7.2 after rollback");
        let edited = serde_json::to_vec_pretty(&rolled_back).unwrap();
        fs::write(&path, &edited).unwrap();
        profile.reload().unwrap();
        let second = path.with_file_name("desktop-before-workbench-2.json");
        fs::create_dir(&second).unwrap();
        assert!(profile.save_snapshot(&personal, &new_draft).is_err());
        assert_eq!(fs::read(&path).unwrap(), edited);
        assert_eq!(fs::read(&archive).unwrap(), original);
        assert_eq!(profile.navigation(&personal), json!({}));

        fs::remove_dir(&second).unwrap();
        profile.save_snapshot(&personal, &new_draft).unwrap();
        assert_eq!(fs::read(&second).unwrap(), edited);
        assert_eq!(fs::read(&archive).unwrap(), original);
    }

    #[test]
    fn a_profile_saved_with_the_old_usage_width_keeps_its_navigation_and_drafts() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".genmubot/app/desktop.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let scope = PreferenceScope {
            owner: "owner".into(),
            primary: "mac".into(),
        };
        let navigation = serde_json::json!({
            "selected": "bot",
            "threadOf": {"bot": "thread"},
            "foldedGroups": ["later"],
            "drafts": {"bot#thread": "half a reply"},
            "mailDrafts": {"mail-1": {"text": "unsent mail"}},
            "pending": {"bot": ["thread"]}
        });
        let mut saved = serde_json::json!({
            "navigationScope": scope.value(),
            "navigation": navigation
        });
        for wide in [false, true] {
            saved["navigation"]["usageWide"] = serde_json::json!(wide);
            fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
            let profile = Preferences::load(Some(home.path())).unwrap();
            assert_eq!(profile.navigation(&scope), navigation);
        }
    }

    #[test]
    fn unscoped_fields_never_become_scoped_navigation_or_saved_settings() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".genmubot/app/desktop.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r##"{"theme":"dark","drafts":{"bot":"old-private"},"api_key":"synthetic"}"##,
        )
        .unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        let scope = PreferenceScope {
            owner: "owner".into(),
            primary: "mac".into(),
        };
        assert_eq!(profile.navigation(&scope), serde_json::json!({}));
        assert!(profile
            .write(
                &scope,
                &serde_json::json!({"token":"synthetic"}),
                Value::Null
            )
            .is_err());
        profile
            .save_snapshot(&scope, &serde_json::json!({"selected":"new"}))
            .unwrap();
        let written = fs::read_to_string(path).unwrap();
        for old in ["theme", "old-private", "api_key"] {
            assert!(!written.contains(old));
        }
    }

    #[test]
    fn layout_height_is_shared_and_cannot_be_saved_in_device_navigation() {
        let mut profile = Preferences::default();
        let scope = PreferenceScope {
            owner: "owner".into(),
            primary: "mac".into(),
        };
        let snapshot =
            serde_json::json!({"selected":"bot","composerHeight":240,"pending":{},"mailDrafts":{}});
        let navigation = navigation_preferences(&snapshot);
        assert_eq!(
            navigation,
            serde_json::json!({"selected":"bot","pending":{},"mailDrafts":{}})
        );
        assert!(profile
            .write(
                &scope,
                &serde_json::json!({"composerHeight":240}),
                Value::Null
            )
            .is_err());
        profile.save_snapshot(&scope, &navigation).unwrap();
        assert!(profile.navigation(&scope).get("composerHeight").is_none());
        assert_eq!(NAVIGATION_KEYS.len(), 16);
    }

    #[test]
    fn legacy_navigation_owner_bar_migrates_to_device_look_and_keeps_drafts() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".genmubot/app/desktop.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let scope = PreferenceScope {
            owner: "owner".into(),
            primary: "mac".into(),
        };
        let saved = serde_json::json!({
            "workbenchScoped": true,
            "navigationScope": scope.value(),
            "navigation": {
                "selected": "bot",
                "ownerBar": ["usage"],
                "drafts": {"bot": "unsent"}
            },
            "look": {"theme": "dark"}
        });
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();

        let profile = Preferences::load(Some(home.path())).unwrap();
        assert_eq!(
            profile.navigation(&scope),
            serde_json::json!({"selected": "bot", "drafts": {"bot": "unsent"}})
        );
        assert_eq!(
            profile.look(),
            serde_json::json!({"theme": "dark", "ownerBar": ["usage"]})
        );
    }

    #[test]
    fn owner_bar_outlives_a_workbench_scope_switch() {
        let home = tempfile::tempdir().unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        let personal = PreferenceScope {
            owner: "owner-a".into(),
            primary: "personal-mac".into(),
        };
        let team = PreferenceScope {
            owner: "team:co/me".into(),
            primary: "team:co/me".into(),
        };
        profile
            .save_snapshot(
                &personal,
                &serde_json::json!({
                    "selected": "bot-a",
                    "ownerBar": ["usage", "market", "settings"],
                    "theme": "light"
                }),
            )
            .unwrap();
        assert_eq!(profile.navigation(&team), serde_json::json!({}));
        assert_eq!(
            profile.look()["ownerBar"],
            serde_json::json!(["usage", "market", "settings"])
        );
    }

    #[test]
    fn malformed_profile_is_not_replaced() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".genmubot/app/desktop.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{broken").unwrap();
        assert!(Preferences::load(Some(home.path())).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "{broken");
    }

    #[test]
    fn failed_write_leaves_in_memory_choice_unchanged() {
        let home = tempfile::tempdir().unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        let scope = PreferenceScope {
            owner: "owner".into(),
            primary: "mac".into(),
        };
        profile
            .save_snapshot(&scope, &serde_json::json!({"selected":"before"}))
            .unwrap();
        fs::remove_dir_all(home.path().join(".genmubot/app")).unwrap();
        fs::write(home.path().join(".genmubot/app"), "blocked").unwrap();
        assert!(profile
            .save_snapshot(&scope, &serde_json::json!({"selected":"after"}))
            .is_err());
        assert_eq!(profile.navigation(&scope)["selected"], "before");
    }

    #[test]
    fn a_palette_cached_for_an_older_primary_is_scoped_on_restart() {
        let home = tempfile::tempdir().unwrap();
        let a = PreferenceScope {
            owner: "a".into(),
            primary: "desktop".into(),
        };
        let b = PreferenceScope {
            owner: "b".into(),
            primary: "desktop".into(),
        };
        Preferences::load(Some(home.path()))
            .unwrap()
            .save_snapshot(
                &a,
                &serde_json::json!({"colourTheme":"mulberry","glassTint":40}),
            )
            .unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        assert_eq!(profile.local_colour_theme(&a), Some("mulberry"));
        assert_eq!(profile.local_colour_theme(&b), None);
        assert_eq!(profile.look()["glassTint"], 40);
        profile.save_snapshot(&b, &serde_json::json!({})).unwrap();
        assert_eq!(profile.local_colour_theme(&b), None);
    }

    #[test]
    fn the_look_outlives_a_scope_change_and_carries_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        assert_eq!(profile.look(), serde_json::json!({}));
        let a = PreferenceScope {
            owner: "owner-a".into(),
            primary: "mac".into(),
        };
        profile
            .save_snapshot(
                &a,
                &serde_json::json!({"selected":"bot","glassMode":"clay","glassTint":40,
                    "themeMode":"dark","theme":"dark","fontSize":16,"drafts":{"bot":"private"}}),
            )
            .unwrap();
        let b = PreferenceScope {
            owner: "owner-b".into(),
            primary: "mac".into(),
        };
        profile
            .save_snapshot(&b, &serde_json::json!({"selected":"other"}))
            .unwrap();
        let loaded = Preferences::load(Some(home.path())).unwrap();
        assert_eq!(
            loaded.look(),
            serde_json::json!({"glassMode":"clay","glassTint":40,"themeMode":"dark","theme":"dark"})
        );
        assert_eq!(
            loaded.navigation(&b),
            serde_json::json!({"selected":"other"})
        );
    }

    #[test]
    fn a_look_saved_before_themes_keeps_everything_but_its_old_colours() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(".genmubot/app");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("desktop.json"),
            serde_json::json!({"look":{
                "flowPalette":"aurora","glassColors":["#112233"],"glassSolid":"#ffffff",
                "glassClay":"#2f6797","downloadFolder":"/tmp/downloads","ownerBar":["market"],
                "usageEdgeHidden":["claude"],"themeMode":"dark","glassMode":"clay","glassTint":40
            }})
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            Preferences::load(Some(home.path())).unwrap().look(),
            serde_json::json!({
                "downloadFolder":"/tmp/downloads","ownerBar":["market"],
                "usageEdgeHidden":["claude"],"themeMode":"dark","glassMode":"clay","glassTint":40
            })
        );
    }

    #[test]
    fn usage_edge_hidden_outlives_a_scope_change_in_device_look() {
        let home = tempfile::tempdir().unwrap();
        let mut profile = Preferences::load(Some(home.path())).unwrap();
        let personal = PreferenceScope {
            owner: "owner-a".into(),
            primary: "mac".into(),
        };
        let team = PreferenceScope {
            owner: "team:co/me".into(),
            primary: "team:co/me".into(),
        };
        profile
            .save_snapshot(
                &personal,
                &serde_json::json!({
                    "selected": "bot",
                    "usageEdgeHidden": ["antigravity", "claude#每周"],
                    "theme": "light"
                }),
            )
            .unwrap();
        assert_eq!(profile.navigation(&team), serde_json::json!({}));
        assert_eq!(
            profile.look()["usageEdgeHidden"],
            serde_json::json!(["antigravity", "claude#每周"])
        );
    }
}
