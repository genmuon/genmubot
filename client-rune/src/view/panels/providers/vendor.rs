//! API vendor forms and explicit removal confirmation.
use super::*;
use crate::model::api_address;
use genmubot_client_core::i18n::t;

pub(super) const OPENCODE_CONSOLE: &str = "opencode-console";

pub(super) use crate::composition::models::is_local_preset;

fn default_local_url(id: &str, preset: Option<&Value>) -> &'static str {
    match id {
        "ollama" => "http://127.0.0.1:11434/v1",
        "lmstudio" => "http://127.0.0.1:1234/v1",
        _ => {
            let _ = preset;
            ""
        }
    }
}

const ISOLATED_PRESETS: &str = "个人主服务器上的团队 Bot 只支持 Codex 预设供应商";
pub(super) const STALE: &str = "这台电脑上的是旧的";

pub(super) const SAVE_FIRST: &str = "请先保存更改";

/// Sync references the saved source, never the current form or a dedicated target key.
pub(super) fn pending_changes(s: &State, id: &str) -> bool {
    if s.edits
        .get(&format!("vendor-key-{id}"))
        .is_some_and(|edit| !edit.text.is_empty())
    {
        return true;
    }
    let Some(saved) = s.providers_data()["vendors"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["id"] == id)
    else {
        return true;
    };
    [("name", "name"), ("engine", "engine"), ("url", "base_url")]
        .into_iter()
        .any(|(field, property)| {
            s.edits
                .get(&format!("vendor-{field}-{id}"))
                .is_some_and(|edit| {
                    edit.text.trim() != saved[property].as_str().unwrap_or_default()
                })
        })
}

pub(super) fn error(vendor: &Value) -> Option<String> {
    let error = vendor["error"].as_str().filter(|v| !v.is_empty())?;
    let error = error.strip_suffix("，请手动添加模型").unwrap_or(error);
    Some(genmubot_client_core::i18n::t_server(
        if error == "模型列表为空" {
            "这个地址没有模型列表"
        } else {
            error
        },
    ))
}

