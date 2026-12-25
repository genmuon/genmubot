use super::*;
use crate::model::JsonExt;
use crate::model::{TeamChange, TeamReply};
use crate::theme::FocusHalo as _;
use crate::view::{icons, menu, panels, vault};
use serde_json::json;
use std::rc::Rc;

const MAX_VISIBLE_DISABLED_CONNECTORS: usize = 6;

const APPROVALS: [(&str, &str, &str, &rune::Icon); 3] = [
    (
        "ask",
        "每次都问",
        "连接器请求写入时询问。",
        &icons::LIST_CHECKS,
    ),
    (
        "auto",
        "自动",
        "删除、付款或对外发送等操作前询问。",
        &panels::icons::SHIELD_CHECK,
    ),
    (
        "never",
        "不问",
        "跳过普通确认，必需审批照常。",
        &icons::TRIANGLE_ALERT,
    ),
];

fn approval_bot(s: &State) -> Option<&Value> {
    let id = s.selected.as_deref()?;
    s.bots.iter().find(|bot| {
        bot["id"] == id
            && has_side_settings(bot)
            && (!bot["approval_by_operation"].is_object() || bot["approval"].is_string())
            && bot["special"].is_null()
            && bot["provider"] != "room"
    })
}

fn approval_mode(
    bot: &Value,
) -> (
    &'static str,
    &'static str,
    &'static str,
    &'static rune::Icon,
) {
    APPROVALS
        .into_iter()
        .find(|(mode, ..)| bot["approval"] == *mode)
        .unwrap_or(APPROVALS[0])
}

pub(in crate::view) fn composer_approval(s: &State, k: &Kit, size: f32) -> Option<El> {
    let (mode, caption, ..) = approval_mode(approval_bot(s)?);
    let open = s.panel.as_deref() == Some(APPROVAL_MENU);
    let disabled = locked(s);
    let ink = if disabled {
        k.c.text_faint
    } else if mode == "never" {
        k.c.warning.fg
    } else if open {
        k.c.text_accent
    } else {
        k.c.icon_base
    };
    let hover_ink = if disabled || mode == "never" {
        ink
    } else {
        icons::action_hover_ink(k, ink)
    };
    s.motion.mark_mounted_anchor(APPROVAL_MENU);
    let approval_label = format!("{}, {}", tr("批准方式"), tr(caption));
    Some(
        row()
            .key(APPROVAL_MENU)
            .role("button")
            .label(approval_label.clone())
            .help(approval_label)
            .expanded(open)
            .focusable(!disabled)
            .disabled(disabled)
            .size(size, size)
            .center()
            .radius(crate::theme::radius::PILL)
            .fill(if open {
                crate::theme::hover_fill(k)
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(if disabled {
                rune::Color::TRANSPARENT
            } else {
                crate::theme::hover_fill(k)
            })
            .press(if disabled {
                rune::Color::TRANSPARENT
            } else {
                k.c.pressed
            })
            .focus_halo(k, crate::theme::radius::PILL)
            .child(
                rune::icon(&panels::icons::SHIELD_CHECK, 20.0)
                    .color(ink)
                    .group_color(hover_ink)
                    .a11y_hidden(),
            )
            .on_drawn_layout_tx(|s: &mut State, rect, tx| {
                s.motion.record_anchor(APPROVAL_MENU, rect);
                tx.live_only();
            })
            .on_press(|s: &mut State| {
                if !locked(s) && approval_bot(s).is_some() {
                    if s.panel.as_deref() == Some(APPROVAL_MENU) {
                        panels::close(s);
                    } else {
                        crate::view::open_panel(s, APPROVAL_MENU, None);
                    }
                }
            }),
    )
}

pub(in crate::view) fn composer_approval_menu(s: &State, k: &Kit) -> Option<menu::Menu> {
    let bot = approval_bot(s)?;
    let id = bot["id"].as_str()?;
    let (current, ..) = approval_mode(bot);
    let mut list = menu::Menu::new(360.0).raw(
        row().px(8.0).child(crate::view::titled(
            k,
            text(tr("批准方式"))
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_muted),
            &tr("对整个 Bot 生效"),
            k.c.text_muted,
        )),
        220.0,
        24.0,
    );
    for (mode, label, detail, glyph) in APPROVALS {
        let id = id.to_owned();
        list = list
            .item(format!("{APPROVAL_MENU}-{mode}"), tr(label), move |s| {
                let Some(bot) = approval_bot(s) else {
                    return;
                };
                if locked(s) || bot["id"] != id {
                    return;
                }
                let changed = approval_mode(bot).0 != mode;
                panels::close(s);
                if changed {
                    queue(
                        s,
                        BotAction::SetApproval {
                            bot: id.clone(),
                            mode: mode.into(),
                        },
                    );
                }
            })
            .icon(glyph)
            .detail(tr(if mode == "auto" && s.team().is_some() {
                "仅对已识别的低风险写入免审批。"
            } else {
                detail
            }))
            .checked(current == mode)
            .disabled(locked(s));
    }
    Some(list)
}

fn toggle(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    label: impl Into<String>,
    checked: bool,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Toggle::new(checked)
        .label(label.into())
        .hide_label()
        .disabled(disabled)
        .on_toggle(press)
        .build(k)
        .key(key)
}
fn switch_line(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    title: impl Into<String>,
    checked: bool,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::view::list_row::switch_row(k, key, title, checked, disabled, press).min_h(32.0)
}
/// The open select's menu, mounted over the card.
pub(super) fn layers(s: &State, k: &Kit, bot: &Value) -> Vec<El> {
    let mut layer = Vec::new();
    if !s.edits.contains_key(crate::view::SELECT_OPEN) {
        return layer;
    }
    runtime_selects(s, k, bot, 0.0, Some(&mut layer));
    approval_rows(s, k, bot, 0.0, Some(&mut layer));
    layer
}

fn approval_operations<'a>(
    s: &State,
    configured: &'a Value,
) -> impl Iterator<Item = (&'static str, &'static str, usize)> + 'a {
    let dev = crate::capabilities::ssh_deployment(s);
    let files_label = if s.team().is_none() {
        "引擎与文件"
    } else {
        "引擎与公司空间"
    };
    [
        ("files", files_label),
        ("github", "GitHub"),
        ("ssh", "SSH / SFTP"),
        ("connectors", "连接器"),
    ]
    .into_iter()
    .filter(move |(operation, _)| dev || !matches!(*operation, "github" | "ssh"))
    .map(move |(operation, label)| {
        let current = APPROVALS
            .iter()
            .position(|(mode, ..)| configured[operation].as_str() == Some(*mode))
            .unwrap_or_default();
        (operation, label, current)
    })
}

fn approval_rows(
    s: &State,
    k: &Kit,
    bot: &Value,
    select_w: f32,
    mut layer: Option<&mut Vec<El>>,
) -> Vec<El> {
    let configured = &bot["approval_by_operation"];
    if !configured.is_object() {
        return Vec::new();
    };
    let id = bot["id"].as_str().unwrap_or_default();
    let modes = APPROVALS.map(|(_, label, ..)| tr(label));
    approval_operations(s, configured)
        .map(|(operation, label, current)| {
            let target = id.to_owned();
            select_row(
                label,
                k,
                select_w,
                super::super::select_sm(
                    s,
                    k,
                    &format!("team-approval-{operation}"),
                    &tr(label),
                    modes.to_vec(),
                    current,
                    locked(s),
                    move |s, index| {
                        if !locked(s) && index != current {
                            queue(
                                s,
                                BotAction::SetOperationApproval {
                                    bot: target.clone(),
                                    operation,
                                    mode: APPROVALS[index].0,
                                },
                            );
                        }
                    },
                    layer.as_deref_mut(),
                ),
            )
        })
        .collect()
}

/// The permission rows share one locale-fitted select width (112–168pt), so all rows stay
/// column-aligned without crushing longer translations or stretching for long computer names.
fn select_width(k: &Kit) -> f32 {
    let face = font(k, 13.0, 400.0);
    let widest = [
        "只读",
        "工作区",
        "完全",
        "每次都问",
        "自动",
        "不问",
        "全公司",
        "不共享",
        "当前工作台",
        "不限",
        "不用",
    ]
    .into_iter()
    .map(|label| rune::text::measure(&tr(label), &[], face, None).0)
    .fold(0.0, f32::max);
    (widest + 38.0).ceil().clamp(112.0, 168.0)
}

fn select_row(title: &str, k: &Kit, width: f32, field: El) -> El {
    line(title, k).child(field.w(width).max_w(168.0).min_w(0.0).shrink())
}

fn change_sharing(s: &mut State, bot: &str, body: Value) {
    if locked(s) {
        return;
    }
    s.dispatch(Action::team_page(
        format!("/team/bots/{bot}/sharing"),
        TeamChange::Put(body),
        "team-bot-sharing",
    ));
}

const TIERS: [Access; 3] = [Access::ReadOnly, Access::Workspace, Access::Full];
const LEVELS: [&str; 3] = ["只读", "工作区", "完全"];

fn file_level(s: &State, bot: &Value) -> (usize, Option<usize>) {
    // A member's company may cap this (Teams permissions): the levels above it are not offered,
    // and a Bot set higher shows the cap, which is what its runs get.
    let limit = bot["file_access_limit"]
        .as_str()
        .or_else(|| s.team().and_then(|team| team["access"].as_str()))
        .and_then(|cap| TIERS.iter().position(|tier| tier.as_str() == cap));
    let offered = limit.map_or(TIERS.len(), |cap| cap + 1);

    let current = bot["access"].as_str().unwrap_or("workspace");
    (
        TIERS
            .iter()
            .position(|tier| tier.as_str() == current)
            .unwrap_or(1)
            .min(offered - 1),
        limit,
    )
}

