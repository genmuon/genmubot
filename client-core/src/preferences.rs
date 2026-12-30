//! One workbench's temporary device navigation and the last look this device drew.
//! Navigation is scoped to the signed-in account and the workbench it opened.
//! The look is used before the workbench answers, including the startup update gate.

use std::{
    fs, io,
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
    "desktopBots",
    "replyCards",
    "usageNarrow",
    "selectionBar",
    "drafts",
    "pending",
    "mailDrafts",
    "mailCache",
];

/// What was typed into pages, tables and spreadsheets and is not on the server yet. Beside the
/// navigation: an earlier version of the app drops all of that for one key it does not know.
const UNSENT: &str = "unsent";
// Keep new device fields beside navigation so older readers can still load the drafts.
const ROUTINE_FILTER: &str = "routineFilter";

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
    pub fn valid(&self) -> bool {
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

pub(crate) struct LimitWriter {
    remaining: usize,
    exceeded: bool,
}

impl LimitWriter {
    pub(crate) fn within(value: &Value, limit: usize) -> serde_json::Result<bool> {
        let mut writer = Self {
            remaining: limit,
            exceeded: false,
        };
        match serde_json::to_writer(&mut writer, value) {
            Ok(()) => Ok(!writer.exceeded),
            Err(_) if writer.exceeded => Ok(false),
            Err(err) => Err(err),
        }
    }
}

impl io::Write for LimitWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.remaining {
            self.exceeded = true;
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "serialized JSON exceeds byte limit",
            ));
        }
        self.remaining -= buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn valid_look(value: &Value) -> bool {
    value.as_object().is_some_and(|values| {
        values.keys().all(|key| LOOK_KEYS.contains(&key.as_str()))
            && LimitWriter::within(value, 4 * 1024).unwrap_or(false)
    })
}