pub(super) fn row(
    s: &State,
    k: &Kit,
    vendor: Option<&Value>,
    preset: Option<&Value>,
    providers: &[Value],
    embedded: bool,
    wide: bool,
) -> El {
    let id = preset
        .or(vendor)
        .and_then(|v| v["id"].as_str())
        .unwrap_or("new");
    let engine = preset
        .or(vendor)
        .and_then(|v| v["engine"].as_str())
        .unwrap_or_default();
    let local_preset = preset.or(vendor).is_some_and(is_local_preset);
    let unavailable = if isolated_primary(s) && (engine != "codex" || local_preset) {
        Some(ISOLATED_PRESETS)
    } else if local_preset && !allows_local_presets(s) {
        Some("模型供应商不可用，请重新选择")
    } else {
        (!can_edit_api(s)).then_some(crate::model::NODE_API_UPGRADE)
    };
    let name_key = format!("vendor-name-{id}");
    let engine_key = format!("vendor-engine-{id}");
    let attempt_key = format!("vendor-attempt-{id}");
    let url_key = format!("vendor-url-{id}");
    let key_key = format!("vendor-key-{id}");
    let saved_name = vendor.and_then(|v| v["name"].as_str()).unwrap_or("");
    let saved_url = vendor.and_then(|v| v["base_url"].as_str()).unwrap_or("");
    let is_preset = preset.is_some();
    let direct_api = !is_preset || crate::composition::models::direct_api_engine(engine);
    let cli = providers.iter().find(|p| p["id"] == engine);
    let status = vendor
        .and_then(error)
        .or_else(|| unavailable.map(genmubot_client_core::i18n::t_server))
        .or_else(|| {
            (!direct_api)
                .then(|| cli.filter(|p| p["installed"] != true))
                .flatten()
                .map(|p| {
                    if p["checking"] == true {
                        return tr("正在读取…");
                    }
                    let install = format!(
                        "{} {}",
                        tr("需要先安装"),
                        p["name"].as_str().unwrap_or(engine)
                    );
                    if isolated_primary(s) && !installable(s, p) {
                        format!("{install}\u{2003}{}", tr("个人工作台"))
                    } else {
                        install
                    }
                })
        });
    let failed = vendor
        .and_then(|v| v["error"].as_str())
        .is_some_and(|e| !e.is_empty());
    let stale = !failed && vendor.is_some_and(|v| v["stale"] == true);
    let subtitle = if stale {
        tr(STALE)
    } else {
        status.clone().unwrap_or_else(|| {
            tr(if vendor.is_some() {
                "已连接"
            } else {
                "未配置"
            })
        })
    };
    let mut header_actions = Vec::new();
    if unavailable.is_none()
        && let Some(page) = preset
            .filter(|_| !local_preset)
            .and_then(|p| p["keys_page"].as_str())
            .filter(|v| !v.is_empty())
    {
        let page = page.to_owned();
        header_actions.push(
            button(
                s,
                k,
                &format!("vendor-key-page-{id}"),
                "获取 API Key",
                move |s: &mut State| s.dispatch(Action::OpenUrl(page.clone())),
            )
            .role("link"),
        );
    }
    if unavailable.is_none() && vendor.is_some() && !embedded {
        header_actions.push(more_trigger(k));
    }
    let panel = col().w_full().gap(16.0);
    let mut body = Vec::new();
    if embedded {
        if let Some(text) = status.as_ref() {
            body.push(rune::row().w_full().px(16.0).py(10.0).child(label(text, k)));
        }
    } else {
        let header = head(k, id, None, &subtitle, failed, header_actions);
        body.push(if stale {
            header.key("vendor-stale")
        } else {
            header
        });
    }
    if unavailable.is_some() {
        return if body.is_empty() {
            panel
        } else {
            panel.child(group(k, body))
        };
    }
    let key_value = current(s, &key_key, "");
    let api_id = preset
        .or(vendor)
        .and_then(|v| v["id"].as_str())
        .map(str::to_owned);
    let name = current(s, &name_key, saved_name);
    let url = current(s, &url_key, saved_url);
    let address = api_address(&url);
    let local = address.as_ref().is_some_and(|(_, local)| *local);
    let suggested_name = address.as_ref().and_then(|(url, _)| custom_name(url));
    // A successful save clears the draft. Keep a manual choice scoped to the
    // address that failed, even if the user edits the address before retrying.
    let attempted = s
        .edits
        .get(&attempt_key)
        .is_some_and(|e| e.text == url.trim());
    let manual = !is_preset && (attempted || (failed && url.trim() == saved_url));
    let chosen_engine = if attempted {
        current(s, &engine_key, "")
    } else {
        String::new()
    };
    let has_key = vendor.is_some_and(|v| v["has_key"] == true);
    let target_changed = !is_preset
        && has_key
        && (address.as_ref().is_some_and(|(parsed, _)| {
            parsed.as_str().trim_end_matches('/') != saved_url.trim_end_matches('/')
        }) || (!chosen_engine.is_empty() && chosen_engine != engine));
    let name_too_long = !is_preset && name.trim().chars().count() > 60;
    let valid = if is_preset {
        if local_preset {
            url.trim().is_empty() || local
        } else {
            has_key || !key_value.trim().is_empty()
        }
    } else {
        !name_too_long
            && suggested_name.is_some()
            && (!key_value.trim().is_empty() || (!target_changed && (has_key || local)))
    };
    // What Save still waits for.
    let missing = if valid || local_preset || name_too_long {
        None
    } else if !is_preset && url.trim().is_empty() {
        Some(url_key.clone())
    } else if (is_preset || suggested_name.is_some()) && key_value.trim().is_empty() {
        Some(key_key.clone())
    } else {
        None
    };
    let pressable = !locked(s) && (valid || missing.is_some());
    let save = {
        let computer = s.providers_computer.clone();
        let (name_key, engine_key, url_key, key_key) = (
            name_key.clone(),
            engine_key.clone(),
            url_key.clone(),
            key_key.clone(),
        );
        let (name_base, url_base) = (saved_name.to_owned(), saved_url.to_owned());
        let attempt_key = attempt_key.clone();
        let saved_engine = engine.to_owned();
        move |s: &mut State| {
            if locked(s) || s.providers_computer != computer {
                return;
            }
            if let Some(key) = &missing {
                let secure = *key == key_key;
                crate::view::field::ask_for(s, key, |s| {
                    let edit = s.edits.entry(key.clone()).or_default();
                    edit.set_secure(secure);
                    edit
                });
                return;
            }
            if !valid {
                return;
            }
            let api_key = current(s, &key_key, "");
            let body = if is_preset {
                if local_preset {
                    let url = current(s, &url_key, &url_base).trim().to_owned();
                    if !url.is_empty() && !api_address(&url).is_some_and(|(_, local)| local) {
                        return;
                    }
                    json!({"api_key": "", "base_url": url})
                } else {
                    json!({"api_key": api_key})
                }
            } else {
                let name = current(s, &name_key, &name_base).trim().to_owned();
                let url = current(s, &url_key, &url_base).trim().to_owned();
                let Some(suggested) = api_address(&url).and_then(|(url, _)| custom_name(&url))
                else {
                    return;
                };
                if name.chars().count() > 60 {
                    return;
                }
                let name = if name.is_empty() { suggested } else { name };
                let engine = if s.edits.get(&attempt_key).is_some_and(|e| e.text == url) {
                    current(s, &engine_key, "")
                } else {
                    s.edits.remove(&engine_key);
                    if url == url_base && !failed && api_key.trim().is_empty() {
                        saved_engine.clone()
                    } else {
                        String::new()
                    }
                };
                s.edits.insert(attempt_key.clone(), TextEdit::new(&url));
                let mut form = json!({"name":name,"base_url":url,"api_key":api_key});
                if !engine.is_empty() {
                    form["engine"] = json!(engine);
                }
                form
            };
            s.dispatch(Action::SaveVendor {
                id: api_id.clone(),
                body,
                computer: computer.clone(),
            });
        }
    };
    let submit_field = |input: TextInput| input.on_submit(on_submit(pressable, save.clone()));
    if !is_preset {
        let name_row = form_row(
            "名称",
            field_with(
                s,
                k,
                name_key.clone(),
                "名称",
                saved_name,
                false,
                |input| {
                    submit_field(
                        input.placeholder(suggested_name.clone().unwrap_or_else(|| tr("自动"))),
                    )
                },
            ),
            k,
        );
        if name_too_long {
            body.push(
                col().w_full().child(name_row).child(
                    crate::view::field::field_error(k, tr("名称不能超过 60 个字符"))
                        .px(16.0)
                        .pb(6.0),
                ),
            );
        } else {
            body.push(name_row);
        }
        let url_row = form_row(
            "接口地址",
            field_with(
                s,
                k,
                url_key.clone(),
                "接口地址",
                saved_url,
                false,
                |input| {
                    submit_field(input.placeholder(if wide {
                        "https://api.example.com/v1"
                    } else {
                        "https://…/v1"
                    }))
                },
            ),
            k,
        );
        if !url.trim().is_empty() && suggested_name.is_none() {
            body.push(
                col().w_full().child(url_row).child(
                    crate::view::field::field_error(
                        k,
                        tr("接口地址需以 https:// 开头，或使用本地 http://localhost"),
                    )
                    .px(16.0)
                    .pb(6.0),
                ),
            );
        } else {
            body.push(url_row);
        }
        if manual && (!locked(s) || s.edits.contains_key(&engine_key) || failed) {
            let mut options =
                crate::view::tabs::choices(k, &format!("vendor-engine-group-{id}"), "接口类型");
            for (value, name) in [("", "自动"), ("codex", "OpenAI"), ("claude", "Anthropic")] {
                let field = engine_key.clone();
                let attempt = attempt_key.clone();
                let address = url.trim().to_owned();
                let key = if value.is_empty() { "auto" } else { value };
                options = options.child(crate::view::tabs::choice(
                    k,
                    &format!("vendor-engine-{id}-{key}"),
                    &tr(name),
                    chosen_engine == value,
                    locked(s),
                    move |s: &mut State| {
                        if !locked(s) {
                            s.edits.insert(attempt.clone(), TextEdit::new(&address));
                            s.edits.insert(field.clone(), TextEdit::new(value));
                        }
                    },
                ));
            }
            let choices = rune::row().w_full().child(options);
            body.push(if wide {
                form_row("接口类型", choices, k)
            } else {
                col()
                    .w_full()
                    .px(16.0)
                    .py(8.0)
                    .gap(8.0)
                    .child(label(tr("接口类型"), k))
                    .child(choices)
            });
        }
    }
    let refresh = (has_key || local || local_preset) && vendor.is_some() && !pending_changes(s, id);
    let in_heading = refresh && vendor.is_some_and(|v| choices::listed_models(v).next().is_some());
    let save_label = if refresh {
        "刷新模型"
    } else if local_preset && vendor.is_none() {
        "连接本地模型"
    } else if embedded && !has_key {
        "登录"
    } else {
        "保存"
    };
    let key = format!("vendor-save-{id}");
    // Use the same compact refresh key as the CLI heading when text would crowd the search.
    let label_face = crate::theme::font(k, 12.0, 500.0);
    let label_room = 128.0 / crate::theme::zoom(s).max(1.0);
    let save_btn = if in_heading
        && (!wide || rune::text::measure(&tr(save_label), &[], label_face, None).0 > label_room)
    {
        crate::view::icon_key::icon_key(
            key,
            tr("刷新模型"),
            &crate::view::icons::REFRESH,
            HEADING_KEY,
            k,
            crate::view::icon_key::Look::default().disabled(!pressable),
            save.clone(),
        )
    } else {
        keyed(
            s,
            k,
            &key,
            save_label,
            if refresh {
                ButtonVariant::Ghost
            } else {
                ButtonVariant::Submit
            },
            save.clone(),
        )
        .disabled(!pressable)
    };
    let (mut form_action, model_action) = if in_heading {
        (None, Some(save_btn.help(tr("刷新模型"))))
    } else {
        (Some(settings_default(s, save_btn)), None)
    };
    let inline_save = is_preset && id != "vertex";
    if is_preset && local_preset {
        let placeholder = default_local_url(id, preset);
        let input = field_with(s, k, url_key, "本地地址", saved_url, false, |input| {
            submit_field(input.placeholder(placeholder))
        });
        let local_row = form_row_with_action("本地地址", input, form_action.take(), k);
        if !url.trim().is_empty() && !local {
            body.push(
                col().w_full().child(local_row).child(
                    crate::view::field::field_error(k, tr("本地地址仅支持 localhost 或 127.0.0.1"))
                        .px(16.0)
                        .pb(6.0),
                ),
            );
        } else {
            body.push(local_row);
        }
    } else if id == "vertex" {
        let placeholder = if has_key {
            tr("已保存")
        } else {
            tr("粘贴 Express API Key 或 GCP 服务账号 JSON")
        };
        let key_field = crate::view::vault::key_input(
            s,
            k,
            &key_key,
            &tr("API Key"),
            &placeholder,
            locked(s),
            on_submit(pressable, save),
        );
        body.push(form_row("API Key", key_field, k));
    } else {
        let key_field = field_with(s, k, key_key, "API Key", "", true, |input| {
            let input = if has_key && !target_changed {
                input.placeholder(tr("已保存"))
            } else if id == "google" {
                input.placeholder(tr("粘贴 Google AI Studio API Key"))
            } else {
                input.placeholder(tr("粘贴 API Key"))
            };
            submit_field(input)
        });
        let action = if inline_save {
            form_action.take()
        } else {
            None
        };
        body.push(form_row_with_action("API Key", key_field, action, k));
    }
    if let Some(action) = form_action {
        body.push(
            rune::row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .justify_end()
                .child(action),
        );
    }
    if target_changed && key_value.trim().is_empty() {
        body.push(
            crate::view::field::field_error(
                k,
                genmubot_client_core::i18n::t_server("更换供应商地址时请重新输入 API Key"),
            )
            .px(16.0)
            .pb(6.0),
        );
    }
    if has_key
        && !local_preset
        && !stale
        && !failed
        && id != OPENCODE_CONSOLE
        && let Some(done) = s.edits.get(&format!("vendor-sync-done-{id}"))
        && s.providers_computer
            .as_ref()
            .is_none_or(|target| *target == done.text)
        && !pending_changes(s, id)
    {
        let message = sync_targets(s)
            .find(|(computer, _, _)| *computer == done.text)
            .and_then(|(_, target, _)| target["name"].as_str())
            .filter(|name| !name.trim().is_empty())
            .map_or_else(
                || tr("API Key 已同步"),
                |name| t("API Key 已同步到 {0}", &[name]),
            );
        body.push(
            rune::row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .child(crate::view::notice::success(k, message).key("vendor-sync-done")),
        );
    }
    if embedded && let Some(vendor) = vendor {
        let vid = vendor["id"].as_str().unwrap_or("").to_owned();
        let flag = format!("vendor-confirm-{vid}");
        body.push(
            rune::row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .justify_end()
                .child(danger_button(
                    s,
                    k,
                    &format!("vendor-delete-{vid}"),
                    if is_preset { "移除" } else { "删除" },
                    move |s| {
                        s.edits.insert(flag.clone(), TextEdit::new("on"));
                    },
                )),
        );
    }
    panel.child(group(k, body)).children(
        vendor.and_then(|v| choices::model_section(s, k, v, true, !is_preset, wide, model_action)),
    )
}