fn security_selects(
    s: &State,
    k: &Kit,
    bot: &Value,
    select_w: f32,
    mut layer: Option<&mut Vec<El>>,
) -> Vec<El> {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let (selected, limit) = file_level(s, bot);
    let offered = limit.map_or(TIERS.len(), |cap| cap + 1);
    let mut rows = Vec::new();
    if offered == 1 {
        rows.push(
            line("文件权限", k)
                .child(muted(tr("权限上限"), k).min_w(0.0).wrap_anywhere())
                .child(muted(tr(LEVELS[selected]), k).color(k.c.warning.fg)),
        );
    } else {
        let target = id.clone();
        rows.push(select_row(
            "文件权限",
            k,
            select_w,
            super::super::select_sm(
                s,
                k,
                "bot-access",
                &tr("文件权限"),
                LEVELS[..offered].iter().map(|name| tr(name)).collect(),
                selected,
                disabled,
                move |s, index| {
                    if locked(s) || index == selected {
                        return;
                    }
                    let access = TIERS[index];
                    if access == Access::Full {
                        start_confirm(s, Confirmation::FullAccess);
                    } else {
                        queue(
                            s,
                            BotAction::SetAccess {
                                bot: target.clone(),
                                access,
                                intent: Intent::Unconfirmed,
                            },
                        );
                    }
                },
                layer.as_deref_mut(),
            ),
        ));
        if let Some(limit) = limit.filter(|i| *i + 1 < TIERS.len()) {
            rows.push(line("权限上限", k).child(muted(tr(LEVELS[limit]), k)));
        }
    }
    if bot["team"]["role"] == "admin" {
        let scope = bot["team"]["department"].as_str().unwrap_or(panels::NOBODY);
        let mut choices = panels::team_scope_choices(s);
        let current = choices
            .iter()
            .position(|(id, _)| id == scope)
            .unwrap_or_else(|| {
                let title = bot["team"]["department_name"].as_str().unwrap_or(scope);
                choices.push((scope.to_owned(), title.to_owned()));
                choices.len() - 1
            });
        let labels = choices.iter().map(|(_, label)| label.clone()).collect();
        let target = id.clone();
        rows.push(select_row(
            "共享给",
            k,
            168.0,
            super::super::select_sm(
                s,
                k,
                "bot-sharing",
                &tr("共享给"),
                labels,
                current,
                disabled,
                move |s, index| {
                    if index != current {
                        let department = choices[index].0.as_str();
                        let department = (department != panels::NOBODY).then_some(department);
                        change_sharing(s, &target, json!({"department":department}));
                    }
                },
                layer,
            ),
        ));
        rows.extend(panels::team_scope_retry(s, k));
        let target = id;
        let private = bot["team"]["private"] == true;
        rows.push(switch_line(
            k,
            "bot-private-chat",
            tr("允许私密聊天"),
            private,
            disabled,
            move |s| change_sharing(s, &target, json!({"private":!private})),
        ));
    }
    rows
}

fn runtime_selects(
    s: &State,
    k: &Kit,
    bot: &Value,
    select_w: f32,
    mut layer: Option<&mut Vec<El>>,
) -> Vec<El> {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let room = bot.get("members").is_some();
    let mut rows = Vec::new();
    if may_return(s, bot) {
        let stop_pending = bot["node_stop_pending"] == true;
        let caption = if stop_pending {
            "停止待确认"
        } else {
            "远程执行已暂停"
        };
        rows.push(
            line("运行在", k).child(
                muted(tr(caption), k)
                    .key("bot-computer-paused")
                    .min_w(0.0)
                    .wrap_anywhere(),
            ),
        );
        let moving = &bot["folder_move"];
        let status = folder_move(s, k, bot, disabled || stop_pending);
        let needs_return =
            moving["status"] != "copying" && (status.is_none() || !moving["target"].is_null());
        rows.extend(status);
        if needs_return {
            let target = id.clone();
            rows.push(
                line("", k).child(
                    crate::theme::Button::new(tr("迁回当前工作台"))
                        .compact()
                        .disabled(disabled || stop_pending)
                        .on_press(move |s: &mut State| {
                            if s.bots.iter().any(|bot| {
                                bot["id"] == target
                                    && may_return(s, bot)
                                    && bot["node_stop_pending"] != true
                            }) {
                                queue(
                                    s,
                                    BotAction::SetComputer {
                                        bot: target.clone(),
                                        computer: None,
                                        copy: true,
                                    },
                                );
                            }
                        })
                        .build_beside_chat(s, k)
                        .key("bot-computer-return"),
                ),
            );
        }
    } else if moves(s, bot) {
        rows.push(node_row(s, k, bot, select_w, layer.as_deref_mut()));
        rows.extend(folder_move(s, k, bot, disabled));
    }
    rows.extend(security_selects(s, k, bot, select_w, layer.as_deref_mut()));
    if !room {
        let catalogue = s.catalogue(Some(&id));
        let on_primary = bot["computer"].is_null();
        let company_models = catalogue["company"] == true;
        let allows_backup = s.moves_bots()
            && (!bot["team"].is_object() || !on_primary)
            && !(company_models && on_primary);
        if !bot["team"].is_object() {
            let set = bot["daily_tokens"].as_u64().filter(|&v| v > 0);
            let caps = daily_cap_options(set);
            let names = caps.iter().map(|cap| format_daily_cap(*cap)).collect();
            let target = id.clone();
            rows.push(select_row(
                "每天用量",
                k,
                select_w,
                super::super::select_sm(
                    s,
                    k,
                    "bot-cap",
                    &tr("每天用量上限"),
                    names,
                    caps.iter().position(|cap| set == *cap).unwrap_or(0),
                    disabled,
                    move |s, index| {
                        let tokens = caps[index];
                        if tokens == set {
                            return;
                        }
                        queue(
                            s,
                            BotAction::SetDailyTokens {
                                bot: target.clone(),
                                tokens,
                            },
                        )
                    },
                    layer.as_deref_mut(),
                ),
            ));
        }
        let allows_vendor_backup = allows_backup && on_primary && !company_models;
        let current_vendor = bot.str_nonempty("vendor");
        let current_provider = bot["provider"].as_str().unwrap_or("");
        let catalogue_vendors = catalogue["vendors"].as_array();
        let mut others: Vec<(String, String)> = Vec::new();
        if allows_backup {
            // 1. Eligible CLI subscriptions (omit Gemini, which requires a configured Google/Vertex vendor).
            for (provider, name) in [
                (Provider::Codex, "Codex"),
                (Provider::Claude, "Claude Code"),
                (Provider::Cursor, "Grok Build"),
                (Provider::Antigravity, "Antigravity"),
                (Provider::Opencode, "OpenCode"),
            ] {
                if current_vendor.is_some() || current_provider != provider.as_str() {
                    others.push((provider.as_str().to_owned(), name.to_owned()));
                }
            }
            // 2. Eligible saved API / local vendors on the primary personal catalogue.
            if allows_vendor_backup && let Some(vendors) = catalogue_vendors {
                for vendor in vendors {
                    let Some(vid) = vendor.str_nonempty("id") else {
                        continue;
                    };
                    if current_vendor == Some(vid) {
                        continue;
                    }
                    if vendor["error"].as_str().is_some_and(|e| !e.is_empty()) {
                        continue;
                    }
                    let usable = crate::composition::models::vendor_has_credentials(vendor)
                        && crate::composition::models::vendor_has_visible_models(vendor);
                    if !usable {
                        continue;
                    }
                    let token = format!("vendor:{vid}");
                    if others.iter().any(|(existing, _)| existing == &token) {
                        continue;
                    }
                    let display_name = vendor.str_nonempty("name").unwrap_or(vid).to_owned();
                    others.push((token, display_name));
                }
            }
        }
        let mut preserved_names: Vec<(String, String)> = Vec::new();
        let mut backups: Vec<String> = Vec::new();
        if allows_backup {
            for token in bot.list("backups").iter().filter_map(Value::as_str) {
                if backups.len() >= crate::bot_operations::MAX_BACKUPS
                    || backups.iter().any(|existing| existing == token)
                {
                    continue;
                }
                if others.iter().any(|(o, _)| o == token) {
                    backups.push(token.to_owned());
                } else if allows_vendor_backup
                    && let Some(vid) = token.strip_prefix("vendor:").filter(|v| !v.is_empty())
                    && current_vendor != Some(vid)
                {
                    let matched = catalogue_vendors
                        .and_then(|vendors| vendors.iter().find(|v| v["id"].as_str() == Some(vid)));
                    if catalogue_vendors.is_none() || matched.is_some() {
                        let display_name = matched
                            .and_then(|v| v["name"].as_str())
                            .filter(|n| !n.is_empty())
                            .unwrap_or(vid)
                            .to_owned();
                        preserved_names.push((token.to_owned(), display_name));
                        backups.push(token.to_owned());
                    }
                }
            }
        }
        let has_more = backups.len() < crate::bot_operations::MAX_BACKUPS
            && others.iter().any(|(token, _)| !backups.contains(token));
        let slots = (backups.len() + usize::from(has_more)).min(crate::bot_operations::MAX_BACKUPS);
        // One row per backup, tried top to bottom; the next row shows once this one is set.
        for slot in 0..slots {
            let before = backups[..slot].to_vec();
            let current_token = backups.get(slot);
            let preserved_current = current_token
                .filter(|token| !others.iter().any(|(o, _)| o == *token))
                .cloned();
            let picks: Vec<Option<String>> = std::iter::once(None)
                .chain(preserved_current.into_iter().map(Some))
                .chain(
                    others
                        .iter()
                        .filter(|(token, _)| !before.contains(token))
                        .map(|(token, _)| Some(token.clone())),
                )
                .collect();
            let names: Vec<_> = picks
                .iter()
                .map(|pick| match pick {
                    None => tr("不换"),
                    Some(token) => {
                        let name = others
                            .iter()
                            .chain(preserved_names.iter())
                            .find(|(o, _)| o == token)
                            .map_or(token.as_str(), |(_, n)| n.as_str());
                        genmubot_client_core::i18n::t("换成 {0}", &[name])
                    }
                })
                .collect();
            let current = picks
                .iter()
                .position(|pick| pick.as_deref() == current_token.map(String::as_str))
                .unwrap_or(0);
            let (title, label) = if slot == 0 {
                ("额度用完时", "额度用完时换成")
            } else {
                ("再用完时", "再用完时换成")
            };
            let target = id.clone();
            let after = backups[slot..].to_vec();
            rows.push(select_row(
                title,
                k,
                select_w,
                super::super::select_sm(
                    s,
                    k,
                    &format!("bot-backup-{slot}"),
                    &tr(label),
                    names,
                    current,
                    disabled,
                    move |s, index| {
                        if index == current {
                            return;
                        }
                        let mut next = before.clone();
                        if let Some(pick) = &picks[index] {
                            next.push(pick.clone());
                            next.extend(after.iter().skip(1).filter(|p| *p != pick).cloned());
                        }
                        queue(
                            s,
                            BotAction::SetBackups {
                                bot: target.clone(),
                                backups: next,
                            },
                        )
                    },
                    layer.as_deref_mut(),
                ),
            ));
        }
    }
    rows
}

