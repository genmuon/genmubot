//! Primary workbench preferences. Only explicit deltas may be sent after hydration.
use crate::{Api, Reply};
use serde_json::{Map, Value};

const WORKBENCH_PREFERENCE_KEYS: &[&str] = &[
    "theme",
    "themeMode",
    "language",
    "developerMode",
    "send",
    "avatarsOwner",
    "avatarsBot",
    "glassMode",
    "colourTheme",
    "glassTint",
    "clearSidebar",
    "fontSize",
    "uiSize",
    "composerHeight",
    "notify",
    "notificationPreview",
    "islandOrder",
    "dockColumns",
    "dockPanel",
    "dockSecondWidth",
    "dockHeights",
    "projectUpdateRepos",
    "projectUpdateCount",
];

pub fn workbench_preferences(snapshot: &Value) -> Value {
    Value::Object(
        snapshot
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, _)| WORKBENCH_PREFERENCE_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

/// `previous` is the complete UI snapshot captured after a successful primary GET
/// and hydration, not the server's sparse JSON. None must never upload local defaults.
/// Preferences are rendered as f32 controls; JSON integer/float spelling is not a user edit.
pub fn workbench_preference_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            a.as_f64().map(|v| v as f32) == b.as_f64().map(|v| v as f32)
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(a, b)| workbench_preference_equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| workbench_preference_equal(a, b)))
        }
        _ => left == right,
    }
}

pub fn workbench_preference_delta(previous: Option<&Value>, current: &Value) -> Value {
    let Some(previous) = previous.and_then(Value::as_object) else {
        return Value::Object(Map::new());
    };
    let mut delta = Map::new();
    for (key, value) in workbench_preferences(current).as_object().unwrap() {
        // Effective system dark mode is an OS fact, not a cross-device setting edit.
        if key == "theme" && current["themeMode"] == "system" {
            continue;
        }
        if previous
            .get(key)
            .is_none_or(|previous| !workbench_preference_equal(previous, value))
        {
            delta.insert(key.clone(), value.clone());
        }
    }
    Value::Object(delta)
}

fn checked_preferences(value: &Value) -> Result<(), String> {
    let object = value.as_object().ok_or("无法读取主服务器的工作台设置。")?;
    if !object
        .keys()
        .all(|key| WORKBENCH_PREFERENCE_KEYS.contains(&key.as_str()))
        || serde_json::to_vec(value)
            .map_err(|_| "无法读取主服务器的工作台设置。")?
            .len()
            > 32 * 1024
    {
        return Err("工作台设置包含不支持的内容。".into());
    }
    Ok(())
}

fn decode(response: Value) -> Reply {
    let preferences = response
        .get("preferences")
        .ok_or("无法读取主服务器的工作台设置。")?;
    let mut result = preferences.clone();
    // The colours older apps saved one by one; a theme replaced them.
    if let Some(saved) = result.as_object_mut() {
        saved.retain(|key, _| !["glassColors", "glassSolid", "glassClay"].contains(&key.as_str()));
    }
    checked_preferences(&result)?;
    if let Some(id) = response.get("colourTheme") {
        result["colourTheme"] = id.clone();
    }
    Ok(result)
}

impl Api {
    /// Returns the primary's preference object, never a set of local fallback values.
    pub fn desktop_preferences(&self) -> Reply {
        decode(self.get("/desktop/preferences")?)
    }

