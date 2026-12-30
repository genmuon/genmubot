use super::*;
use crate::model::{TeamChange, TeamReply};
use serde_json::json;

const TEAM_PATH: &str = "/team/developer/preview-provider";
const PERSONAL_PATH: &str = "/developer/preview-provider";
const OPEN: &str = "github-preview-config";
const FIELDS: [(&str, &str); 3] = [
    ("environment", "部署环境"),
    ("host", "主机"),
    ("creator_id", "GitHub 部署者 ID"),
];
const ALLOW_PRIVATE: &str = "allow_private";
const CONFIRM_REMOVE: &str = "confirm-remove";

pub(crate) fn reads(path: &str) -> bool {
    [TEAM_PATH, PERSONAL_PATH].into_iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|query| query.starts_with("?repo="))
    })
}

fn path(team: bool, repo: &str) -> String {
    let base = if team { TEAM_PATH } else { PERSONAL_PATH };
    format!("{base}?repo={}", crate::composition::encode(repo))
}

fn is_open(s: &State, team: bool, repo: &str) -> bool {
    let expected = path(team, repo);
    s.edits.get(OPEN).is_some_and(|edit| edit.text == expected)
}

pub(super) fn close(s: &mut State) {
    s.edits.remove(OPEN);
    s.edits.retain(|key, _| {
        !key.starts_with(&format!("{TEAM_PATH}?repo="))
            && !key.starts_with(&format!("{PERSONAL_PATH}?repo="))
    });
}

fn read(s: &mut State, path: &str) {
    if s.ready && !s.panel_cache.get(path).is_some_and(Value::is_null) {
        s.panel_cache.insert(path.into(), Value::Null);
        s.dispatch(Action::ReadPanel(path.into()));
    }
}

pub(crate) fn answered(s: &mut State, path: String, value: Result<Value, String>) {
    match value {
        Ok(data) => {
            // A refresh after reopening the form must not discard unsaved edits.
            if !s.panel_cache.get(&path).is_some_and(Value::is_null) {
                for (name, _) in FIELDS {
                    s.edits.remove(&format!("{path}-{name}"));
                }
                s.edits.remove(&format!("{path}-{ALLOW_PRIVATE}"));
            }
            s.edits.remove(&format!("{path}-{CONFIRM_REMOVE}"));
            s.panel_cache.insert(path, data);
        }
        Err(error) => {
            s.panel_cache.entry(path).or_default()["error"] = json!(error);
        }
    }
}

fn change(s: &mut State, path: &str, change: TeamChange) {
    if operations_locked(s) {
        return;
    }
    if let Some(data) = s.panel_cache.get_mut(path).and_then(Value::as_object_mut) {
        data.remove("error");
    }
    s.dispatch(Action::Team {
        path: path.into(),
        change,
        reply: TeamReply::Inline(path.into()),
    });
}

pub(super) fn toggle(s: &State, k: &Kit, team: bool, repo: &str) -> El {
    let open = is_open(s, team, repo);
    let label = genmubot_client_core::i18n::t("配置 {0} 的预览", &[repo]);
    let repo = repo.to_owned();
    super::super::compact_off(
        format!("preview-config-{repo}"),
        tr("预览"),
        k,
        operations_locked(s),
        move |s| {
            let route = path(team, &repo);
            if s.edits.get(OPEN).is_some_and(|edit| edit.text == route) {
                s.edits.remove(OPEN);
            } else {
                s.edits.retain(|k, _| !k.starts_with("bot-link-edit-"));
                let has_saved_links = s
                    .bot_details
                    .bot
                    .as_deref()
                    .and_then(|bot| {
                        s.panel_cache
                            .get(&Resource::ResourceOptions(bot.to_owned(), "links").path())
                    })
                    .is_some_and(|data| !data.list("targets").is_empty());
                if !has_saved_links {
                    s.bot_details.resources_open.remove("links");
                }
                let mut open = TextEdit::default();
                open.text = route.clone();
                s.edits.insert(OPEN.into(), open);
                read(s, &route);
            }
        },
    )
    .label(label)
    .expanded(open)
}