pub(super) fn moves(s: &State, bot: &Value) -> bool {
    s.can_move_bot(bot)
        && bot["special"].is_null()
        && bot["provider"] != "room"
        && bot.get("members").is_none()
}

fn may_return(s: &State, bot: &Value) -> bool {
    bot["can_return_to_server"] == true
        && bot["computer"].is_string()
        && !bot["team"].is_object()
        && s.team().is_some_and(|team| team["guest"] != true)
}

fn folder_move(s: &State, k: &Kit, bot: &Value, disabled: bool) -> Option<El> {
    let moving = &bot["folder_move"];
    let status = moving["status"].as_str()?;
    let caption = match status {
        "pending" => tr("等待复制"),
        "copying" => tr("正在处理"),
        "failed" => tr("复制失败"),
        _ => return None,
    };
    let target = moving["target"].as_str();
    let path = crate::model::computers_for(bot);
    let target_name = target.map_or_else(
        || crate::view::primary_computer(s, &path),
        |id| {
            s.work_computers(&path)
                .find(|(node, ..)| *node == id)
                .map_or(id, |(_, name, _)| name)
                .to_owned()
        },
    );
    let mut contents = col()
        .w_full()
        .padding(8.0)
        .gap(4.0)
        .key("bot-computer-copy-status")
        .child(muted(format!("{caption}\u{2003}{target_name}"), k).wrap_anywhere());
    if let Some(error) = moving.str_nonempty("error") {
        let translated = genmubot_client_core::i18n::t_server(error);
        let translated = error
            .rsplit_once('：')
            .and_then(|(_, reason)| {
                translated.strip_suffix(reason).map(|prefix| {
                    format!("{prefix}{}", genmubot_client_core::i18n::t_server(reason))
                })
            })
            .unwrap_or(translated);
        contents = contents.child(muted(translated, k).wrap_anywhere());
    }
    if status != "copying" && (!may_return(s, bot) || target.is_none()) {
        let bot_id = bot["id"].as_str()?.to_owned();
        let target = target.map(str::to_owned);
        contents = contents.child(
            crate::theme::Button::new(tr("重试"))
                .compact()
                .disabled(disabled)
                .on_press(move |s: &mut State| {
                    queue(
                        s,
                        BotAction::SetComputer {
                            bot: bot_id.clone(),
                            computer: target.clone(),
                            copy: true,
                        },
                    );
                })
                .build_beside_chat(s, k)
                .key("bot-computer-copy-retry")
                .self_start(),
        );
    }
    Some(contents)
}

fn node_choices(s: &State, bot: &Value) -> (Vec<Option<String>>, Vec<String>, usize) {
    let current = bot["computer"].as_str();
    let mut ids: Vec<Option<String>> = vec![None];
    let path = crate::model::computers_for(bot);
    let mut names = vec![crate::view::primary_computer(s, &path)];
    for (id, name, online) in s.work_computers(&path) {
        ids.push(Some(id.to_owned()));
        names.push(crate::view::computer_name(name, online));
    }
    // A saved choice stays visible while the list loads or after a device disappears.
    if let Some(id) = current.filter(|id| !ids.iter().any(|known| known.as_deref() == Some(*id))) {
        ids.push(Some(id.to_owned()));
        names.push(crate::view::computer_name(id, s.computers(&path).is_none()));
    }
    let chosen = ids
        .iter()
        .position(|id| id.as_deref() == current)
        .unwrap_or(0);
    (ids, names, chosen)
}

fn node_row(s: &State, k: &Kit, bot: &Value, width: f32, layer: Option<&mut Vec<El>>) -> El {
    let (ids, names, chosen) = node_choices(s, bot);
    if names.len() == 1 {
        return line("运行在", k).child(muted(names[0].clone(), k).min_w(0.0).wrap_anywhere());
    }
    let shown = names.clone();
    let field = super::super::select_sm(
        s,
        k,
        "bot-computer",
        &tr("在哪台电脑上运行"),
        names,
        chosen,
        locked(s) || bot["folder_move"]["status"] == "copying",
        move |s, index| {
            if index != chosen && !locked(s) {
                start_confirm(
                    s,
                    Confirmation::MoveComputer(ids[index].clone(), shown[index].clone(), true),
                );
            }
        },
        layer,
    );
    select_row("运行在", k, width, field)
}

pub(in crate::view) fn request_development_readiness(s: &mut State, path: &str) {
    if !s.ready || !s.bot_details.reading.insert(path.to_owned()) {
        return;
    }
    s.panel_cache.remove(path);
    s.bot_details.errors.remove(path);
    s.dispatch(Action::ReadPanel(path.to_owned()));
}

fn current_report<'a>(s: &'a State, bot: &Value, path: &str) -> Option<&'a Value> {
    s.panel_cache.get(path).filter(|report| {
        report["status"] == "moving" || report["assigned_computer"] == bot["computer"]
    })
}