pub(super) fn has_sync_targets(s: &State) -> bool {
    sync_targets(s).next().is_some()
}

pub(super) fn open_sync(s: &mut State, id: &str) {
    if locked(s) || s.providers_computer.is_some() || pending_changes(s, id) {
        return;
    }
    cancel_sync(s);
    s.edits.remove(&format!("vendor-sync-done-{id}"));
    s.edits.insert(SYNC.into(), TextEdit::new(id));
    // With a single eligible node there is nothing to choose, so it starts selected.
    let only = {
        let mut eligible_ids = sync_targets(s)
            .filter(|(_, node, _)| supports_sync(s, node, id))
            .map(|(cid, _, _)| cid.to_owned());
        match (eligible_ids.next(), eligible_ids.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        }
    };
    if let Some(only) = only {
        s.edits.insert(SYNC_COMPUTER.into(), TextEdit::new(&only));
    }
}

fn form_row(name: &str, input: El, k: &Kit) -> El {
    form_row_with_action(name, input, None, k)
}

fn form_row_with_action(name: &str, input: El, action: Option<El>, k: &Kit) -> El {
    let control = match action {
        Some(action) => rune::row()
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .justify_end()
            .child(input.grow(1.0).flex_basis(112.0).min_w(0.0))
            .child(action),
        None => input,
    };
    rune::el()
        .w_full()
        .px(16.0)
        .py(8.0)
        .child(crate::view::field::field(k, tr(name), false, control))
}
fn custom_name(url: &url::Url) -> Option<String> {
    Some(url.host_str()?.chars().take(60).collect())
}

