use super::*;
use crate::model::{TeamChange, TeamReply};
use crate::theme::FocusHalo as _;
use crate::view::{icons, menu, panels};
use serde_json::json;
use std::rc::Rc;

const MAX_VISIBLE_DISABLED_CONNECTORS: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Home,
    Node,
    Files,
    Sharing,
    Approvals,
    Quota,
    Connectors,
    Ssh,
    Computer,
    Channels,
    Development,
    Grants,
    Processes,
}

impl Page {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Home => "权限和连接",
            Self::Node => "执行节点",
            Self::Files => "文件权限",
            Self::Sharing => "共享给",
            Self::Approvals => "批准方式",
            Self::Quota => "运行与配额",
            Self::Connectors => "应用连接",
            Self::Ssh => "SSH / SFTP",
            Self::Computer => "操作电脑",
            Self::Channels => "消息通道",
            Self::Development => "开发环境",
            Self::Grants => "已授权记录",
            Self::Processes => "还在后台运行",
        }
    }
}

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
        k.c.text_weak
    };
    let hover_ink = if disabled || mode == "never" {
        ink
    } else {
        icons::action_hover_ink(k, ink)
    };
    s.motion.mark_mounted_anchor(APPROVAL_MENU);
    Some(
        row()
            .key(APPROVAL_MENU)
            .role("button")
            .label(format!("{} · {}", tr("批准方式"), tr(caption)))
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
            .focus_halo(k, crate::theme::radius::MD)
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
    let mut list = menu::Menu::new(300.0).raw(
        col()
            .px(8.0)
            .gap(2.0)
            .center_y()
            .child(
                text(tr("批准方式"))
                    .font(font(k, 12.0, 600.0))
                    .color(k.c.text_muted),
            )
            .child(
                text(tr("对整个 Bot 生效"))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted),
            ),
        220.0,
        38.0,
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
/// The open select's menu, mounted over the card.
pub(super) fn layers(s: &State, k: &Kit, bot: &Value) -> Vec<El> {
    let mut layer = Vec::new();
    match s.bot_details.access_page {
        Page::Files | Page::Sharing => {
            security_selects(s, k, bot, 0.0, Some(&mut layer));
        }
        Page::Node | Page::Quota => {
            runtime_selects(s, k, bot, 0.0, Some(&mut layer));
        }
        Page::Approvals => {
            approval_rows(s, k, bot, 0.0, Some(&mut layer));
        }
        _ => {}
    }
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
        "主服务器",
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
    if s.bot_details.access_page == Page::Files {
        let target = id.clone();
        rows.push(select_row(
            "文件",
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
                    if locked(s) {
                        return;
                    }
                    let access = TIERS[index];
                    if access == Access::Full {
                        s.bot_details.confirm = Some(Confirmation::FullAccess);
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
    } else if bot["team"]["role"] == "admin" {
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
            select_w,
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
        let target = id.clone();
        let private = bot["team"]["private"] == true;
        rows.push(line("允许私密聊天", k).child(toggle(
            k,
            "bot-private-chat",
            tr("允许私密聊天"),
            private,
            disabled,
            move |s| change_sharing(s, &target, json!({"private":!private})),
        )));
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
    if s.bot_details.access_page == Page::Node {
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
                rows.push(line("", k).child(panels::small_action(
                    k,
                    "bot-computer-return",
                    "迁回主服务器",
                    disabled || stop_pending,
                    move |s| {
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
                    },
                )));
            }
        } else if moves(s, bot) {
            rows.push(select_row(
                "运行在",
                k,
                select_w,
                runs_on(
                    s,
                    k,
                    bot,
                    disabled || bot["folder_move"]["status"] == "copying",
                    layer.as_deref_mut(),
                ),
            ));
            rows.extend(folder_move(s, k, bot, disabled));
        }
    } else if !room {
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
        let catalogue = s.catalogue(Some(&id));
        let on_primary = bot["computer"].is_null();
        let company_models = catalogue["company"] == true;
        let allows_backup = s.moves_bots()
            && (!bot["team"].is_object() || !on_primary)
            && !(company_models && on_primary);
        let allows_vendor_backup = allows_backup && on_primary && !company_models;
        let current_vendor = bot["vendor"].as_str().filter(|v| !v.is_empty());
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
                    let Some(vid) = vendor["id"].as_str().filter(|v| !v.is_empty()) else {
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
                    let display_name = vendor["name"]
                        .as_str()
                        .filter(|n| !n.is_empty())
                        .unwrap_or(vid)
                        .to_owned();
                    others.push((token, display_name));
                }
            }
        }
        let mut preserved_names: Vec<(String, String)> = Vec::new();
        let mut backups: Vec<String> = Vec::new();
        if allows_backup {
            for token in bot["backups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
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
            let names = picks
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
        if slots > 0 {
            // Describe what happens now: with no backup picked, nothing switches yet.
            let hint = if backups.is_empty() {
                tr("选好备用引擎后，额度用完或服务临时异常时会自动切换。")
            } else {
                tr("额度用完或服务临时异常时，按顺序自动切换。")
            };
            rows.push(
                col().w_full().min_w(0.0).padding(8.0).child(
                    muted(hint, k)
                        .key("bot-backup-hint")
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
            );
        }
    }
    rows
}

pub(super) fn moves(s: &State, bot: &Value) -> bool {
    s.can_move_bot(bot)
        && bot["special"].is_null()
        && bot["provider"] != "room"
        && bot.get("members").is_none()
        && bot["market"].is_null()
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
    let computers = s.panel_cache.get(&crate::model::computers_for(bot));
    let target_name = target.map_or_else(
        || tr("主服务器"),
        |id| {
            computers
                .and_then(|list| list["computers"].as_array())
                .into_iter()
                .flatten()
                .find(|computer| computer["id"] == id)
                .and_then(|computer| computer["name"].as_str())
                .unwrap_or(id)
                .to_owned()
        },
    );
    let mut contents = col()
        .w_full()
        .padding(8.0)
        .gap(4.0)
        .key("bot-computer-copy-status")
        .child(muted(format!("{caption} · {target_name}"), k).wrap_anywhere());
    if let Some(error) = moving["error"].as_str().filter(|s| !s.is_empty()) {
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
            panels::small_action(k, "bot-computer-copy-retry", "重试", disabled, move |s| {
                queue(
                    s,
                    BotAction::SetComputer {
                        bot: bot_id.clone(),
                        computer: target.clone(),
                        copy: true,
                    },
                );
            })
            .self_start(),
        );
    }
    Some(contents)
}

fn node_choices(s: &State, bot: &Value) -> (Vec<Option<String>>, Vec<String>, usize) {
    let current = bot["computer"].as_str();
    let mut ids: Vec<Option<String>> = vec![None];
    let mut names = vec![tr("主服务器")];
    let computers = s
        .panel_cache
        .get(&crate::model::computers_for(bot))
        .and_then(|found| found["computers"].as_array());
    let listed = computers.into_iter().flatten().skip(1);
    for computer in listed {
        let Some(id) = computer["id"].as_str() else {
            continue;
        };
        let name = computer["name"].as_str().unwrap_or(id);
        ids.push(Some(id.to_owned()));
        names.push(if crate::model::work_computer_online(computer) {
            name.to_owned()
        } else {
            genmubot_client_core::i18n::t("{0}（不在线）", &[name])
        });
    }
    // One chosen before the list came, or since forgotten, still shows as itself.
    if let Some(id) = current.filter(|id| !ids.iter().any(|known| known.as_deref() == Some(*id))) {
        ids.push(Some(id.to_owned()));
        names.push(if computers.is_none() {
            id.to_owned()
        } else {
            genmubot_client_core::i18n::t("{0}（不在线）", &[id])
        });
    }
    let chosen = ids
        .iter()
        .position(|id| id.as_deref() == current)
        .unwrap_or(0);
    (ids, names, chosen)
}

fn runs_on(s: &State, k: &Kit, bot: &Value, disabled: bool, layer: Option<&mut Vec<El>>) -> El {
    let (ids, names, chosen) = node_choices(s, bot);
    let shown = names.clone();
    super::super::select_sm(
        s,
        k,
        "bot-computer",
        &tr("在哪台电脑上运行"),
        names,
        chosen,
        disabled,
        move |s, index| {
            if index != chosen && !locked(s) {
                s.bot_details.confirm = Some(Confirmation::MoveComputer(
                    ids[index].clone(),
                    shown[index].clone(),
                    true,
                ));
            }
        },
        layer,
    )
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
    let mut items = vec![row().w_full().padding(8.0).child(panels::small_action(
        k,
        "bot-development-readiness",
        if reading {
            "正在处理"
        } else {
            "检查开发环境"
        },
        reading || !s.ready,
        move |s| request_development_readiness(s, &request_path),
    ))];
    if let Some(error) = error(s, &path, k) {
        items.push(error);
    }
    if let Some(report) = report {
        let node = &report["node"];
        if node.is_object() {
            let name = if node["kind"] == "desktop" {
                let name = node["name"]
                    .as_str()
                    .map_or_else(|| tr("工作电脑"), str::to_owned);
                if node["online"] == true {
                    name
                } else {
                    genmubot_client_core::i18n::t("{0}（不在线）", &[&name])
                }
            } else {
                tr("主服务器")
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
                Some(line(name, k).child(muted(tr(status), k)))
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
            k.c.bg_accent.alpha(0.32),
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
                if event.key != rune::Key::Enter || event.mods != rune::Mods::default() {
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
    let name = target["name"].as_str().filter(|name| !name.is_empty())?;
    let address = crate::model::deployment_address(target)?;
    let production = target["production"] == true;
    if !editable {
        let grants = SSH_GRANTS
            .iter()
            .filter(|(field, _)| target[*field] == true)
            .map(|(_, label)| tr(label))
            .collect::<Vec<_>>()
            .join(" · ");
        return Some(
            col()
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(name.to_owned())
                                .font(font(k, 13.0, 600.0))
                                .color(k.c.text_base)
                                .min_w(0.0)
                                .grow(1.0)
                                .wrap_anywhere(),
                        )
                        .children(production.then(|| {
                            crate::view::badge::badge(
                                tr("正式环境"),
                                crate::view::badge::Tone::Warning,
                                k,
                            )
                        })),
                )
                .child(
                    text(address)
                        .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                        .color(k.c.text_muted)
                        .wrap_anywhere(),
                )
                .children((!grants.is_empty()).then(|| {
                    text(grants)
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_weak)
                        .wrap_anywhere()
                })),
        );
    }
    let id = target["id"].as_str().filter(|id| !id.is_empty())?;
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
        .child(
            text(name.to_owned())
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
                .min_w(0.0)
                .grow(1.0)
                .wrap_anywhere(),
        )
        .children(production.then(|| {
            crate::view::badge::badge(tr("正式环境"), crate::view::badge::Tone::Warning, k)
        }))
        .children(
            (!can_command)
                .then(|| crate::view::badge::badge("SFTP", crate::view::badge::Tone::Plain, k)),
        );
    let meta = col()
        .w_full()
        .gap(2.0)
        .child(
            text(identity)
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
        .children((!key_title.is_empty()).then(|| {
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(
                    rune::icon(&panels::icons::SHIELD_CHECK, 14.0)
                        .color(k.c.text_muted)
                        .a11y_hidden(),
                )
                .child(
                    text(key_title.to_owned())
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .min_w(0.0)
                        .grow(1.0)
                        .wrap_anywhere(),
                )
        }));
    let switches = row()
        .w_full()
        .gap(6.0)
        .children(SSH_GRANTS.map(|(field, label)| {
            let path = path.to_owned();
            let id = id.to_owned();
            let label = tr(label);
            let restricted = field == "command" && !can_command;
            let on = !restricted && target[field] == true;
            ssh_grant_chip(
                k,
                format!("bot-ssh-target-{id}-{field}"),
                format!("{name} · {label}"),
                label,
                on,
                disabled || restricted,
                move |s| set_ssh_grant(s, &path, &id, field),
            )
        }));
    Some(
        col()
            .key(format!("bot-ssh-target-{id}"))
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .child(col().w_full().gap(3.0).child(header).child(meta))
            .child(switches)
            .children((!can_command).then(|| {
                text(tr("此连接仅允许 SFTP。"))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere()
            })),
    )
}

fn computer_card(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let mut items = vec![];
    let target = id.clone();
    let computer_use = bot["computer_use"] == true;
    if crate::capabilities::node_computer_use(s) {
        items.push(line("操作电脑", k).child(toggle(
            k,
            "bot-computer-use",
            tr("让它操作电脑上的应用"),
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
        )));
    }

    let section = rows(k, items);
    if computer_use {
        col()
            .w_full()
            .gap(12.0)
            .child(section)
            .child(computers(s, k, &id))
    } else {
        section
    }
}

fn ssh_card(s: &State, k: &Kit, bot: &Value, path: String) -> El {
    let mut section = col().w_full().gap(8.0);
    let disabled = locked(s);
    if let Some(answer) = s.panel_cache.get(&path) {
        let can_manage = manage_ssh(s, answer);
        if let Some(enabled) = answer["ssh_enabled"].as_bool() {
            let target = path.clone();
            let mut ssh_row = line("SSH / SFTP", k);
            if !can_manage {
                ssh_row = ssh_row.child(muted(tr("仅管理员可修改"), k));
            }
            ssh_row = ssh_row.child(toggle(
                k,
                "bot-ssh-toggle",
                tr("SSH / SFTP"),
                enabled,
                disabled || !can_manage,
                move |s| {
                    s.dispatch(Action::Team {
                        path: target.clone(),
                        change: TeamChange::Put(json!({"enabled": !enabled})),
                        reply: TeamReply::ReloadOnError(target.clone()),
                    });
                },
            ));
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
            section =
                section
                    .child(heading("SSH 服务器", k))
                    .children((answer["ssh_enabled"] == false).then(|| {
                        muted(tr("SSH / SFTP 已关闭，以下授权暂不生效。"), k).wrap_anywhere()
                    }))
                    .child(rows(k, entries).key("bot-ssh-deployment"));
        } else {
            section = section.child(muted(tr("未配置"), k));
        }
        if can_manage
            && let Some(id) = bot["id"].as_str()
            && s.hooks.decorators().team_vault_available()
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
            section = section
                .child(muted(tr("请管理员在团队保险箱配置 SSH / SFTP 连接。"), k).wrap_anywhere());
        }
    } else if let Some(err) = error(s, &path, k) {
        section = section.child(err).child(
            button(k, "bot-ssh-retry", tr("重试"), !s.ready, move |s| {
                s.bot_details.errors.remove(&path);
                s.dispatch(Action::ReadPanel(path.clone()));
            })
            .self_start(),
        );
    } else {
        section = section.child(muted(tr("加载中"), k));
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
    let header_controls = row()
        .gap(6.0)
        .center_y()
        .child(
            crate::view::badge::badge(total_grants.to_string(), crate::view::badge::Tone::Plain, k)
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
    let mut section =
        col()
            .key("bot-grants-card")
            .w_full()
            .gap(8.0)
            .child(super::super::panels::heading_with(
                k,
                "已授权记录",
                Some(header_controls),
            ));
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
    if let Some(grants) = tool_grants {
        let lines = grants.iter().enumerate().map(|(index, grant)| {
            let target = id.clone();
            let connector = grant["connector"].as_str().unwrap_or("").to_owned();
            let tool = grant["tool"].as_str().unwrap_or("").to_owned();
            let app = connector_catalog(s, bot)
                .into_iter()
                .flatten()
                .find(|item| item["id"] == connector.as_str())
                .and_then(|item| item["name"].as_str())
                .map_or_else(
                    || {
                        if connector == "permission" {
                            tr("引擎权限")
                        } else {
                            connector.clone()
                        }
                    },
                    genmubot_client_core::i18n::t_server,
                );
            let grant = (connector.clone(), tool.clone());
            let expandable = tool.contains('\n') || tool.chars().count() > 24;
            let open = expandable && s.bot_details.open_tool_grant.as_ref() == Some(&grant);
            let revoke = genmubot_client_core::i18n::t("撤销 {0}", &[&tool]);
            let details = open.then(|| {
                copy(&tool, k)
                    .key(format!("bot-tool-content-{index}"))
                    .w_full()
                    .min_w(0.0)
                    .pb(6.0)
            });
            let toggle = if expandable {
                row()
                    .key(format!("bot-tool-toggle-{index}"))
                    .role("button")
                    .label(tool.clone())
                    .expanded(open)
                    .focusable(true)
                    .min_h(28.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .radius(crate::theme::radius::SM)
                    .hover(crate::theme::hover_fill(k))
                    .focus_halo(k, crate::theme::radius::SM)
                    .child(crate::view::disclosure_chevron(k, open))
                    .child(copy(&tool, k).max_lines(1).grow(1.0).min_w(0.0))
                    .child(
                        muted(app, k)
                            .max_lines(1)
                            .key(format!("bot-tool-app-{index}")),
                    )
                    .on_press(move |s: &mut State| {
                        let current = &mut s.bot_details.open_tool_grant;
                        *current = (current.as_ref() != Some(&grant)).then(|| grant.clone());
                    })
            } else {
                row()
                    .min_h(28.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .child(copy(&tool, k).max_lines(1).grow(1.0).min_w(0.0))
                    .child(
                        muted(app, k)
                            .max_lines(1)
                            .key(format!("bot-tool-app-{index}")),
                    )
            };
            let line = row().gap(8.0).py(2.0).center_y().child(toggle).child(
                button(
                    k,
                    format!("bot-tool-revoke-{index}"),
                    tr("撤销"),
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
            let target = id.clone();
            let connector = grant["connector"].as_str().unwrap_or("").to_owned();
            let tool = grant["tool"].as_str().unwrap_or("").to_owned();
            let thread = grant["thread"]
                .as_str()
                .filter(|t| !t.is_empty())
                .or_else(|| connector.strip_prefix("permission@"))
                .unwrap_or("")
                .to_owned();
            let thread_label = current_bot
                .then(|| {
                    s.threads
                        .iter()
                        .find(|t| t["id"].as_str() == Some(thread.as_str()))
                        .and_then(|t| t["title"].as_str())
                        .filter(|title| !title.is_empty())
                        .map(str::to_owned)
                })
                .flatten()
                .unwrap_or_else(|| {
                    if thread.is_empty() {
                        tr("对话")
                    } else if is_uuid_like(&thread) {
                        tr("历史对话")
                    } else {
                        let short: String = thread.chars().take(8).collect();
                        genmubot_client_core::i18n::t("对话 {0}", &[&short])
                    }
                });
            let grant_key = (connector.clone(), tool.clone());
            let expandable = tool.contains('\n') || tool.chars().count() > 15;
            let open = expandable && s.bot_details.open_tool_grant.as_ref() == Some(&grant_key);
            let revoke = genmubot_client_core::i18n::t("撤销 {0}", &[&tool]);
            let details = open.then(|| {
                copy(&tool, k)
                    .key(format!("bot-thread-grant-content-{index}"))
                    .w_full()
                    .min_w(0.0)
                    .pb(6.0)
            });
            let toggle = if expandable {
                row()
                    .key(format!("bot-thread-grant-toggle-{index}"))
                    .role("button")
                    .label(tool.clone())
                    .expanded(open)
                    .focusable(true)
                    .min_h(28.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .radius(crate::theme::radius::SM)
                    .hover(crate::theme::hover_fill(k))
                    .focus_halo(k, crate::theme::radius::SM)
                    .child(crate::view::disclosure_chevron(k, open))
                    .child(copy(&tool, k).max_lines(1).grow(1.0).min_w(0.0))
                    .child(
                        crate::view::badge::badge(thread_label, crate::view::badge::Tone::Plain, k)
                            .key(format!("bot-thread-grant-thread-{index}")),
                    )
                    .on_press(move |s: &mut State| {
                        let current = &mut s.bot_details.open_tool_grant;
                        *current =
                            (current.as_ref() != Some(&grant_key)).then(|| grant_key.clone());
                    })
            } else {
                row()
                    .min_h(28.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .child(copy(&tool, k).max_lines(1).grow(1.0).min_w(0.0))
                    .child(
                        crate::view::badge::badge(thread_label, crate::view::badge::Tone::Plain, k)
                            .key(format!("bot-thread-grant-thread-{index}")),
                    )
            };
            let line = row().gap(8.0).py(2.0).center_y().child(toggle).child(
                button(
                    k,
                    format!("bot-thread-grant-revoke-{index}"),
                    tr("撤销"),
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

fn item(k: &Kit, page: Page, summary: String, warning: bool) -> El {
    let label = tr(page.title());
    row()
        .key(format!("bot-open-{page:?}").to_ascii_lowercase())
        .w_full()
        .min_w(0.0)
        .min_h(36.0)
        .px(10.0)
        .py(5.0)
        .gap(6.0)
        .center_y()
        .role("button")
        .label(format!("{label} {summary}"))
        .focusable(true)
        .radius(crate::theme::radius::SM)
        .focus_halo(k, crate::theme::radius::SM)
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .child(
            text(label)
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .wrap_anywhere()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(
            text(summary)
                .font(font(k, 12.0, 400.0))
                .color(if warning {
                    k.c.warning.fg
                } else {
                    k.c.text_muted
                })
                .min_w(0.0)
                .max_w(144.0)
                .max_lines(2)
                .truncate()
                .shrink(),
        )
        .child(icons::hover_glyph(
            &icons::CHEVRON_RIGHT,
            14.0,
            1.8,
            [k.c.text_weak, k.c.text_accent],
            false,
        ))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            s.edits.remove(crate::view::SELECT_OPEN);
            s.bot_details.access_page = page;
            s.bot_details.grants_collapsed = false;
            s.bot_details.next_poll = None;
            tx.scroll_to_instant(scroll_key(s), 0.0, 0.0);
            tx.instant();
        })
}

pub(super) fn scroll_key(s: &State) -> &'static str {
    if s.panel.as_deref() == Some("bot-settings") {
        "bot-details-body"
    } else {
        "chat-side-scroll"
    }
}

fn overview(s: &State, k: &Kit, bot: &Value) -> El {
    use genmubot_client_core::i18n::t;
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let room = bot.get("members").is_some();
    let disabled = locked(s);
    let mut items = Vec::new();
    if may_return(s, bot) || moves(s, bot) {
        let (name, warning) = if may_return(s, bot) {
            (
                tr(if bot["node_stop_pending"] == true {
                    "停止待确认"
                } else {
                    "远程执行已暂停"
                }),
                true,
            )
        } else {
            match bot["folder_move"]["status"].as_str() {
                Some("failed") => (tr("复制失败"), true),
                Some("copying") => (tr("正在处理"), false),
                Some("pending") => (tr("等待复制"), false),
                _ => {
                    let (_, mut names, index) = node_choices(s, bot);
                    (names.swap_remove(index), false)
                }
            }
        };
        items.push(item(k, Page::Node, name, warning));
    }
    let (level, limit) = file_level(s, bot);
    let capped = limit.is_some_and(|i| i + 1 < TIERS.len() && level == i);
    items.push(item(k, Page::Files, tr(LEVELS[level]), capped));
    if bot["team"]["role"] == "admin" {
        let scope = bot["team"]["department"].as_str().unwrap_or(panels::NOBODY);
        let name = panels::team_scope_choices(s)
            .into_iter()
            .find(|(id, _)| id == scope)
            .map(|(_, name)| name)
            .unwrap_or_else(|| {
                bot["team"]["department_name"]
                    .as_str()
                    .unwrap_or(scope)
                    .to_owned()
            });
        items.push(item(k, Page::Sharing, name, false));
    }
    if bot["approval_by_operation"].is_object() {
        let mut modes =
            approval_operations(s, &bot["approval_by_operation"]).map(|(_, _, mode)| mode);
        let summary = modes
            .next()
            .filter(|first| modes.all(|mode| mode == *first))
            .map_or("按操作", |mode| APPROVALS[mode].1);
        items.push(item(k, Page::Approvals, tr(summary), false));
    }
    if !room && (!bot["team"].is_object() || (s.moves_bots() && !bot["computer"].is_null())) {
        let summary = if bot["team"].is_object() {
            tr("额度用完时")
        } else {
            format_daily_cap(bot["daily_tokens"].as_u64().filter(|&n| n > 0))
        };
        items.push(item(k, Page::Quota, summary, false));
    }
    let mut page = col().w_full().min_w(0.0).gap(12.0).child(rows(k, items));
    let mut items = Vec::new();
    let selected = connector_selection(s, bot);
    let failed = crate::model::team_connectors_for(bot)
        .is_some_and(|path| s.bot_details.errors.contains_key(&path))
        || s.bot_details
            .errors
            .contains_key(&Resource::Mailboxes(id.clone()).path());
    let unverified = selected.enabled.iter().any(|c| c["status"] != "connected");
    let count = if failed {
        tr("加载失败")
    } else if (selected.available.is_none() && bot["team"].is_object())
        || (selected.boxes.is_none()
            && s.bot_details
                .reading
                .contains(&Resource::Mailboxes(id.clone()).path()))
    {
        tr("加载中")
    } else if selected.total_count == 0 {
        tr("未连接")
    } else {
        t(
            "{0}/{1} 已启用",
            &[
                &selected.enabled_count.to_string(),
                &selected.total_count.to_string(),
            ],
        )
    };
    let count = if unverified && !failed {
        format!("{} · {}", count, tr("尚未验证"))
    } else {
        count
    };
    items.push(item(k, Page::Connectors, count, failed || unverified));
    if crate::capabilities::ssh_deployment(s)
        && let Some(path) = crate::model::team_deployment_for(bot)
    {
        let (caption, warn) = match s.panel_cache.get(&path) {
            None if s.bot_details.errors.contains_key(&path) => (tr("加载失败"), true),
            None => (tr("加载中"), false),
            Some(answer) if answer["ssh_enabled"] == false => (tr("已关闭"), false),
            Some(answer) => {
                let count = answer["deployments"].as_array().map_or(0, Vec::len);
                if count == 0 {
                    (tr("未配置"), true)
                } else {
                    (t("{0} 台服务器", &[&count.to_string()]), false)
                }
            }
        };
        items.push(item(k, Page::Ssh, caption, warn));
    }
    if crate::capabilities::node_computer_use(s) {
        items.push(item(
            k,
            Page::Computer,
            tr(if bot["computer_use"] == true {
                "已允许"
            } else {
                "已关闭"
            }),
            false,
        ));
    }
    if super::channels::supported(bot) {
        let (caption, warn) = super::channels::summary(s, bot);
        items.push(item(k, Page::Channels, caption, warn));
    }
    if !room {
        let target = id.clone();
        let widgets = bot["widgets_enabled"] != false;
        items.push(line("挂件", k).child(toggle(
            k,
            "bot-widgets",
            genmubot_client_core::i18n::t("允许使用 {0}", &[&tr("挂件")]),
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
        )));
    }
    page = page.child(rows(k, items));
    let mut extra = Vec::new();
    if s.developer
        && let Some(path) = crate::model::development_readiness_for(bot)
    {
        let (status, warn) = if s.bot_details.reading.contains(&path) {
            ("正在处理", false)
        } else if s.bot_details.errors.contains_key(&path) {
            ("加载失败", true)
        } else if let Some(report) = current_report(s, bot, &path) {
            if report["status"] == "checked" {
                ("查看详情", false)
            } else {
                ("尚未验证", true)
            }
        } else {
            ("尚未验证", false)
        };
        extra.push(item(k, Page::Development, tr(status), warn));
    }
    let grants: usize = ["computer_grants", "tool_grants", "thread_grants"]
        .iter()
        .filter_map(|key| bot[*key].as_array())
        .map(Vec::len)
        .sum();
    if grants > 0 {
        extra.push(item(k, Page::Grants, grants.to_string(), false));
    }
    if !room {
        let path = Resource::Processes(id).path();
        let count = s
            .panel_cache
            .get(&path)
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if s.bot_details.errors.contains_key(&path) {
            extra.push(item(k, Page::Processes, tr("加载失败"), true));
        } else if count > 0 {
            extra.push(item(k, Page::Processes, count.to_string(), false));
        }
    }
    if !extra.is_empty() {
        page = page.child(rows(k, extra));
    }
    page
}

pub(super) fn view(s: &State, k: &Kit, bot: &Value) -> El {
    let page = s.bot_details.access_page;
    let content = match page {
        Page::Home => overview(s, k, bot),
        Page::Files | Page::Sharing => rows(k, security_selects(s, k, bot, select_width(k), None)),
        Page::Node | Page::Quota => rows(k, runtime_selects(s, k, bot, select_width(k), None)),
        Page::Approvals => rows(k, approval_rows(s, k, bot, select_width(k), None)),
        Page::Connectors => connectors(s, k, bot, connector_selection(s, bot)),
        Page::Ssh if crate::capabilities::ssh_deployment(s) => {
            crate::model::team_deployment_for(bot)
                .map(|path| ssh_card(s, k, bot, path))
                .unwrap_or_else(|| muted(tr("未配置"), k))
        }
        Page::Computer if crate::capabilities::node_computer_use(s) => computer_card(s, k, bot),
        Page::Channels if super::channels::supported(bot) => super::channels::section(s, k, bot),
        Page::Development => {
            development_readiness(s, k, bot).unwrap_or_else(|| muted(tr("尚未验证"), k))
        }
        Page::Grants => grants_card(s, k, bot).unwrap_or_else(|| muted(tr("暂无记录"), k)),
        Page::Processes if bot.get("members").is_none() => {
            processes(s, k, bot["id"].as_str().unwrap_or(""))
                .unwrap_or_else(|| muted(tr("暂无记录"), k))
        }
        _ => muted(tr("不开放"), k),
    };
    col()
        .key(format!("access-{page:?}"))
        .w_full()
        .min_w(0.0)
        .child(content)
        .instant_changes()
}

fn computer_grants<'a>(
    s: &State,
    k: &Kit,
    id: &str,
    grants: impl Iterator<Item = &'a Value>,
    disabled: bool,
) -> El {
    let err = error(s, &Resource::ComputerGrants(id.into()).path(), k);
    let mut list = col().w_full();
    let mut has_prev = false;
    if let Some(err) = err {
        list = list.child(err.px(10.0).py(6.0));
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
        let name = if app == "shell" || app.starts_with("shell:") {
            shell.as_str()
        } else {
            grant["name"].as_str().unwrap_or(&app)
        };
        let revoke = genmubot_client_core::i18n::t("撤销 {0}", &[name]);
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
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(copy(name, k))
                        .child(muted(format!("{computer_name} · {expiry}"), k)),
                )
                .child(
                    button(
                        k,
                        format!("bot-grant-revoke-{index}"),
                        tr("撤销"),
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
        bot["computer_grants"]
            .as_array()
            .into_iter()
            .flatten()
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
                        .child(button(
                            k,
                            "bot-computers-reload",
                            tr("重新读取"),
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
    let listed = found["computers"].as_array().into_iter().flatten();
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
            .child(
                col()
                    .min_w(0.0)
                    .grow(1.0)
                    .child(copy(computer["name"].as_str().unwrap_or(&id), k))
                    .child(muted(status, k)),
            );
        if computer["installed"] == true {
            line = line.child(button(
                k,
                format!("bot-computer-control-{id}"),
                tr(if control == "bot" {
                    "由我接管"
                } else if control == "taking" {
                    "正在停止"
                } else {
                    "交回 Bot"
                }),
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
        if lacks_permission(computer) {
            let target = bot.to_owned();
            let computer_id = id.clone();
            line = line.child(button(
                k,
                format!("bot-computer-permissions-{id}"),
                tr("打开系统权限"),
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
            ));
        }
        items.push(line);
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

struct ConnectorSelection<'a> {
    available: Option<&'a Vec<Value>>,
    known_ids: Vec<String>,
    chosen: Vec<String>,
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
    let known_ids = available
        .into_iter()
        .flatten()
        .filter_map(|item| item["id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let chosen = bot["connectors"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            known_ids
                .iter()
                .filter(|id| !team || !id.starts_with("custom-"))
                .cloned()
                .collect()
        });
    let visible = available.into_iter().flatten().filter(|connector| {
        connector["status"] != "disconnected" && connector["policy"] != "closed"
    });
    let (enabled, disabled): (Vec<&Value>, Vec<&Value>) = visible.partition(|connector| {
        let cid = connector["id"].as_str().unwrap_or("");
        chosen.iter().any(|item| item == cid)
    });
    let mailbox_path = Resource::Mailboxes(id.into()).path();
    let boxes = s.panel_cache.get(&mailbox_path).and_then(Value::as_array);
    let enabled_boxes = boxes
        .into_iter()
        .flatten()
        .filter(|mailbox| mailbox["on"] == true)
        .count();
    let total_boxes = boxes.map_or(0, Vec::len);
    let enabled_count = enabled.len() + enabled_boxes;
    let total_count = enabled.len() + disabled.len() + total_boxes;
    ConnectorSelection {
        available,
        known_ids,
        chosen,
        enabled,
        disabled,
        boxes,
        enabled_count,
        total_count,
    }
}

fn connectors(s: &State, k: &Kit, bot: &Value, selection: ConnectorSelection<'_>) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let disabled = locked(s);
    let team = bot["team"].is_object();
    let ConnectorSelection {
        available,
        known_ids,
        chosen,
        enabled: enabled_connectors,
        disabled: disabled_connectors,
        boxes,
        enabled_count,
        total_count,
    } = selection;
    let mailbox_path = Resource::Mailboxes(id.clone()).path();
    let mut header_end = row().gap(6.0).center_y().flex_wrap().min_w(0.0);
    let mut has_header_end = false;
    if total_count > 0 {
        has_header_end = true;
        header_end = header_end.child(
            crate::view::badge::badge(
                genmubot_client_core::i18n::t(
                    "{0}/{1} 已启用",
                    &[&enabled_count.to_string(), &total_count.to_string()],
                ),
                if enabled_count > 0 {
                    crate::view::badge::Tone::Success
                } else {
                    crate::view::badge::Tone::Plain
                },
                k,
            )
            .key("bot-connectors-count"),
        );
    }
    if !team {
        has_header_end = true;
        header_end = header_end.child(super::super::text_link(
            k,
            "bot-open-connections",
            &tr("添加连接"),
            |s| {
                super::super::panels::close(s);
                super::super::market::sheet::open(s, super::super::market::sheet::APPS);
            },
        ));
    }
    let mut section = col().key("bot-connectors-card").w_full().gap(5.0).child(
        super::super::panels::heading_with(k, "应用连接", has_header_end.then_some(header_end)),
    );
    if bot["project_tools_unavailable"] == true {
        section = section.child(
            muted(
                tr("这个 Bot 使用你已有的文件夹，当前引擎无法弹出密钥的安全输入框。请勿把密钥发到聊天里。要填写第三方 API 密钥，请新建一个 Bot，让 Genmubot 为它创建工作目录。"),
                k,
            )
            .key("bot-project-tools-unavailable"),
        );
    }
    let loading = boxes.is_none() && s.bot_details.reading.contains(&mailbox_path);
    let mut pending = loading;
    if let Some(error) = error(s, &mailbox_path, k) {
        let bot = id.clone();
        section = section.child(error).child(
            button(
                k,
                "bot-mailboxes-retry",
                tr("重试"),
                !s.ready || loading,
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
        pending = true;
    }
    if let Some(path) = crate::model::team_connectors_for(bot) {
        if let Some(error) = error(s, &path, k) {
            section = section.child(error).child(
                button(
                    k,
                    "bot-connectors-retry",
                    tr("重试"),
                    !s.ready,
                    move |s| {
                        s.bot_details.errors.remove(&path);
                        s.dispatch(Action::ReadPanel(path.clone()));
                    },
                )
                .self_start(),
            );
            pending = true;
        } else if available.is_none() {
            pending = true;
            section = section.child(muted(tr("正在读取…"), k));
        }
    }
    if total_count == 0 {
        return if loading {
            section.child(muted(tr("加载中"), k))
        } else if pending {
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
        let active = chosen.contains(&cid);
        let initial = chosen.clone();
        let all = known_ids.clone();
        let changed = cid.clone();
        let mut title = col()
            .grow(1.0)
            .min_w(0.0)
            .child(copy(connector["name"].as_str().unwrap_or(&cid), k));
        if connector["status"] != "connected" {
            title = title.child(muted(tr("已保存，未通过验证"), k));
        }
        items.push(line("", k).child(title).child(toggle(
            k,
            format!("bot-connector-{cid}"),
            genmubot_client_core::i18n::t(
                "允许使用 {0}",
                &[connector["name"].as_str().unwrap_or(&cid)],
            ),
            active,
            disabled,
            move |s| {
                let mut next = initial.clone();
                if active {
                    next.retain(|id| id != &changed);
                } else if !next.contains(&changed) {
                    next.push(changed.clone());
                }
                let explicit_custom = team && next.iter().any(|id| id.starts_with("custom-"));
                let connectors = if !explicit_custom
                    && all
                        .iter()
                        .filter(|id| !team || !id.starts_with("custom-"))
                        .all(|id| next.contains(id))
                {
                    None
                } else {
                    Some(next)
                };
                queue(
                    s,
                    BotAction::SetConnectors {
                        bot: target.clone(),
                        connectors,
                    },
                );
            },
        )));
        // Like an agent app's auto-fix: news on the PRs it linked wakes it. PRs are for developers.
        if cid == "github" && active && crate::capabilities::github_auto_follow(s) {
            let (target, on) = (id.clone(), bot["follow_pulls"] == true);
            items.push(line("自动跟进 PR", k).child(toggle(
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
            )));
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
    let mail_blocked = s.team().is_some_and(|team| team["mail_allowed"] == false);
    for mailbox in boxes.into_iter().flatten() {
        let island = mailbox["island"].as_str().unwrap_or("").to_owned();
        let target = id.clone();
        let on = mailbox["on"] == true;
        let mut mailbox_row = line(mailbox["address"].as_str().unwrap_or(""), k);
        if mail_blocked {
            mailbox_row = mailbox_row.child(muted(tr("公司未开放邮箱"), k));
        }
        items.push(mailbox_row.child(toggle(
            k,
            format!("bot-mailbox-{island}"),
            tr("允许使用邮箱"),
            on,
            disabled || mail_blocked,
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
        )));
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
    let mut rows =
        vec![
            line("仓库", k).child(button(k, "bot-github-repos", summary, false, move |s| {
                s.bot_details.repos_open = !s.bot_details.repos_open;
                if s.bot_details.repos_open {
                    crate::view::connector_widget::read_bot_repositories(s, team);
                }
            })),
        ];
    if !s.bot_details.repos_open {
        return rows;
    }
    let names = match crate::view::connector_widget::bot_repositories(s, team) {
        None => return [rows, vec![line("", k).child(muted(tr("正在读取…"), k))]].concat(),
        Some(Err(error)) => return [rows, vec![line("", k).child(muted(error, k))]].concat(),
        Some(Ok(names)) if names.is_empty() => {
            rows.push(line("", k).child(muted(tr("GitHub 连接里还没有仓库"), k)));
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
    let all_row = line("", k)
        .child(copy(tr("全部仓库"), k).grow(1.0).min_w(0.0))
        .child(toggle(
            k,
            "bot-github-repos-all",
            genmubot_client_core::i18n::t("允许使用 {0}", &[&tr("全部仓库")]),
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
        ));
    if oversized {
        rows.push(
            col().w_full().child(all_row).child(
                muted(
                    tr("仓库数量超过 1000 个，请先关闭「全部仓库」后再单独选择。"),
                    k,
                )
                .px(10.0)
                .pb(6.0),
            ),
        );
    } else if at_limit {
        rows.push(
            col().w_full().child(all_row).child(
                muted(
                    tr("最多可单独选择 1000 个仓库，如需全部访问请开启「全部仓库」。"),
                    k,
                )
                .px(10.0)
                .pb(6.0),
            ),
        );
    } else {
        rows.push(all_row);
    }
    for name in names.iter() {
        let on = chosen.as_deref().is_none_or(|list| picks(name, list));
        let full = !on
            && chosen
                .as_ref()
                .is_some_and(|list| list.len() >= MAX_GITHUB_REPOS);
        let (target, all, now, repo) = (id.clone(), names.clone(), chosen.clone(), name.clone());
        let preview = s.developer
            && on
            && if team {
                s.hooks.session().is_team_admin(s)
            } else {
                s.team().is_none()
            };
        rows.push(
            line("", k)
                .child(copy(name.as_str(), k).grow(1.0).min_w(0.0))
                .children(preview.then(|| super::preview::toggle(s, k, team, name)))
                .child(toggle(
                    k,
                    format!("bot-github-repo-{name}"),
                    genmubot_client_core::i18n::t("允许使用 {0}", &[name]),
                    on,
                    disabled || oversized || full,
                    move |s| {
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
                    },
                )),
        );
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
    let mut section = col().w_full().gap(10.0).children(err);
    if items.is_none_or(Vec::is_empty) {
        return Some(section);
    }
    section = section.child(heading("还在后台运行", k));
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
                .child(copy(process["command"].as_str().unwrap_or(""), k).grow(1.0))
                .child(button(
                    k,
                    format!("bot-process-stop-{pid}"),
                    tr("关掉"),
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
}