pub(in crate::view) fn development_readiness(s: &State, k: &Kit, bot: &Value) -> Option<El> {
    if !s.developer {
        return None;
    }
    let path = crate::model::development_readiness_for(bot)?;
    let reading = s.bot_details.reading.contains(&path);
    let report = current_report(s, bot, &path);
    let request_path = path.clone();
    let mut items = vec![row().w_full().padding(8.0).child(panels::beside_chat(
        s,
        k,
        rune_kit::ButtonVariant::Neutral,
        "bot-development-readiness",
        if reading {
            "正在处理"
        } else {
            "检查开发环境"
        },
        reading || !s.ready,
        move |s| request_development_readiness(s, &request_path),
    ))];
    if let Some(error) = s.bot_details.errors.get(&path) {
        items.push(super::super::field::field_error(k, error).px(10.0).py(6.0));
    }
    if let Some(report) = report {
        let node = &report["node"];
        if node.is_object() {
            let name = if node["kind"] == "desktop" {
                let name = node["name"]
                    .as_str()
                    .map_or_else(|| tr("工作电脑"), str::to_owned);
                crate::view::computer_name(&name, node["online"] == true)
            } else {
                crate::view::primary_computer(s, &crate::model::computers_for(bot))
            };
            items.push(line("执行节点", k).child(muted(name, k).wrap_anywhere()));
            let access = match report["access"].as_str() {
                Some("full") => "完全",
                Some("workspace") => "工作区",
                _ => "只读",
            };
            items.push(line("文件", k).child(muted(tr(access), k)));
            let github = match report["github"].as_str() {
                Some("connected") => "已连接",
                Some("disabled") => "不开放",
                Some("unverified") => "尚未验证",
                _ => "未连接",
            };
            items.push(line("GitHub", k).child(muted(tr(github), k)));
            let repositories = match report["repositories"].as_str() {
                Some("verified") => "已确认可访问",
                Some("partial") => "仅确认部分仓库",
                Some("none") => "没有可访问的仓库",
                Some("disabled") => "不开放",
                _ => "尚未验证",
            };
            items.push(line("仓库", k).child(muted(tr(repositories), k).wrap_anywhere()));
            items.push(
                col().w_full().min_w(0.0).padding(8.0).child(
                    muted(tr("项目依赖尚未验证。"), k)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
            );
        }
        if let Some(tools) = report["tools"].as_array() {
            items.extend(tools.iter().filter_map(|tool| {
                let name = tool["name"].as_str()?;
                let status = if tool["installed"] == true {
                    "已安装"
                } else {
                    "未安装"
                };
                Some(line_raw(name, k).child(muted(tr(status), k)))
            }));
        } else {
            let message = match report["status"].as_str() {
                Some("desktop_not_checked") => "尚未检查这台电脑的开发工具。",
                Some("moving") => "正在复制工作区。完成后再检查。",
                Some("busy") => "主服务器正在执行任务，请稍后重试。",
                _ => "暂时无法检查开发工具。",
            };
            items.push(
                col()
                    .w_full()
                    .min_w(0.0)
                    .padding(8.0)
                    .child(muted(tr(message), k).w_full().min_w(0.0).wrap_anywhere()),
            );
        }
    }
    Some(rows(k, items))
}

const SSH_GRANTS: [(&str, &str); 3] = [("read", "下载"), ("upload", "上传"), ("command", "命令")];

fn manage_ssh(s: &State, answer: &Value) -> bool {
    s.hooks.session().is_team_admin(s) && answer["can_manage_ssh"] == true
}

fn set_ssh_grant(s: &mut State, path: &str, id: &str, grant: &str) {
    if locked(s) {
        return;
    }
    let Some(target) = s
        .panel_cache
        .get(path)
        .filter(|answer| manage_ssh(s, answer))
        .and_then(|answer| answer["available_targets"].as_array())
        .and_then(|targets| targets.iter().find(|target| target["id"] == id))
    else {
        return;
    };
    let can_command = target["can_command"] == true;
    if grant == "command" && !can_command {
        return;
    }
    let mut grants = json!({
        "read": target["read"] == true,
        "upload": target["upload"] == true,
        "command": can_command && target["command"] == true,
    });
    grants[grant] = json!(grants[grant] != true);
    s.dispatch(Action::Team {
        path: format!("{path}/{}", crate::model::segment(id)),
        change: TeamChange::Put(grants),
        reply: TeamReply::ReloadOnError(path.to_owned()),
    });
}

fn ssh_grant_chip(
    k: &Kit,
    key: String,
    a11y_label: String,
    label: String,
    on: bool,
    disabled: bool,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let press = Rc::new(on_press);
    let key_press = press.clone();
    let (fill, ring, ink) = if on {
        (
            crate::theme::accent_wash(k, crate::theme::face_fill(k)),
            crate::theme::accent_line(k, k.c.bg_accent.alpha(0.32)),
            k.c.text_accent,
        )
    } else {
        (
            crate::theme::well_fill(k),
            rune::Color::TRANSPARENT,
            k.c.text_weak,
        )
    };
    let mut chip = row()
        .key(key)
        .role("switch")
        .label(a11y_label)
        .checked(on)
        .focusable(!disabled)
        .disabled(disabled)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .grow(1.0)
        .min_w(0.0)
        .center()
        .radius(crate::theme::radius::SM)
        .fill(fill)
        .border(0.5, ring)
        .focus_halo(k, crate::theme::radius::SM)
        .children(on.then(|| rune::icon(&icons::CHECK, 14.0).color(ink).a11y_hidden()))
        .child(
            text(label)
                .font(font(k, 12.0, 500.0))
                .color(ink)
                .truncate()
                .a11y_hidden(),
        );
    if disabled {
        chip.opacity(0.45)
    } else {
        if !on {
            chip = chip.hover(crate::theme::hover_fill(k));
        }
        chip.on_press(move |s: &mut State| press(s))
            .on_key(move |s: &mut State, event, tx| {
                let activate = matches!(&event.key, rune::Key::Enter)
                    || matches!(&event.key, rune::Key::Text(t) if t == " ");
                if !activate || event.mods != rune::Mods::default() {
                    return false;
                }
                if !tx.key_repeat() {
                    key_press(s);
                }
                true
            })
            .press_scale(0.97)
    }
}

fn ssh_target_row(
    k: &Kit,
    path: &str,
    target: &Value,
    editable: bool,
    disabled: bool,
) -> Option<El> {
    let name = target.str_nonempty("name")?;
    let address = crate::model::deployment_address(target)?;
    let production = target["production"] == true;
    let place = |words: &str| {
        text(words.to_owned())
            .font(crate::theme::tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_muted)
            .wrap_anywhere()
    };
    if !editable {
        let grants = SSH_GRANTS
            .iter()
            .filter(|(field, _)| target[*field] == true)
            .map(|(_, label)| tr(label))
            .collect::<Vec<_>>()
            .join("\u{2003}");
        // Where it is and what the Bot may do there, on the name's own line.
        let said = if grants.is_empty() {
            address
        } else {
            format!("{address}\u{2003}{grants}")
        };
        return Some(
            row()
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(6.0)
                .center_y()
                .child(crate::view::titled_or_under(
                    text(name.to_owned())
                        .font(font(k, 13.0, 600.0))
                        .color(k.c.text_base)
                        .wrap_anywhere(),
                    place(&said),
                ))
                .children(production.then(|| {
                    crate::view::badge::badge(tr("正式环境"), crate::view::badge::Tone::Warning, k)
                })),
        );
    }
    let id = target.str_nonempty("id")?;
    let user = target["user"].as_str().unwrap_or_default();
    let key_title = target["key_title"].as_str().unwrap_or_default();
    let can_command = target["can_command"] == true;
    let identity = if user.is_empty() {
        address
    } else {
        format!("{user}@{address}")
    };
    let header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(crate::view::titled_with(
            k,
            text(name.to_owned())
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
                .wrap_anywhere(),
            &identity,
            place(&identity),
        ))
        .children(production.then(|| {
            crate::view::badge::badge(tr("正式环境"), crate::view::badge::Tone::Warning, k)
        }));
    let meta = (!key_title.is_empty()).then(|| {
        row()
            .w_full()
            .gap(4.0)
            .center_y()
            .child(
                rune::icon(&panels::icons::SHIELD_CHECK, 14.0)
                    .color(k.c.icon_base)
                    .a11y_hidden(),
            )
            .child(
                text(key_title.to_owned())
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .grow(1.0)
                    .wrap_anywhere(),
            )
    });
    let switches = row()
        .w_full()
        .gap(6.0)
        .children(SSH_GRANTS.map(|(field, label)| {
            let path = path.to_owned();
            let id = id.to_owned();
            let label = tr(label);
            let restricted = field == "command" && !can_command;
            let on = !restricted && target[field] == true;
            let chip = ssh_grant_chip(
                k,
                format!("bot-ssh-target-{id}-{field}"),
                format!("{name}, {label}"),
                label,
                on,
                disabled || restricted,
                move |s| set_ssh_grant(s, &path, &id, field),
            );
            if restricted {
                chip.help(tr("此连接仅允许 SFTP。"))
            } else {
                chip
            }
        }));
    Some(
        col()
            .key(format!("bot-ssh-target-{id}"))
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .child(col().w_full().gap(3.0).child(header).children(meta))
            .child(switches),
    )
}

fn ssh_card(s: &State, k: &Kit, bot: &Value, path: String) -> El {
    let mut section = col().w_full().gap(8.0);
    let disabled = locked(s);
    if let Some(answer) = s.panel_cache.get(&path) {
        let can_manage = manage_ssh(s, answer);
        if let Some(enabled) = answer["ssh_enabled"].as_bool() {
            let target = path.clone();
            let ssh_row = if can_manage {
                switch_line(
                    k,
                    "bot-ssh-toggle",
                    tr("SSH / SFTP"),
                    enabled,
                    disabled,
                    move |s| {
                        if locked(s) {
                            return;
                        }
                        s.dispatch(Action::Team {
                            path: target.clone(),
                            change: TeamChange::Put(json!({"enabled": !enabled})),
                            reply: TeamReply::ReloadOnError(target.clone()),
                        });
                    },
                )
            } else {
                line("SSH / SFTP", k)
                    .child(muted(tr("仅管理员可修改"), k))
                    .child(toggle(
                        k,
                        "bot-ssh-toggle",
                        tr("SSH / SFTP"),
                        enabled,
                        true,
                        |_| {},
                    ))
            };
            section = section.child(rows(k, vec![ssh_row]).key("bot-ssh-controls"));
        }
        let available = can_manage
            .then(|| answer["available_targets"].as_array())
            .flatten();
        let entries = available
            .or_else(|| answer["deployments"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|target| ssh_target_row(k, &path, target, available.is_some(), disabled))
            .collect::<Vec<_>>();
        let empty = entries.is_empty();
        if !empty {
            section = section
                .child(heading("SSH 服务器", k))
                .children((answer["ssh_enabled"] == false).then(|| {
                    card(k).child(
                        muted(tr("SSH / SFTP 已关闭，以下授权暂不生效。"), k).wrap_anywhere(),
                    )
                }))
                .child(rows(k, entries).key("bot-ssh-deployment"));
        } else {
            section = section.child(card(k).child(muted(tr("未配置"), k)));
        }
        if can_manage
            && let Some(id) = bot["id"].as_str()
            && s.hooks.policy().team_vault_available
            && crate::view::vault::chat_destination(s, id)
                == Some(crate::view::vault::Destination::Team)
        {
            let target = id.to_owned();
            section = section.child(
                button(
                    k,
                    "bot-ssh-add",
                    tr("配置 SSH / SFTP"),
                    disabled,
                    move |s| {
                        crate::view::vault::open_ssh_form(s, &target);
                    },
                )
                .self_start(),
            );
        } else if empty {
            section =
                section.child(card(k).child(
                    muted(tr("请管理员在团队保险箱配置 SSH / SFTP 连接。"), k).wrap_anywhere(),
                ));
        }
    } else if let Some(err) = error(s, &path, k) {
        section = section.child(err).child(
            super::super::compact_off("bot-ssh-retry", tr("重试"), k, !s.ready, move |s| {
                s.bot_details.errors.remove(&path);
                s.dispatch(Action::ReadPanel(path.clone()));
            })
            .self_start(),
        );
    } else {
        section = section.child(super::super::loading(k));
    }
    section
}

fn grants_card(s: &State, k: &Kit, bot: &Value) -> Option<El> {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let comp_grants = bot["computer_grants"]
        .as_array()
        .filter(|grants| !grants.is_empty());
    let tool_grants = bot["tool_grants"]
        .as_array()
        .filter(|grants| !grants.is_empty());
    let thread_grants = bot["thread_grants"]
        .as_array()
        .filter(|grants| !grants.is_empty());
    let total_grants = comp_grants.map_or(0, Vec::len)
        + tool_grants.map_or(0, Vec::len)
        + thread_grants.map_or(0, Vec::len);
    if total_grants == 0 {
        return None;
    }
    let collapsed = s.bot_details.grants_collapsed;
    let grants_count_label = total_grants.to_string();
    let header_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            text(grants_count_label.clone())
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_muted)
                .label(grants_count_label)
                .key("bot-grants-count"),
        )
        .child(
            super::super::text_link(
                k,
                "bot-grants-toggle",
                &tr(if collapsed { "展开" } else { "收起" }),
                move |s| {
                    s.bot_details.grants_collapsed = !collapsed;
                },
            )
            .expanded(!collapsed),
        );
    let mut section = col()
        .key("bot-grants-card")
        .w_full()
        .gap(8.0)
        .child(panels::heading_with(k, "已授权记录", Some(header_controls)));
    if collapsed {
        return Some(section);
    }
    if let Some(grants) = comp_grants {
        section = section.child(heading("已允许的应用", k)).child(
            crate::theme::card(k).min_w(0.0).child(computer_grants(
                s,
                k,
                &id,
                grants.iter(),
                disabled,
            )),
        );
    }
    let render_grant_row =
        |index: usize, grant: &Value, prefix: &str, max_chars: usize, tag: El| -> El {
            let target = id.clone();
            let connector = grant["connector"].as_str().unwrap_or("").to_owned();
            let tool = grant["tool"].as_str().unwrap_or("").to_owned();
            let grant_key = (connector.clone(), tool.clone());
            let expandable = tool.contains('\n') || tool.chars().count() > max_chars;
            let open = expandable && s.bot_details.open_tool_grant.as_ref() == Some(&grant_key);
            let revoke = genmubot_client_core::i18n::t("撤销 {0}", &[&tool]);
            let details = open.then(|| {
                copy(&tool, k)
                    .key(format!("{prefix}-content-{index}"))
                    .w_full()
                    .min_w(0.0)
                    .pb(6.0)
            });
            let base_row = row().min_h(28.0).grow(1.0).min_w(0.0).gap(6.0).center_y();
            let toggle = if expandable {
                base_row
                    .key(format!("{prefix}-toggle-{index}"))
                    .role("button")
                    .label(tool.clone())
                    .expanded(open)
                    .focusable(true)
                    .radius(crate::theme::radius::SM)
                    .hover(crate::theme::hover_fill(k))
                    .focus_halo(k, crate::theme::radius::SM)
                    .child(crate::view::disclosure_chevron(k, open))
                    .child(copy(&tool, k).max_lines(1).grow(1.0).min_w(0.0))
                    .child(tag)
                    .on_press(move |s: &mut State| {
                        let current = &mut s.bot_details.open_tool_grant;
                        *current =
                            (current.as_ref() != Some(&grant_key)).then(|| grant_key.clone());
                    })
            } else {
                base_row
                    .child(copy(&tool, k).max_lines(1).grow(1.0).min_w(0.0))
                    .child(tag)
            };
            let line = row().gap(8.0).py(2.0).center_y().child(toggle).child(
                super::super::compact_off(
                    format!("{prefix}-revoke-{index}"),
                    tr("撤销"),
                    k,
                    disabled,
                    move |s| {
                        queue(
                            s,
                            BotAction::RevokeToolGrant {
                                bot: target.clone(),
                                connector: connector.clone(),
                                tool: tool.clone(),
                            },
                        )
                    },
                )
                .label(revoke),
            );
            col().child(line).children(details)
        };
    if let Some(grants) = tool_grants {
        let lines = grants.iter().enumerate().map(|(index, grant)| {
            let connector = grant["connector"].as_str().unwrap_or("");
            let app = connector_catalog(s, bot)
                .into_iter()
                .flatten()
                .find(|item| item["id"] == connector)
                .and_then(|item| item["name"].as_str())
                .map_or_else(
                    || {
                        if connector == "permission" {
                            tr("引擎权限")
                        } else {
                            connector.to_owned()
                        }
                    },
                    genmubot_client_core::i18n::t_server,
                );
            let tag = muted(app, k)
                .max_lines(1)
                .key(format!("bot-tool-app-{index}"));
            render_grant_row(index, grant, "bot-tool", 24, tag)
        });
        section = section
            .child(heading("已允许的工具", k))
            .child(crate::view::parts::list_box(
                k,
                "bot-tool-grants",
                5.5,
                lines,
            ));
    }
    if let Some(grants) = thread_grants {
        let current_bot = s.selected.as_deref() == Some(id.as_str());
        let lines = grants.iter().enumerate().map(|(index, grant)| {
            let connector = grant["connector"].as_str().unwrap_or("");
            let thread = grant
                .str_nonempty("thread")
                .or_else(|| connector.strip_prefix("permission@"))
                .unwrap_or("");
            let thread_label = current_bot
                .then(|| {
                    s.threads
                        .iter()
                        .find(|t| t["id"].as_str() == Some(thread))
                        .and_then(|t| t["title"].as_str())
                        .filter(|title| !title.is_empty())
                        .map(str::to_owned)
                })
                .flatten()
                .unwrap_or_else(|| {
                    if thread.is_empty() {
                        tr("对话")
                    } else if is_uuid_like(thread) {
                        tr("历史对话")
                    } else {
                        let short: String = thread.chars().take(8).collect();
                        genmubot_client_core::i18n::t("对话 {0}", &[&short])
                    }
                });
            let tag = muted(thread_label, k).key(format!("bot-thread-grant-thread-{index}"));
            render_grant_row(index, grant, "bot-thread-grant", 15, tag)
        });
        section = section
            .child(heading("仅单次对话允许", k))
            .child(crate::view::parts::list_box(
                k,
                "bot-thread-grants",
                5.5,
                lines,
            ));
    }
    Some(section)
}