pub(super) fn question(s: &State, k: &Kit) -> Option<super::super::Question> {
    let data = s.providers_data();
    let vendor = data["vendors"].as_array().into_iter().flatten().find(|v| {
        v["id"]
            .as_str()
            .is_some_and(|id| s.edits.contains_key(&format!("vendor-confirm-{id}")))
    })?;
    let id = vendor["id"].as_str().unwrap_or("").to_owned();
    let preset = data["presets"]
        .as_array()
        .is_some_and(|items| items.iter().any(|p| p["id"] == vendor["id"]));
    let word = if preset { "移除" } else { "删除" };
    let title = format!("{} {}", tr(word), vendor["name"].as_str().unwrap_or(&id));
    let details = if crate::composition::models::is_gemini_source(vendor) {
        tr("保存的凭据会被删除。使用它的 Bot 需要重新连接此供应商或切换模型。")
    } else if vendor["has_key"] == false || is_local_preset(vendor) {
        tr("用它的 Bot 会回到 CLI 自己的默认模型。")
    } else {
        tr("用它的 Bot 会回到 CLI 自己的默认模型，保存的 Key 也一起删掉。")
    };
    let computer = s.providers_computer.clone();
    let dialog = crate::view::confirm_dialog::Confirm {
        title: &title,
        body: crate::view::confirm_dialog::consequence(k, details),
        confirm: &tr(word),
        danger: true,
        busy: false,
        blocked: locked(s),
        cancel_key: "vendor-delete-cancel",
        confirm_key: "vendor-delete-confirm",
    }
    .build(s, k, cancel, move |s| {
        if !locked(s) && s.providers_computer == computer {
            s.dispatch(Action::DeleteVendor {
                id: id.clone(),
                computer: computer.clone(),
            });
            cancel(s);
        }
    });
    Some(super::super::question(
        s,
        k,
        "vendor-confirmation",
        dialog,
        (400.0, false),
        cancel,
    ))
}