fn valid_navigation(value: &Value) -> bool {
    value.as_object().is_some_and(|values| {
        values
            .keys()
            .all(|key| NAVIGATION_KEYS.contains(&key.as_str()))
            && LimitWriter::within(value, 2 * 1024 * 1024).unwrap_or(false)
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
        // No legacy flat bundle is a source for primary settings or unscoped drafts.
        values.retain(|key, value| match key.as_str() {
            "workbenchScoped" => value.as_bool() == Some(true),
            "navigationScope" => value.as_object().is_some_and(|scope| {
                scope.len() == 2
                    && scope.get("owner").is_some_and(Value::is_string)
                    && scope.get("primary").is_some_and(Value::is_string)
            }),
            "navigation" => valid_navigation(value),
            UNSENT => value.is_object(),
            ROUTINE_FILTER => value.is_string(),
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
        let mut navigation = self
            .values
            .get("navigation")
            .filter(|value| valid_navigation(value))
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        for key in [UNSENT, ROUTINE_FILTER] {
            if let Some(value) = self.values.get(key) {
                navigation[key] = value.clone();
            }
        }
        navigation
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
        self.write(
            scope,
            &navigation_preferences(snapshot),
            look,
            snapshot.get(UNSENT),
            snapshot.get(ROUTINE_FILTER),
        )
    }

    /// Save only what was typed: the rest of `snapshot` is no news while the server is away.
    pub fn save_typed(&mut self, scope: &PreferenceScope, snapshot: &Value) -> io::Result<()> {
        let previous = self.navigation(scope);
        let mut navigation = navigation_preferences(&previous);
        for key in ["drafts", "mailDrafts"] {
            navigation[key] = snapshot[key].clone();
        }
        self.write(
            scope,
            &navigation,
            self.look(),
            snapshot.get(UNSENT),
            previous.get(ROUTINE_FILTER),
        )
    }

    fn write(
        &mut self,
        scope: &PreferenceScope,
        navigation: &Value,
        look: Value,
        unsent: Option<&Value>,
        routine_filter: Option<&Value>,
    ) -> io::Result<()> {
        if !scope.valid() || !valid_navigation(navigation) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid scoped device navigation",
            ));
        }
        let mut next = Map::from_iter([
            ("workbenchScoped".into(), Value::Bool(true)),
            ("navigationScope".into(), scope.value()),
            ("navigation".into(), navigation.clone()),
            ("look".into(), look),
        ]);
        if let Some(unsent) = unsent {
            next.insert(UNSENT.into(), unsent.clone());
        }
        if let Some(filter) = routine_filter.filter(|v| v.is_string()) {
            next.insert(ROUTINE_FILTER.into(), filter.clone());
        }
        self.persist(next)
    }

    /// A failed write keeps both the prior memory and prior file intact.
    fn persist(&mut self, next: Map<String, Value>) -> io::Result<()> {
        if let Some(path) = &self.path {
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("Missing preference directory"))?;
            fs::create_dir_all(parent)?;
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(&mut file, &next).map_err(io::Error::other)?;
            file.as_file().sync_all()?;
            file.persist(path).map_err(|error| error.error)?;
        }
        self.values = next;
        Ok(())
    }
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
            primary: "cccccccc-cccc-4ccc-8ccc-cccccccccccc".into(),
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
                &serde_json::json!({"modelHistory":[{"model":"version-a"}],"shelfPreferences":{"combinations":{"bot":["inbox","notion"]}},"drafts":{"bot":"private-a"},"selected":"bot","selectionBar":["copy","bot:b"],"desktopBots":{"hidden":true,"bots":["bot"]},"desktopWidgets":{"timer":{"frame":null}},"dockLayouts":{"writing":{"columns":[["bots"]]}},"replyCards":{"edits":[["reply-1",{"read":true}]],"pins":[{"source":"private reply"}]}}),
            )
            .unwrap();
        let loaded = Preferences::load(Some(home.path())).unwrap();
        assert_eq!(loaded.navigation(&a)["drafts"]["bot"], "private-a");
        assert_eq!(loaded.navigation(&a)["desktopBots"]["bots"][0], "bot");
        assert_eq!(loaded.navigation(&a)["desktopBots"]["hidden"], true);
        assert!(crate::workbench_preferences(&loaded.navigation(&a))
            .get("desktopBots")
            .is_none());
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
    }

    #[test]
    fn routine_filter_follows_the_local_scope_without_invalidating_older_navigation() {
        let home = tempfile::tempdir().unwrap();
        let load = || Preferences::load(Some(home.path())).unwrap();
        let scope = |owner: &str, primary: &str| PreferenceScope {
            owner: owner.into(),
            primary: primary.into(),
        };
        let a = scope("a", "first");
        let snapshot = serde_json::json!({"routineFilter":"paused","drafts":{"bot":"one"}});
        load().save_snapshot(&a, &snapshot).unwrap();
        let restored = load();
        assert_eq!(restored.navigation(&a)["routineFilter"], "paused");
        // Older clients drop the whole navigation object on an unrecognised key.
        assert_eq!(
            restored.values["navigation"],
            serde_json::json!({"drafts":{"bot":"one"}})
        );
        assert!(crate::workbench_preferences(&snapshot)
            .get("routineFilter")
            .is_none());
        for other in [scope("b", "first"), scope("a", "second")] {
            assert!(restored.navigation(&other).get("routineFilter").is_none());
        }
        load()
            .save_typed(&a, &serde_json::json!({"drafts":{"bot":"two"}}))
            .unwrap();
        assert_eq!(load().navigation(&a)["routineFilter"], "paused");
        load().save_snapshot(&a, &serde_json::json!({})).unwrap();
        assert!(load().navigation(&a).get("routineFilter").is_none());
    }

    #[test]
    fn what_was_typed_is_kept_beside_the_navigation_and_for_its_own_workbench() {
        let home = tempfile::tempdir().unwrap();
        let scope = |owner: &str| PreferenceScope {
            owner: owner.into(),
            primary: "mac".into(),
        };
        let a = scope("a");
        let load = || Preferences::load(Some(home.path())).unwrap();
        let mut profile = load();
        let unsent = serde_json::json!({"live": {"mine/a.md": {"state": "AAA="}}});
        profile
            .save_snapshot(
                &a,
                &serde_json::json!({"selected": "bot", "drafts": {"bot": "one"}, "unsent": unsent}),
            )
            .unwrap();
        assert_eq!(load().navigation(&a)["unsent"], unsent);
        assert!(load().navigation(&scope("b")).get("unsent").is_none());
        // An earlier version drops a navigation with a key it does not know.
        let file = std::fs::read(home.path().join(".genmubot/app/desktop.json")).unwrap();
        let file: Value = serde_json::from_slice(&file).unwrap();
        assert!(file["navigation"].get("unsent").is_none());

        // With the server away only what is typed changes.
        profile
            .save_typed(
                &a,
                &serde_json::json!({"selected": "other", "drafts": {"bot": "two"}, "mailDrafts": {}}),
            )
            .unwrap();
        assert_eq!(
            load().navigation(&a),
            serde_json::json!({"selected": "bot", "drafts": {"bot": "two"}, "mailDrafts": {}})
        );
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
                Value::Null,
                None,
                None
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
                Value::Null,
                None,
                None
            )
            .is_err());
        profile.save_snapshot(&scope, &navigation).unwrap();
        assert!(profile.navigation(&scope).get("composerHeight").is_none());
        assert_eq!(NAVIGATION_KEYS.len(), 17);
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