    /// The caller must have hydrated this owner+primary before supplying a delta.
    /// The server validates values and merges only these keys into its current state.
    pub fn patch_desktop_preferences(&self, changes: &Value) -> Reply {
        checked_preferences(changes)?;
        decode(self.patch("/desktop/preferences", changes.clone())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_numeric_spelling_and_f32_rounding_do_not_create_preference_edits() {
        assert!(workbench_preference_equal(&json!(17), &json!(17.0)));
        assert!(workbench_preference_equal(
            &json!({"dock":[17,20.25]}),
            &json!({"dock":[17.0,20.25]})
        ));
        assert_eq!(
            workbench_preference_delta(Some(&json!({"fontSize":17})), &json!({"fontSize":17.0})),
            json!({})
        );
        assert!(!workbench_preference_equal(&json!(17), &json!(18)));
    }
    #[test]
    fn no_hydration_means_no_default_upload_and_only_modified_settings_are_sent() {
        let old = json!({"theme":"light","themeMode":"system","fontSize":14,"notify":"off","drafts":{"bot":"private message"},"selected":"bot"});
        assert_eq!(workbench_preference_delta(None, &old), json!({}));
        let mut current = old.clone();
        current["fontSize"] = json!(16);
        current["drafts"]["bot"] = json!("new private message");
        current["theme"] = json!("dark");
        assert_eq!(
            workbench_preference_delta(Some(&old), &current),
            json!({"fontSize":16})
        );
        current["themeMode"] = json!("dark");
        assert_eq!(
            workbench_preference_delta(Some(&old), &current),
            json!({"themeMode":"dark","theme":"dark","fontSize":16})
        );
    }

    #[test]
    fn a_theme_replaces_the_old_colours_and_older_primaries_need_not_take_its_key() {
        let old = decode(json!({"flowPalette":"olive","preferences":{
            "glassColors":["#3a4fd1"],"glassSolid":"#ffffff","glassClay":"mint","glassTint":40}}))
        .unwrap();
        assert_eq!(old, json!({"glassTint":40}));
        let current = decode(json!({"preferences":old,"colourTheme":"pine"})).unwrap();
        assert_eq!(
            workbench_preference_delta(Some(&old), &current),
            json!({"colourTheme":"pine"})
        );
    }

    #[test]
    fn composer_height_is_a_primary_layout_delta_including_reset_to_default() {
        assert_eq!(WORKBENCH_PREFERENCE_KEYS.len(), 23);
        assert_eq!(
            workbench_preferences(&json!({"composerHeight":240,"drafts":{}})),
            json!({"composerHeight":240})
        );
        assert_eq!(
            workbench_preference_delta(
                Some(&json!({"composerHeight":null})),
                &json!({"composerHeight":240})
            ),
            json!({"composerHeight":240})
        );
        assert_eq!(
            workbench_preference_delta(
                Some(&json!({"composerHeight":240})),
                &json!({"composerHeight":null})
            ),
            json!({"composerHeight":null})
        );
    }

    #[test]
    fn preference_transport_rejects_secrets_navigation_and_malformed_shapes() {
        for value in [
            json!(null),
            json!({"token":"synthetic"}),
            json!({"credentials":{}}),
            json!({"code":"synthetic"}),
            json!({"drafts":{}}),
            json!({"pending":{}}),
            json!({"mailDrafts":{}}),
        ] {
            assert!(checked_preferences(&value).is_err());
        }
        assert!(decode(json!({"other":{}})).is_err());
        assert!(decode(json!({"preferences":{"credentials":{}}})).is_err());
        assert_eq!(
            decode(json!({"preferences":{"notify":"on","language":"ja"}})).unwrap(),
            json!({"notify":"on","language":"ja"})
        );
        let filtered = workbench_preferences(
            &json!({"notify":"on","drafts":{"b":"private"},"token":"synthetic","pending":{},"mailDrafts":{}}),
        );
        assert_eq!(filtered, json!({"notify":"on"}));
    }

    #[test]
    fn the_shared_github_widget_is_not_a_desktop_preference() {
        let personal = json!({"projectUpdateRepos":["personal/example"]});
        let snapshot = json!({"projectUpdateRepos":["personal/example"],"teamProjectUpdateRepos":["team/example"]});
        assert_eq!(workbench_preferences(&snapshot), personal);
        assert_eq!(
            decode(json!({"preferences":personal,"teamProjectUpdateRepos":["team/example"]}))
                .unwrap(),
            personal
        );
    }
}