pub(super) fn view(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let room = bot.get("members").is_some();
    let disabled = locked(s);
    let select_w = select_width(k);
    let mut page = col().key("access-home").w_full().min_w(0.0).gap(16.0);

    let runtime = runtime_selects(s, k, bot, select_w, None);
    if !runtime.is_empty() {
        page = page.child(rows(k, runtime));
    }

    let approvals = approval_rows(s, k, bot, select_w, None);
    if !approvals.is_empty() {
        page = page.child(
            col()
                .w_full()
                .gap(5.0)
                .child(heading("批准方式", k))
                .child(rows(k, approvals)),
        );
    }

    let mut capabilities = Vec::new();
    if !room {
        let target = id.clone();
        let widgets = bot["widgets_enabled"] != false;
        capabilities.push(switch_line(
            k,
            "bot-widgets",
            tr("挂件"),
            widgets,
            disabled,
            move |s| {
                queue(
                    s,
                    BotAction::SetWidgets {
                        bot: target.clone(),
                        enabled: !widgets,
                    },
                )
            },
        ));
    }
    let computer_use = bot["computer_use"] == true;
    let show_computer = crate::capabilities::node_computer_use(s);
    if show_computer {
        let target = id.clone();
        capabilities.push(switch_line(
            k,
            "bot-computer-use",
            tr("操作电脑"),
            computer_use,
            disabled,
            move |s| {
                queue(
                    s,
                    BotAction::SetComputerUse {
                        bot: target.clone(),
                        enabled: !computer_use,
                    },
                )
            },
        ));
    }
    if !capabilities.is_empty() {
        page = page.child(rows(k, capabilities));
    }
    if show_computer && computer_use {
        page = page.child(computers(s, k, &id));
    }

    if !room {
        page = page.child(connectors(s, k, bot, connector_selection(s, bot)));
    }

    if crate::capabilities::ssh_deployment(s)
        && let Some(path) = crate::model::team_deployment_for(bot)
    {
        page = page.child(
            col()
                .w_full()
                .gap(5.0)
                .child(heading("SSH / SFTP", k))
                .child(ssh_card(s, k, bot, path)),
        );
    }

    if let Some(readiness) = development_readiness(s, k, bot) {
        page = page.child(
            col()
                .w_full()
                .gap(5.0)
                .child(heading("开发环境", k))
                .child(readiness),
        );
    }

    if let Some(grants) = grants_card(s, k, bot) {
        page = page.child(grants);
    }

    if !room && let Some(running) = processes(s, k, &id) {
        page = page.child(
            col()
                .w_full()
                .gap(5.0)
                .child(heading("还在后台运行", k))
                .child(running),
        );
    }

    page.instant_changes()
}

fn computer_grants<'a>(
    s: &State,
    k: &Kit,
    id: &str,
    grants: impl Iterator<Item = &'a Value>,
    disabled: bool,
) -> El {
    let err = s
        .bot_details
        .errors
        .get(&Resource::ComputerGrants(id.into()).path());
    let mut list = col().w_full();
    let mut has_prev = false;
    if let Some(err) = err {
        list = list.child(super::super::field::field_error(k, err).px(10.0).py(6.0));
        has_prev = true;
    }
    let mut grants = grants.peekable();
    if grants.peek().is_none() {
        if has_prev {
            list = list.child(crate::theme::hairline(k));
        }
        return list.child(muted(tr("暂无记录"), k).px(10.0).py(8.0));
    }
    let all_computers = s
        .panel_cache
        .get("/computers")
        .and_then(|value| value["computers"].as_array());
    let desktops = s.online_desktops();
    for (index, grant) in grants.enumerate() {
        if has_prev || index > 0 {
            list = list.child(crate::theme::hairline(k));
        }
        let target = id.to_owned();
        let computer = grant["computer"].as_str().unwrap_or("").to_owned();
        let app = grant["app"].as_str().unwrap_or("").to_owned();
        let shell = tr("运行命令和读写文件");
        let name = if app == "shell" {
            shell
        } else if let Some(member) = app.strip_prefix("shell:").filter(|m| !m.is_empty()) {
            format!("{shell}\u{2003}{member}")
        } else if app.starts_with("shell:") {
            shell
        } else {
            grant["name"].as_str().unwrap_or(&app).to_owned()
        };
        let revoke = genmubot_client_core::i18n::t("撤销 {0}", &[&name]);
        let computer_name = if computer == "mac" {
            tr("这台 Mac")
        } else {
            all_computers
                .into_iter()
                .flatten()
                .find(|item| item["id"].as_str() == Some(computer.as_str()))
                .and_then(|item| item["name"].as_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    desktops
                        .iter()
                        .find(|(id, _)| id == &computer)
                        .map(|(_, name)| name.clone())
                })
                .unwrap_or_else(|| computer.clone())
        };
        let expiry = grant["expires_at"]
            .as_i64()
            .map(|at| genmubot_client_core::i18n::t("{0} 前有效", &[&super::routines::moment(at)]))
            .unwrap_or_else(|| tr("总是允许"));
        list = list.child(
            row()
                .w_full()
                .min_h(32.0)
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .child(crate::view::titled_or_under(
                    copy(name, k),
                    muted(format!("{computer_name}\u{2003}{expiry}"), k),
                ))
                .child(
                    super::super::compact_off(
                        format!("bot-grant-revoke-{index}"),
                        tr("撤销"),
                        k,
                        disabled,
                        move |s| {
                            queue(
                                s,
                                BotAction::RevokeComputerGrant {
                                    bot: target.clone(),
                                    computer: computer.clone(),
                                    app: app.clone(),
                                },
                            )
                        },
                    )
                    .label(revoke),
                ),
        );
    }
    list
}