fn cancel(s: &mut State) {
    s.edits.retain(|key, _| !key.starts_with("vendor-confirm-"));
}

const SYNC: &str = "vendor-sync-open";
const SYNC_COMPUTER: &str = "vendor-sync-computer";
const SYNC_KEY: &str = "vendor-sync-node-key";
const SYNC_KEY_LABEL: &str = "执行节点专用 API Key";

fn cancel_sync(s: &mut State) {
    s.edits.remove(SYNC);
    s.edits.remove(SYNC_COMPUTER);
    s.edits.remove(SYNC_KEY);
}

fn sync_targets(s: &State) -> impl Iterator<Item = (&str, &Value, bool)> {
    let members = s
        .panel_cache
        .get(TEAM_SYNC_NODES)
        .and_then(|value| value["nodes"].as_array())
        .into_iter()
        .flatten()
        .filter(|node| {
            s.team().is_some_and(|team| team["admin"] == true)
                && node["personal_provider_sync"] == true
        });
    let member_matches = members.clone();
    let own = s
        .computers("/computers")
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter(|node| s.moves_bots() && work_computer_online(node))
        .filter(move |node| {
            !member_matches
                .clone()
                .any(|member| member["id"] == node["id"])
        });
    members
        .map(|node| (node, true))
        .chain(own.map(|node| (node, false)))
        .filter_map(|(node, dedicated)| Some((node["id"].as_str()?, node, dedicated)))
}