pub(super) fn form(s: &State, k: &Kit, team: bool, repo: &str, disabled: bool) -> Option<El> {
    if !is_open(s, team, repo) {
        return None;
    }
    let path = path(team, repo);
    let mut body = col().gap(2.5).min_w(0.0).px(6.0);
    let Some(data) = s.panel_cache.get(&path).filter(|data| data.is_object()) else {
        return Some(body.child(crate::view::loading(k)));
    };
    if let Some(error) = data["error"].as_str() {
        body = body.child(crate::view::field::field_error(k, error));
    }
    let Some(provider) = data.get("provider") else {
        return Some(
            body.child(
                super::super::compact_off(
                    format!("{path}-retry"),
                    tr("重试"),
                    k,
                    !s.ready,
                    move |s| read(s, &path),
                )
                .self_start(),
            ),
        );
    };
    let disabled = disabled || operations_locked(s);
    let mut values = [String::new(), String::new(), String::new()];
    let mut initials = [String::new(), String::new(), String::new()];
    for (index, (name, label)) in FIELDS.into_iter().enumerate() {
        let key = format!("{path}-{name}");
        let initial_text = provider[name]
            .as_str()
            .map(str::to_owned)
            .or_else(|| provider[name].as_u64().map(|id| id.to_string()))
            .unwrap_or_default();
        initials[index] = initial_text.clone();
        let edit = s
            .edits
            .get(&key)
            .cloned()
            .unwrap_or_else(|| TextEdit::new(&initial_text));
        values[index] = edit.text.trim().to_owned();
        let field_state = crate::view::field::state(s, &key, &edit);
        let input = crate::theme::well_state(
            k,
            TextInput::new(&edit)
                .label(tr(label))
                .disabled(disabled)
                .invalid(field_state.invalid)
                .width(None)
                .on_edit({
                    let key = key.clone();
                    let initial = edit.clone();
                    move |s: &mut State| {
                        s.edits
                            .entry(key.clone())
                            .or_insert_with(|| initial.clone())
                    }
                })
                .plain()
                .build(k),
            field_state.disabled(disabled),
        )
        .key(key);
        body = body
            .children((index > 0).then(|| crate::theme::hairline(k)))
            .child(crate::view::field::field(k, tr(label), false, input));
    }
    let allow_private_key = format!("{path}-{ALLOW_PRIVATE}");
    let allow_private = s
        .edits
        .get(&allow_private_key)
        .map(|edit| edit.text == "true")
        .unwrap_or_else(|| provider[ALLOW_PRIVATE] == true);
    let private_toggle = crate::view::checkbox::Checkbox::new(allow_private)
        .label(tr("允许私有仓库（由预览托管方鉴权）"))
        .disabled(disabled)
        .on_toggle({
            let key = allow_private_key.clone();
            move |s: &mut State| {
                let next = !allow_private;
                s.edits.insert(
                    key.clone(),
                    TextEdit::new(if next { "true" } else { "false" }),
                );
            }
        })
        .build(k)
        .key(allow_private_key);
    body = body.child(crate::theme::hairline(k)).child(private_toggle);
    let [environment, host, creator] = values;
    let host = host.to_ascii_lowercase();
    let origin = format!("https://{host}/");
    let valid_host = url::Url::parse(&origin).is_ok_and(|url| {
        url.as_str() == origin
            && matches!(url.host(), Some(url::Host::Domain(name)) if name == host && name.contains('.'))
    });
    let creator_id = creator.parse::<u64>().ok().filter(|id| *id > 0);
    let valid = creator_id.is_some() && !environment.is_empty() && valid_host;
    let invalid_filled =
        (!host.is_empty() && !valid_host) || (!creator.is_empty() && creator_id.is_none());
    let partial_empty_env = environment.is_empty() && (!host.is_empty() || !creator.is_empty());
    if invalid_filled || partial_empty_env {
        body = body.child(crate::view::field::field_error(
            k,
            tr("填写预览环境、HTTPS 主机名（如 preview.example.com）和正整数 GitHub 部署者 ID。"),
        ));
    }
    let changed = provider["environment"] != environment
        || provider["host"] != host
        || provider["creator_id"].as_u64() != creator_id
        || provider[ALLOW_PRIVATE].as_bool().unwrap_or(false) != allow_private;
    let missing_any = environment.is_empty() || host.is_empty() || creator.is_empty();
    let save_disabled = disabled || invalid_filled || (!missing_any && !changed);
    let confirm_key = format!("{path}-{CONFIRM_REMOVE}");
    let confirming_remove = s.edits.contains_key(&confirm_key);
    let save = crate::theme::Button::new(tr("保存"))
        .variant(rune_kit::ButtonVariant::Submit)
        .control_size(ControlSize::Small)
        .loading(s.busy)
        .disabled(save_disabled)
        .on_press({
            let path = path.clone();
            let confirm_key = confirm_key.clone();
            let [init_env, init_host, init_creator] = initials;
            move |s: &mut State| {
                s.edits.remove(&confirm_key);
                if environment.is_empty() {
                    let key = format!("{path}-environment");
                    crate::view::field::ask_for(s, &key, |s| {
                        s.edits
                            .entry(key.clone())
                            .or_insert_with(|| TextEdit::new(&init_env))
                    });
                    return;
                }
                if host.is_empty() {
                    let key = format!("{path}-host");
                    crate::view::field::ask_for(s, &key, |s| {
                        s.edits
                            .entry(key.clone())
                            .or_insert_with(|| TextEdit::new(&init_host))
                    });
                    return;
                }
                if creator.is_empty() {
                    let key = format!("{path}-creator_id");
                    crate::view::field::ask_for(s, &key, |s| {
                        s.edits
                            .entry(key.clone())
                            .or_insert_with(|| TextEdit::new(&init_creator))
                    });
                    return;
                }
                if !valid || !changed {
                    return;
                }
                let payload = json!({
                    "environment": environment,
                    "host": host,
                    "creator_id": creator_id,
                    "allow_private": allow_private,
                });
                change(s, &path, TeamChange::Put(payload));
            }
        })
        .build(k)
        .key(format!("{path}-save"));
    let remove_controls: Vec<El> = if !provider.is_object() {
        Vec::new()
    } else if confirming_remove {
        let cancel_key = confirm_key.clone();
        let delete_key = confirm_key.clone();
        let delete_path = path.clone();
        vec![
            crate::view::panels::quiet_action(
                k,
                &format!("{path}-remove-cancel"),
                "取消",
                disabled,
                move |s| {
                    s.edits.remove(&cancel_key);
                },
            ),
            crate::theme::Button::new(tr("确认删除"))
                .variant(rune_kit::ButtonVariant::Danger)
                .control_size(ControlSize::Small)
                .disabled(disabled)
                .on_press(move |s| {
                    s.edits.remove(&delete_key);
                    change(s, &delete_path, TeamChange::Delete);
                })
                .build(k)
                .key(format!("{path}-remove-confirm")),
        ]
    } else {
        vec![
            crate::theme::Button::new(tr("移除"))
                .danger_ghost()
                .control_size(ControlSize::Small)
                .disabled(disabled)
                .on_press(move |s| {
                    s.edits.insert(confirm_key.clone(), TextEdit::new("on"));
                })
                .build(k)
                .key(format!("{path}-remove")),
        ]
    };
    let hide_save = provider.is_object() && confirming_remove;
    Some(
        body.child(crate::theme::hairline(k)).child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .justify_end()
                .children(remove_controls)
                .children((!hide_save).then_some(save)),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn preview_form_keeps_the_draft_after_an_error_and_clears_it_after_saving() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        let path = path(true, "org/repo");
        let key = format!("{path}-host");
        let private_key = format!("{path}-{ALLOW_PRIVATE}");
        state.panel_cache.insert(
            path.clone(),
            json!({"provider":{"host":"old.example.com","allow_private":false}}),
        );
        state
            .edits
            .insert(key.clone(), TextEdit::new("new.example.com"));
        state
            .edits
            .insert(private_key.clone(), TextEdit::new("true"));
        answered(&mut state, path.clone(), Err("invalid host".into()));
        assert_eq!(state.panel_cache[&path]["error"], "invalid host");
        assert_eq!(
            state.panel_cache[&path]["provider"]["host"],
            "old.example.com"
        );
        assert_eq!(state.edits[&key].text, "new.example.com");
        assert_eq!(state.edits[&private_key].text, "true");

        // Reopening refreshes the saved provider, not either field of the draft.
        let confirm = format!("{path}-{CONFIRM_REMOVE}");
        state.edits.insert(confirm.clone(), TextEdit::new("on"));
        read(&mut state, &path);
        answered(
            &mut state,
            path.clone(),
            Ok(json!({"provider":{"host":"old.example.com","allow_private":false}})),
        );
        assert_eq!(state.edits[&key].text, "new.example.com");
        assert_eq!(state.edits[&private_key].text, "true");
        assert!(!state.edits.contains_key(&confirm));

        answered(
            &mut state,
            path.clone(),
            Ok(json!({"provider":{"host":"new.example.com","allow_private":true}})),
        );
        assert!(state.panel_cache[&path].get("error").is_none());
        assert_eq!(
            state.panel_cache[&path]["provider"]["host"],
            "new.example.com"
        );
        assert!(!state.edits.contains_key(&key));
        assert!(!state.edits.contains_key(&private_key));
    }

    #[test]
    fn personal_preview_settings_uses_personal_route_and_saves_allow_private() {
        let personal = path(false, "me/web");
        let team = path(true, "me/web");
        assert_eq!(personal, "/developer/preview-provider?repo=me%2Fweb");
        assert_eq!(team, "/team/developer/preview-provider?repo=me%2Fweb");
        assert!(reads(&personal));
        assert!(reads(&team));
        assert!(!reads("/developer/preview-provider"));

        let mut state = State {
            fixture: true,
            ready: true,
            developer: true,
            ..State::default()
        };
        state.edits.insert(OPEN.into(), TextEdit::new(&personal));
        state.panel_cache.insert(
            personal.clone(),
            json!({
                "provider": {
                    "environment": "preview",
                    "host": "preview.example.com",
                    "creator_id": 42,
                    "allow_private": false,
                }
            }),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| form(s, &crate::theme::kit(false), false, "me/web", false).unwrap_or_else(col),
            (460.0, 420.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (cx, cy) = rt.find(&format!("{personal}-{ALLOW_PRIVATE}")).unwrap();
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert_eq!(
            rt.state.edits[&format!("{personal}-{ALLOW_PRIVATE}")].text,
            "true"
        );

        let (sx, sy) = rt.find(&format!("{personal}-save")).unwrap();
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Team {
                path: asked,
                change: TeamChange::Put(body),
                reply: TeamReply::Inline(reply),
            }] if asked == &personal
                && reply == &personal
                && body["environment"] == "preview"
                && body["host"] == "preview.example.com"
                && body["creator_id"] == 42
                && body["allow_private"] == true
        ));
    }

    #[test]
    fn preview_form_keeps_save_lit_for_blank_fields_and_requires_two_step_remove() {
        let personal = path(false, "me/web");
        let mut state = State {
            fixture: true,
            ready: true,
            developer: true,
            ..State::default()
        };
        state.edits.insert(OPEN.into(), TextEdit::new(&personal));
        state.panel_cache.insert(
            personal.clone(),
            json!({
                "provider": {
                    "environment": "",
                    "host": "",
                    "creator_id": null,
                    "allow_private": false,
                }
            }),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| form(s, &crate::theme::kit(false), false, "me/web", false).unwrap_or_else(col),
            (460.0, 420.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Save stays lit when fields are blank and focuses the first missing field.
        let save_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&format!("{personal}-save")))
            .unwrap();
        assert!(!save_el.disabled);
        let (sx, sy) = rt.find(&format!("{personal}-save")).unwrap();
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(rt.state.actions.is_empty());
        assert!(rt.state.edits[&format!("{personal}-environment")].focused);

        // First click on Remove reveals inline confirmation without dispatching Delete.
        let (rx, ry) = rt.find(&format!("{personal}-remove")).unwrap();
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(rt.state.actions.is_empty());
        assert!(rt.find(&format!("{personal}-remove-cancel")).is_some());
        let (cx, cy) = rt.find(&format!("{personal}-remove-confirm")).unwrap();
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Team {
                path: asked,
                change: TeamChange::Delete,
                ..
            }] if asked == &personal
        ));
    }
}