fn own_computer_grants<'a>(s: &State, bot: &'a Value) -> Option<impl Iterator<Item = &'a Value>> {
    if (!s.bots_loaded && !s.fixture) || !bot["team"].is_object() || bot["members"].is_array() {
        return None;
    }
    let me = s.team()?["me"].as_str()?;
    let app = format!("shell:{me}");
    Some(
        bot.list("computer_grants")
            .iter()
            .filter(move |grant| grant["app"] == app),
    )
}

pub(in crate::view) fn has_team_computer_grants(s: &State, bot: &Value) -> bool {
    own_computer_grants(s, bot)
        .is_some_and(|mut grants| bot["team"]["private"] == true || grants.next().is_some())
}

pub(in crate::view) fn team_computer_grants(s: &State, k: &Kit) -> El {
    let Some(id) = s.selected.as_deref() else {
        return muted(tr("暂无记录"), k);
    };
    let Some(grants) = s
        .bots
        .iter()
        .find(|bot| bot["id"] == id)
        .and_then(|bot| own_computer_grants(s, bot))
    else {
        return muted(tr("暂无记录"), k);
    };
    computer_grants(s, k, id, grants, locked(s))
}

/// Where a computer stands, in the words its row shows.
fn computer_status(computer: &Value) -> &'static str {
    let control = computer["control"].as_str().unwrap_or("bot");
    if control == "taking" {
        "正在停止 Bot 操作，确认停止后再使用电脑"
    } else if control == "human" {
        "你正在控制电脑，所有 Bot 的电脑操作已暂停"
    } else {
        computer_ready(computer)
    }
}

/// Whether a computer can be used at all, whoever holds it.
pub(in crate::view) fn computer_ready(computer: &Value) -> &'static str {
    // Another computer of the owner's says what it lacks only while it is there to say it.
    if computer["id"] != "mac" && computer["online"] != true {
        "不在线"
    } else if computer["os"] == "macos" && computer["installed"] != true {
        "还没装操作助手"
    } else if computer["os"] == "macos" && computer["permissions"].is_null() {
        "助手没有响应"
    } else if computer["os"] == "macos" && computer["permissions"]["accessibility"] != true {
        "还差辅助功能权限"
    } else if computer["os"] == "macos" && computer["permissions"]["screen_recording"] != true {
        "还差录屏与系统录音权限"
    } else if computer["online"] == true {
        "可以使用"
    } else {
        "不在线"
    }
}

/// A Mac whose helper answered, short of a system permission only its owner can give.
pub(in crate::view) fn lacks_permission(computer: &Value) -> bool {
    computer["os"] == "macos"
        && !computer["permissions"].is_null()
        && (computer["permissions"]["accessibility"] != true
            || computer["permissions"]["screen_recording"] != true)
}

fn computers(s: &State, k: &Kit, bot: &str) -> El {
    let disabled = locked(s);
    let err = error(s, "/computers", k);
    let Some(found) = s.panel_cache.get("/computers") else {
        let target = bot.to_owned();
        return col()
            .w_full()
            .gap(5.0)
            .child(heading("电脑", k))
            .children(err)
            .child(rows(
                k,
                vec![
                    row()
                        .w_full()
                        .min_h(32.0)
                        .px(10.0)
                        .py(6.0)
                        .gap(8.0)
                        .center_y()
                        .child(muted(tr("正在读取电脑状态…"), k).grow(1.0).min_w(0.0))
                        .child(super::super::icon_button_off(
                            "bot-computers-reload",
                            tr("重新读取"),
                            &super::super::icons::REFRESH,
                            super::super::panels::HEADING_KEY,
                            k,
                            !s.ready,
                            move |s| {
                                request(
                                    s,
                                    BotAction::ReadComputers {
                                        bot: target.clone(),
                                    },
                                    Resource::Computers,
                                )
                            },
                        )),
                ],
            ));
    };
    // A Linux computer gives the owner its shell (Remote screen); no bot works there. The owner's
    // other Macs and Windows PCs take bots' calls, as this Mac does.
    let for_bots = |computer: &&Value| computer["owner_only"] != true;
    let listed = found.list("computers").iter();
    let mut items = Vec::new();
    for computer in listed.filter(for_bots) {
        let id = computer["id"].as_str().unwrap_or("").to_owned();
        let control = computer["control"].as_str().unwrap_or("bot");
        let target = bot.to_owned();
        let computer_id = id.clone();
        let held = control == "bot";
        let status = tr(computer_status(computer));
        let mut line = row()
            .w_full()
            .min_h(32.0)
            .px(10.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                crate::view::titled_or_under(
                    copy(
                        if id == "mac" {
                            crate::view::primary_computer(s, "/computers")
                        } else {
                            computer["name"].as_str().unwrap_or(&id).to_owned()
                        },
                        k,
                    ),
                    muted(status, k),
                )
                .flex_basis(160.0),
            );
        if computer["installed"] == true {
            line = line.child(super::super::compact_off(
                format!("bot-computer-control-{id}"),
                tr(if control == "bot" {
                    "由我接管"
                } else if control == "taking" {
                    "正在停止"
                } else {
                    "交回 Bot"
                }),
                k,
                disabled || control == "taking",
                move |s| {
                    queue(
                        s,
                        BotAction::SetComputerControl {
                            bot: target.clone(),
                            computer: computer_id.clone(),
                            held,
                        },
                    )
                },
            ));
        }
        items.push(line);
        if lacks_permission(computer) {
            let target = bot.to_owned();
            let computer_id = id.clone();
            let missing_msg = if computer["permissions"]["accessibility"] != true {
                tr("还差辅助功能权限")
            } else {
                tr("还差录屏与系统录音权限")
            };
            items.push(
                row()
                    .w_full()
                    .min_h(32.0)
                    .px(10.0)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .justify_end()
                    .child(muted(missing_msg, k).grow(1.0).flex_basis(160.0).min_w(0.0))
                    .child(super::super::compact_off(
                        format!("bot-computer-permissions-{id}"),
                        tr("打开系统权限"),
                        k,
                        disabled,
                        move |s| {
                            queue(
                                s,
                                BotAction::RequestComputerPermissions {
                                    bot: target.clone(),
                                    computer: computer_id.clone(),
                                },
                            )
                        },
                    )),
            );
        }
    }
    if err.is_none() && items.is_empty() {
        return el();
    }
    col()
        .w_full()
        .gap(5.0)
        .child(heading("电脑", k))
        .children(err)
        .children((!items.is_empty()).then(|| rows(k, items)))
}
fn connector_catalog<'a>(s: &'a State, bot: &Value) -> Option<&'a Vec<Value>> {
    if let Some(path) = crate::model::team_connectors_for(bot) {
        return s.panel_cache.get(&path)?["connectors"].as_array();
    }
    s.boot["connectors"].as_array().or_else(|| {
        s.panel_cache
            .get("/connectors")
            .and_then(|value| value["connectors"].as_array())
    })
}

fn visible_connector(item: &Value) -> bool {
    item["id"].is_string() && item["status"] != "disconnected" && item["policy"] != "closed"
}

// A null list means all on a personal workbench and none on a shared one.
fn all_connectors(bot: &Value) -> bool {
    bot["connectors"].is_null() && !bot["team"].is_object()
}

fn connector_enabled(bot: &Value, id: &str) -> bool {
    all_connectors(bot) || bot.list("connectors").iter().any(|selected| selected == id)
}

pub(in crate::view) fn connector_grant(s: &State, bot: &Value, id: &str) -> Option<bool> {
    connector_catalog(s, bot)?
        .iter()
        .find(|item| item["id"] == id && visible_connector(item))
        .map(|_| connector_enabled(bot, id))
}

// Read the current selection at the time of the click. Keep explicit lists finite, including
// disconnected apps and grants hidden by company policy. Never promote a list to future access.
pub(in crate::view) fn change_connector(
    s: &mut State,
    target: &str,
    team: bool,
    id: &str,
    active: bool,
) {
    let Some(bot) = panels::connections::editable_bot(s, target, team) else {
        return;
    };
    if connector_grant(s, bot, id) != Some(active) {
        return;
    }
    let mut next: Vec<String> = if all_connectors(bot) {
        connector_catalog(s, bot)
            .into_iter()
            .flatten()
            .filter_map(|item| item["id"].as_str().map(str::to_owned))
            .collect()
    } else {
        bot.list("connectors")
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect()
    };
    if active {
        next.retain(|selected| selected != id);
    } else {
        next.push(id.to_owned());
    }
    queue(
        s,
        BotAction::SetConnectors {
            bot: target.to_owned(),
            connectors: Some(next),
        },
    );
}

struct ConnectorSelection<'a> {
    failed: bool,
    loading: bool,
    mail_blocked: bool,
    enabled: Vec<&'a Value>,
    disabled: Vec<&'a Value>,
    boxes: Option<&'a Vec<Value>>,
    enabled_count: usize,
    total_count: usize,
}