fn supports_sync(s: &State, computer: &Value, vendor: &str) -> bool {
    if matches!(vendor, "ollama" | "lmstudio")
        || s.providers_data()["presets"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|preset| preset["id"] == vendor && is_local_preset(preset))
    {
        return false;
    }
    computer["isolated_primary"] != true
        || s.providers_data()["presets"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|preset| {
                preset["id"] == vendor && preset["engine"] == "codex" && !is_local_preset(preset)
            })
}

fn submit_sync(s: &mut State, vendor: &str) {
    if locked(s)
        || s.providers_computer.is_some()
        || pending_changes(s, vendor)
        || s.edits.get(SYNC).is_none_or(|edit| edit.text != vendor)
    {
        return;
    }
    let Some(selected) = s.edits.get(SYNC_COMPUTER).map(|edit| edit.text.as_str()) else {
        return;
    };
    let Some((computer, _, dedicated)) =
        sync_targets(s).find(|(id, node, _)| *id == selected && supports_sync(s, node, vendor))
    else {
        return;
    };
    let body = if dedicated {
        let Some(key) = s
            .edits
            .get(SYNC_KEY)
            .map(|edit| edit.text.trim())
            .filter(|key| !key.is_empty())
        else {
            return;
        };
        json!({"api_key":key})
    } else {
        json!({})
    };
    let action = Action::ProviderOperation {
        id: vendor.to_owned(),
        operation: "sync-key".into(),
        body,
        computer: Some(computer.to_owned()),
    };
    cancel_sync(s);
    s.dispatch(action);
}

pub(super) fn sync_question(s: &State, k: &Kit) -> Option<super::super::Question> {
    if s.providers_computer.is_some() {
        return None;
    }
    let id = s.edits.get(SYNC)?.text.as_str();
    let vendor = s.providers_data()["vendors"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|vendor| {
            vendor["id"] == id && vendor["has_key"] == true && !is_local_preset(vendor)
        })?;
    let title = t(
        "同步 {0} 的 API Key",
        &[vendor["name"].as_str().unwrap_or(id)],
    );
    let unsaved = pending_changes(s, id);
    let details = tr(if unsaved {
        SAVE_FIRST
    } else {
        "同步会替换目标节点上该供应商的 API Key。"
    });
    let selected = s.edits.get(SYNC_COMPUTER).map(|edit| edit.text.as_str());
    let mut choices = crate::view::tabs::choices(k, "vendor-sync-computers", "执行节点");
    let mut eligible = None;
    let mut has_restricted_node = false;
    let mut has_supported_node = false;
    for (computer_id, computer, dedicated) in sync_targets(s) {
        let supported = supports_sync(s, computer, id);
        has_restricted_node |= !supported;
        has_supported_node |= supported;
        let checked = selected == Some(computer_id) && supported;
        if checked {
            eligible = Some(dedicated);
        }
        let name = computer["name"].as_str().unwrap_or(computer_id);
        let key = format!("vendor-sync-computer-{computer_id}");
        let id = computer_id.to_owned();
        choices = choices.child(crate::view::tabs::choice_on(
            k,
            "vendor-sync-computers",
            &key,
            name,
            checked,
            !supported,
            move |s| {
                if s.edits
                    .get(SYNC_COMPUTER)
                    .is_none_or(|edit| edit.text != id)
                {
                    s.edits.remove(SYNC_KEY);
                    s.edits.insert(SYNC_COMPUTER.into(), TextEdit::new(&id));
                }
            },
        ));
    }
    let controls = crate::view::tabs::HEIGHT + 4.0;
    let choices = rune::row()
        .w_full()
        .child(choices.shrink().min_w(0.0).scroll_x());
    let id = id.to_owned();
    let dedicated = eligible == Some(true);
    let vertex = id == "vertex";
    let blocked = locked(s) || unsaved || eligible.is_none();
    let confirm_sync = {
        let submit_id = id.clone();
        move |s: &mut State| {
            if locked(s) || pending_changes(s, &submit_id) {
                return;
            }
            if dedicated
                && s.edits
                    .get(SYNC_KEY)
                    .is_none_or(|edit| edit.text.trim().is_empty())
            {
                crate::view::field::ask_for(s, SYNC_KEY, |s| {
                    let edit = s.edits.entry(SYNC_KEY.into()).or_default();
                    edit.set_secure(true);
                    edit
                });
                return;
            }
            submit_sync(s, &submit_id);
        }
    };
    let pick_hint = (eligible.is_none() && has_supported_node).then(|| tr("请选择目标节点"));
    let restriction =
        has_restricted_node.then(|| genmubot_client_core::i18n::t_server(ISOLATED_PRESETS));
    let width = 400.0;
    let mut extra_lines = Vec::new();
    if let Some(hint) = &pick_hint {
        extra_lines.push(hint.as_str());
    }
    if let Some(notice) = &restriction {
        extra_lines.push(notice.as_str());
    }
    let measured_details =
        (!extra_lines.is_empty()).then(|| format!("{details}\n{}", extra_lines.join("\n")));
    let dedicated_height = if !dedicated {
        0.0
    } else if vertex {
        // `vault::key_input` uses `auto_grow(1, 8)` at 18pt line height + 16pt well padding + 8pt row padding + 7pt gap.
        196.0
    } else {
        76.0
    };
    let height = crate::view::confirm_dialog::height(
        s,
        k,
        &title,
        measured_details.as_deref().unwrap_or(&details),
        width,
    ) + 7.0
        + controls
        + (extra_lines.len() as f32) * 7.0
        + dedicated_height;
    // What the settings page has room for.
    let clamped = height.min(480.0);
    let body = col()
        .w_full()
        .gap(7.0)
        .child(crate::view::confirm_dialog::consequence(k, details.clone()))
        .child(choices)
        .children(
            pick_hint
                .as_deref()
                .map(|hint| crate::view::confirm_dialog::consequence(k, hint)),
        )
        .children(restriction.as_deref().map(|notice| {
            crate::view::confirm_dialog::consequence(k, notice).key("vendor-sync-node-restriction")
        }))
        .children(dedicated.then(|| {
            let sync_submit = confirm_sync.clone();
            let sync_field = if vertex {
                crate::view::vault::key_input(
                    s,
                    k,
                    SYNC_KEY,
                    &tr(SYNC_KEY_LABEL),
                    &tr("粘贴 Express API Key 或 GCP 服务账号 JSON"),
                    locked(s),
                    on_submit(!blocked, sync_submit),
                )
            } else {
                field_with(s, k, SYNC_KEY.into(), SYNC_KEY_LABEL, "", true, |input| {
                    input.on_submit(on_submit(!blocked, sync_submit))
                })
            };
            form_row(SYNC_KEY_LABEL, sync_field, k)
        }));
    let body = if height > clamped {
        let max_body =
            (clamped - crate::view::confirm_dialog::height(s, k, &title, "", width)).max(80.0);
        crate::view::parts::bare_dialog_scroll(
            k,
            crate::theme::ring_room(body.max_h(max_body + 2.0 * crate::theme::RING).scroll(
                rune::ScrollSpec {
                    stick_bottom: false,
                },
            )),
        )
    } else {
        body
    };
    let dialog = crate::view::confirm_dialog::Confirm {
        title: &title,
        body,
        confirm: &tr("同步"),
        danger: false,
        busy: false,
        blocked,
        cancel_key: "vendor-sync-cancel",
        confirm_key: "vendor-sync-confirm",
    }
    .build(s, k, cancel_sync, confirm_sync);
    Some(super::super::question(
        s,
        k,
        "vendor-sync-dialog",
        dialog,
        (width, false),
        cancel_sync,
    ))
}