fn connector_selection<'a>(s: &'a State, bot: &Value) -> ConnectorSelection<'a> {
    let id = bot["id"].as_str().unwrap_or("");
    let team = bot["team"].is_object();
    let available = connector_catalog(s, bot);
    let (enabled, disabled): (Vec<_>, Vec<_>) = available
        .into_iter()
        .flatten()
        .filter(|item| visible_connector(item))
        .partition(|item| connector_enabled(bot, item["id"].as_str().unwrap_or_default()));
    let mailbox_path = Resource::Mailboxes(id.into()).path();
    let boxes = s.panel_cache.get(&mailbox_path).and_then(Value::as_array);
    let failed = s.bot_details.errors.contains_key(&mailbox_path)
        || crate::model::team_connectors_for(bot)
            .is_some_and(|path| s.bot_details.errors.contains_key(&path));
    let loading = (team && available.is_none())
        || (boxes.is_none() && s.bot_details.reading.contains(&mailbox_path));
    let mail_blocked = s.team().is_some_and(|team| team["mail_allowed"] == false);
    let enabled_boxes = boxes
        .into_iter()
        .flatten()
        .filter(|mailbox| !mail_blocked && mailbox["on"] == true)
        .count();
    let total_boxes = boxes.map_or(0, Vec::len);
    let enabled_count = enabled.len() + enabled_boxes;
    let total_count = enabled.len() + disabled.len() + total_boxes;
    ConnectorSelection {
        failed,
        loading,
        mail_blocked,
        enabled,
        disabled,
        boxes,
        enabled_count,
        total_count,
    }
}

fn can_store_secret(s: &State, id: &str, team: bool) -> bool {
    panels::connections::editable_bot(s, id, team)
        .is_some_and(|bot| bot["project_tools_unavailable"] != true)
        && (!team || (vault::team_vault_available(s) && s.hooks.session().is_team_admin(s)))
        && vault::chat_destination(s, id).is_some()
}

fn connectors(s: &State, k: &Kit, bot: &Value, selection: ConnectorSelection<'_>) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let team = bot["team"].is_object();
    let ConnectorSelection {
        failed,
        loading,
        mail_blocked,
        enabled: enabled_connectors,
        disabled: disabled_connectors,
        boxes,
        enabled_count,
        total_count,
    } = selection;
    let mailbox_path = Resource::Mailboxes(id.clone()).path();
    let mut header_end = row().gap(8.0).center_y().min_w(0.0).flex_wrap();
    let show_count = total_count > 0 && !loading && !failed;
    if show_count {
        let count_label = genmubot_client_core::i18n::t(
            "{0}/{1} 已启用",
            &[&enabled_count.to_string(), &total_count.to_string()],
        )
        .replace('/', "\u{2003}");
        header_end = header_end.child(
            text(count_label.clone())
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_muted)
                .label(count_label)
                .key("bot-connectors-count"),
        );
    }
    let can_connect = panels::connections::can_reconnect(s, team);
    if can_connect {
        let target = id.clone();
        header_end = header_end.child(super::super::text_link(
            k,
            "bot-open-connections",
            &tr("添加连接"),
            move |s| panels::connections::open_for_bot(s, &target, team, None),
        ));
    }
    let can_store = can_store_secret(s, &id, team);
    if can_store {
        let target = id.clone();
        header_end = header_end.child(super::super::text_link(
            k,
            "bot-open-secret",
            &tr("存入保险箱"),
            move |s| {
                if s.bot_details.bot.as_deref() == Some(&target)
                    && can_store_secret(s, &target, team)
                {
                    vault::open_chat_form(s, &target, Some(vault::Kind::Key));
                }
            },
        ));
    }
    let mut section =
        col()
            .key("bot-connectors-card")
            .w_full()
            .gap(5.0)
            .child(panels::heading_with(
                k,
                "应用连接",
                (show_count || can_connect || can_store).then_some(header_end),
            ));
    if bot["project_tools_unavailable"] == true {
        section = section.child(
            crate::view::notice::caution(
                k,
                tr("这个 Bot 使用你已有的文件夹，当前引擎无法弹出密钥的安全输入框。请勿把密钥发到聊天里。要填写第三方 API 密钥，请新建一个 Bot，让 Genmubot 为它创建工作目录。"),
            )
            .key("bot-project-tools-unavailable"),
        );
    }
    if let Some(error) = error(s, &mailbox_path, k) {
        let bot = id.clone();
        section = section.child(error).child(
            super::super::compact_off(
                "bot-mailboxes-retry",
                tr("重试"),
                k,
                !s.ready || s.bot_details.reading.contains(&mailbox_path),
                move |s| {
                    request(
                        s,
                        BotAction::ReadMailboxes { bot: bot.clone() },
                        Resource::Mailboxes(bot.clone()),
                    );
                },
            )
            .self_start(),
        );
    }
    if let Some(path) = crate::model::team_connectors_for(bot)
        && let Some(error) = error(s, &path, k)
    {
        section = section.child(error).child(
            super::super::compact_off(
                "bot-connectors-retry",
                tr("重试"),
                k,
                !s.ready,
                move |s| {
                    s.bot_details.errors.remove(&path);
                    s.dispatch(Action::ReadPanel(path.clone()));
                },
            )
            .self_start(),
        );
    }
    if total_count == 0 {
        return if loading && !failed {
            section.child(super::super::loading(k))
        } else if failed {
            section
        } else {
            section.child(super::super::empty_note(k, "还没有连接器"))
        };
    }
    let overflow = disabled_connectors
        .len()
        .saturating_sub(MAX_VISIBLE_DISABLED_CONNECTORS);
    let expanded = s.bot_details.connectors_expanded;
    let shown_disabled = if overflow > 0 && !expanded {
        &disabled_connectors[..MAX_VISIBLE_DISABLED_CONNECTORS]
    } else {
        &disabled_connectors[..]
    };
    let mut items = Vec::new();
    for connector in enabled_connectors
        .into_iter()
        .chain(shown_disabled.iter().copied())
    {
        let cid = connector["id"].as_str().unwrap_or("").to_owned();
        let target = id.clone();
        let active = connector_enabled(bot, &cid);
        let cname = connector["name"].as_str().unwrap_or(&cid).to_owned();
        let changed = cid.clone();
        if connector["status"] == "connected" {
            items.push(switch_line(
                k,
                format!("bot-connector-{cid}"),
                cname,
                active,
                disabled,
                move |s| {
                    if s.bot_details.bot.as_deref() == Some(&target) {
                        change_connector(s, &target, team, &changed, active);
                    }
                },
            ));
        } else {
            let mut status = row()
                .center_y()
                .flex_wrap()
                .gap(4.0)
                .child(muted(tr("已保存，未通过验证"), k));
            if can_connect {
                let (target, app) = (target.clone(), cid.clone());
                status = status.child(super::super::text_link(
                    k,
                    &format!("bot-reconnect-{cid}"),
                    &tr("重新连接"),
                    move |s| {
                        panels::connections::open_for_bot(s, &target, team, Some(&app));
                    },
                ));
            }
            let title = col()
                .grow(1.0)
                .min_w(0.0)
                .child(copy(&cname, k))
                .child(status);
            items.push(line("", k).child(title).child(toggle(
                k,
                format!("bot-connector-{cid}"),
                genmubot_client_core::i18n::t("允许使用 {0}", &[&cname]),
                active,
                disabled,
                move |s| {
                    if s.bot_details.bot.as_deref() == Some(&target) {
                        change_connector(s, &target, team, &changed, active);
                    }
                },
            )));
        }
        // Like an agent app's auto-fix: news on the PRs it linked wakes it. PRs are for developers.
        if cid == "github" && active && crate::capabilities::github_auto_follow(s) {
            let (target, on) = (id.clone(), bot["follow_pulls"] == true);
            items.push(switch_line(
                k,
                "bot-follow-pulls",
                tr("自动跟进 PR"),
                on,
                disabled,
                move |s| {
                    queue(
                        s,
                        BotAction::SetFollowPulls {
                            bot: target.clone(),
                            enabled: !on,
                        },
                    )
                },
            ));
        }
        if cid == "github" && active && crate::capabilities::github_repos_config(s) {
            items.extend(repositories(s, k, bot, disabled));
        }
    }
    if overflow > 0 {
        let caption = if expanded {
            tr("收起未启用应用")
        } else {
            genmubot_client_core::i18n::t("展开其余 {0} 个未启用应用", &[&overflow.to_string()])
        };
        let more = super::super::text_link(k, "bot-connectors-more", &caption, move |s| {
            s.bot_details.connectors_expanded = !expanded;
        })
        .expanded(expanded);
        items.push(line("", k).child(more));
    }
    for mailbox in boxes.into_iter().flatten() {
        let island = mailbox["island"].as_str().unwrap_or("").to_owned();
        let target = id.clone();
        let on = mailbox["on"] == true;
        let address = mailbox["address"].as_str().unwrap_or("").to_owned();
        if mail_blocked {
            items.push(
                line_raw(&address, k)
                    .child(muted(tr("公司未开放邮箱"), k))
                    .child(toggle(
                        k,
                        format!("bot-mailbox-{island}"),
                        tr("允许使用邮箱"),
                        false,
                        true,
                        |_| {},
                    )),
            );
        } else {
            items.push(switch_line(
                k,
                format!("bot-mailbox-{island}"),
                address,
                on,
                disabled,
                move |s| {
                    queue(
                        s,
                        BotAction::SetMailbox {
                            bot: target.clone(),
                            island: island.clone(),
                            on: !on,
                        },
                    )
                },
            ));
        }
    }
    section.child(rows(k, items))
}
fn is_uuid_like(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}
// The server's github_repos setting caps explicit lists at this length.
const MAX_GITHUB_REPOS: usize = 1000;

/// Repositories: which repositories of its GitHub connection the Bot may use; none chosen is
/// every one. The server keeps its GitHub requests inside them.
fn repositories(s: &State, k: &Kit, bot: &Value, disabled: bool) -> Vec<El> {
    let team = bot["team"].is_object();
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let chosen: Option<Vec<String>> = bot["github_repos"].as_array().map(|repos| {
        repos
            .iter()
            .filter_map(|repo| repo.as_str().map(str::to_owned))
            .collect()
    });
    let summary = match &chosen {
        None => tr("全部仓库"),
        Some(repos) => genmubot_client_core::i18n::t("{0} 个仓库", &[&repos.len().to_string()]),
    };
    let repos_open = s.bot_details.repos_open;
    let repos_label = format!("{}\u{2003}{summary}", tr("仓库"));
    let mut rows = vec![
        crate::view::list_row::states(
            k,
            line("仓库", k)
                .key("bot-github-repos")
                .role("button")
                .label(repos_label)
                .expanded(repos_open)
                .focusable(true)
                .radius(crate::theme::radius::MD)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(muted(summary, k))
                        .child(crate::view::disclosure_chevron(k, repos_open)),
                ),
            false,
        )
        .on_press(move |s: &mut State| {
            s.bot_details.repos_open = !s.bot_details.repos_open;
            if s.bot_details.repos_open {
                crate::view::connector_widget::read_bot_repositories(s, team);
            }
        }),
    ];
    if !s.bot_details.repos_open {
        return rows;
    }
    let names = match crate::view::connector_widget::bot_repositories(s, team) {
        None => return [rows, vec![line("", k).child(muted(tr("正在读取…"), k))]].concat(),
        Some(Err(error)) => {
            let said = super::super::field::field_error(k, error);
            rows.push(line("", k).child(said.grow(1.0).min_w(0.0)));
            return rows;
        }
        Some(Ok(names)) if names.is_empty() => {
            let none = muted(tr("GitHub 连接里还没有仓库"), k);
            rows.push(line("", k).child(none.grow(1.0).min_w(0.0)));
            return rows;
        }
        Some(Ok(names)) => names,
    };
    let picks = |repo: &str, list: &[String]| list.iter().any(|r| r.eq_ignore_ascii_case(repo));
    // Every repository is its own switch: the list read may be incomplete, so ticking every
    // shown one stays a list of those.
    let oversized = chosen.is_none() && names.len() > MAX_GITHUB_REPOS;
    let at_limit = chosen
        .as_ref()
        .is_some_and(|list| list.len() >= MAX_GITHUB_REPOS);
    let chosen = chosen.map(Rc::new);
    let names = Rc::new(names);
    let (target, all) = (id.clone(), names.clone());
    let mut all_row = switch_line(
        k,
        "bot-github-repos-all",
        tr("全部仓库"),
        chosen.is_none(),
        disabled,
        move |s| {
            let repos = s
                .bots
                .iter()
                .find(|b| b["id"] == target.as_str())
                .is_some_and(|b| b["github_repos"].is_null())
                // A large catalog starts with an empty selection instead of
                // submitting more repositories than the server can save.
                .then(|| {
                    if oversized {
                        Vec::new()
                    } else {
                        all.as_ref().clone()
                    }
                });
            queue(
                s,
                BotAction::SetGithubRepos {
                    bot: target.clone(),
                    repos,
                },
            );
        },
    );
    if oversized {
        all_row = all_row.help(tr(
            "仓库数量超过 1000 个，请先关闭「全部仓库」后再单独选择。",
        ));
    } else if at_limit {
        all_row = all_row.help(tr(
            "最多可单独选择 1000 个仓库，如需全部访问请开启「全部仓库」。",
        ));
    }
    rows.push(all_row);
    for name in names.iter() {
        let on = chosen.as_deref().is_none_or(|list| picks(name, list));
        let full = !on && at_limit;
        let (target, all, now, repo) = (id.clone(), names.clone(), chosen.clone(), name.clone());
        let preview = s.developer
            && on
            && if team {
                s.hooks.session().is_team_admin(s)
            } else {
                s.team().is_none()
            };
        let repo_disabled = disabled || oversized || full;
        let limit_help = if oversized {
            Some(tr(
                "仓库数量超过 1000 个，请先关闭「全部仓库」后再单独选择。",
            ))
        } else if full {
            Some(tr(
                "最多可单独选择 1000 个仓库，如需全部访问请开启「全部仓库」。",
            ))
        } else {
            None
        };
        let flip = move |s: &mut State| {
            let mut next = now
                .as_deref()
                .cloned()
                .unwrap_or_else(|| all.as_ref().clone());
            if on {
                next.retain(|r| !r.eq_ignore_ascii_case(&repo));
            } else {
                next.push(repo.clone());
            }
            queue(
                s,
                BotAction::SetGithubRepos {
                    bot: target.clone(),
                    repos: Some(next),
                },
            );
        };
        let mut repo_row = if preview {
            line("", k)
                .child(
                    copy(name.as_str(), k)
                        .grow(1.0)
                        .flex_basis(140.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .flex_wrap()
                        .child(super::preview::toggle(s, k, team, name))
                        .child(toggle(
                            k,
                            format!("bot-github-repo-{name}"),
                            genmubot_client_core::i18n::t("允许使用 {0}", &[name]),
                            on,
                            repo_disabled,
                            flip,
                        )),
                )
        } else {
            switch_line(
                k,
                format!("bot-github-repo-{name}"),
                name.clone(),
                on,
                repo_disabled,
                flip,
            )
        };
        if let Some(help) = limit_help {
            repo_row = repo_row.help(help);
        }
        rows.push(repo_row);
        if preview {
            rows.extend(super::preview::form(s, k, team, name, disabled || s.busy));
        }
    }
    rows
}
fn processes(s: &State, k: &Kit, bot: &str) -> Option<El> {
    let path = Resource::Processes(bot.into()).path();
    let items = s.panel_cache.get(&path).and_then(Value::as_array);
    let err = error(s, &path, k);
    if err.is_none() && items.is_none_or(Vec::is_empty) {
        return None;
    }
    let has_err = err.is_some();
    let section = col().w_full().gap(10.0).children(err);
    if items.is_none_or(Vec::is_empty) {
        return Some(section);
    }
    let mut entries = Vec::new();
    for process in items.into_iter().flatten() {
        let Some(pid) = process["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 0 && *pid <= i32::MAX as u32)
        else {
            continue;
        };
        let target = bot.to_owned();
        entries.push(
            row()
                .w_full()
                .min_h(32.0)
                .px(10.0)
                .py(6.0)
                .center_y()
                .gap(10.0)
                .child(
                    copy(process["command"].as_str().unwrap_or(""), k)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(super::super::compact_off(
                    format!("bot-process-stop-{pid}"),
                    tr("关掉"),
                    k,
                    locked(s),
                    move |s| {
                        queue(
                            s,
                            BotAction::StopProcess {
                                bot: target.clone(),
                                pid,
                            },
                        )
                    },
                )),
        );
    }
    if entries.is_empty() {
        return has_err.then_some(section);
    }
    Some(section.child(rows(k, entries)))
}

fn daily_cap_options(set: Option<u64>) -> Vec<Option<u64>> {
    let mut caps: Vec<Option<u64>> = vec![
        None,
        Some(500_000),
        Some(1_000_000),
        Some(2_000_000),
        Some(5_000_000),
        Some(10_000_000),
        Some(20_000_000),
    ];
    if let Some(custom) = set.filter(|&v| v > 0 && !caps.contains(&Some(v))) {
        caps.push(Some(custom));
        caps[1..].sort_unstable();
    }
    caps
}

fn format_daily_cap(cap: Option<u64>) -> String {
    match cap {
        None => tr("不限"),
        Some(tokens) if tokens < 1_000_000 && tokens.is_multiple_of(1_000) => {
            format!("{}K", tokens / 1_000)
        }
        Some(tokens) if tokens.is_multiple_of(1_000_000) => {
            format!("{}M", tokens / 1_000_000)
        }
        Some(tokens) => crate::view::money::compact(tokens as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_only_ssh_target_is_one_line() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |_: &State, _| {
                let mut target = serde_json::json!({"name":"Tokyo","host":"tokyo.example.invalid","port":22,"production":true});
                for (field, _) in SSH_GRANTS {
                    target[field] = true.into();
                }
                ssh_target_row(&crate::theme::kit(false), "", &target, false, false).unwrap()
            },
            (560., 200.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        let all = rt.elements();
        let words: Vec<_> = all.iter().filter(|e| e.text.is_some()).collect();
        assert_eq!(words.len(), 3, "{words:?}");
        let middle = |r: [f32; 4]| r[1] + r[3] / 2.;
        for word in &words {
            assert!(
                (middle(word.rect) - middle(words[0].rect)).abs() < 1.5,
                "{words:?}"
            );
        }
    }

    #[test]
    fn daily_cap_options_include_expanded_presets_and_preserve_custom_caps() {
        let presets = daily_cap_options(None);
        assert_eq!(
            presets,
            vec![
                None,
                Some(500_000),
                Some(1_000_000),
                Some(2_000_000),
                Some(5_000_000),
                Some(10_000_000),
                Some(20_000_000),
            ]
        );
        let labels: Vec<String> = presets.iter().map(|c| format_daily_cap(*c)).collect();
        assert_eq!(
            labels,
            vec![
                tr("不限"),
                "500K".into(),
                "1M".into(),
                "2M".into(),
                "5M".into(),
                "10M".into(),
                "20M".into()
            ]
        );

        let with_custom = daily_cap_options(Some(3_000_000));
        assert_eq!(
            with_custom,
            vec![
                None,
                Some(500_000),
                Some(1_000_000),
                Some(2_000_000),
                Some(3_000_000),
                Some(5_000_000),
                Some(10_000_000),
                Some(20_000_000),
            ]
        );
        assert_eq!(format_daily_cap(Some(3_000_000)), "3M");
        assert_eq!(format_daily_cap(Some(250_000)), "250K");
        assert_eq!(format_daily_cap(Some(1_500_000)), "1.5M");
    }

    #[test]
    fn ssh_grant_chip_toggles_on_space_and_enter() {
        let state = State::default();
        let mut rt = rune::Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                let on = s.edits.contains_key("ssh-toggled");
                ssh_grant_chip(
                    &k,
                    "ssh-chip".into(),
                    "Server, Read".into(),
                    "Read".into(),
                    on,
                    false,
                    |s| {
                        s.toggle_edit_flag("ssh-toggled");
                    },
                )
            },
            (200.0, 60.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Tab,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Text(" ".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.edits.contains_key("ssh-toggled"));
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.edits.contains_key("ssh-toggled"));
    }
}
