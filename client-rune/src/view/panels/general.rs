//! General preferences.
use crate::model::JsonExt;
use crate::model::{Action, State};
use rune::{El, TextEdit, col, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};

use super::tr;
pub(in crate::view) use crate::view::tabs::{choice_on, choices};

impl State {
    pub(crate) fn owner_avatar_saved(&mut self, avatar: String) {
        self.boot["owner_avatar"] = if avatar.is_empty() {
            Value::Null
        } else {
            Value::String(avatar)
        };
        clear_avatar_editor(self);
    }
}

pub(super) fn clear_avatar_editor(s: &mut State) {
    s.edits.remove("general-avatar-open");
    s.edits.remove("general-avatar");
}

pub(super) fn avatar_editor_open(s: &State) -> bool {
    is_open(s, "general-avatar-open")
}

pub fn label_font(k: &Kit) -> rune::TextStyle {
    crate::theme::font(k, 13.0, 500.0).lh(crate::theme::line(k, 18.2))
}

pub fn label(line: &str, k: &Kit) -> El {
    text(tr(line))
        .font(label_font(k))
        .color(k.c.text_base)
        .wrap()
}

fn group(k: &Kit) -> El {
    crate::theme::card(k)
}

fn divider(k: &Kit) -> El {
    crate::theme::hairline(k)
}

/// The title keeps its own width, up to a column's: a control without room beside that much
/// goes under it, against the far end.
fn setting_row(title: &str, trailing: El, k: &Kit) -> El {
    let (natural, _) = rune::text::measure(&tr(title), &[], label_font(k), None);
    let least = (natural.ceil() + 1.0).min(crate::view::field::label_width(k));
    row()
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .py(3.0)
        .gaps(4.0, 8.0)
        .center_y()
        .justify_end()
        .flex_wrap()
        .child(label(title, k).grow(1.0).flex_basis(least).min_w(0.0))
        .child(trailing)
}

fn switch_row(
    k: &Kit,
    key: &str,
    title: &str,
    checked: bool,
    disabled: bool,
    change: impl Fn(&mut State) + 'static,
) -> El {
    crate::view::list_row::switch_row(k, key, tr(title), checked, disabled, change)
}

fn switch_row_hint(
    k: &Kit,
    key: &str,
    title: &str,
    hint: &str,
    checked: bool,
    disabled: bool,
    change: impl Fn(&mut State) + 'static,
) -> El {
    switch_row(k, key, title, checked, disabled, change).help(tr(hint))
}

fn machine(s: &State) -> &Value {
    s.panel_cache.get("/settings").unwrap_or(&Value::Null)
}

fn is_open(s: &State, key: &str) -> bool {
    s.edits.get(key).is_some_and(|edit| edit.text == "on")
}

fn toggle_open(s: &mut State, key: &str) {
    if is_open(s, key) {
        s.edits.remove(key);
    } else {
        s.edits.insert(key.to_owned(), TextEdit::new("on"));
    }
}

pub fn current_currency(s: &State) -> &str {
    let valid = |code: &&str| matches!(*code, "USD" | "JPY" | "CNY");
    s.boot["currency"]
        .as_str()
        .filter(valid)
        .or_else(|| machine(s)["currency"].as_str().filter(valid))
        .unwrap_or("USD")
}

/// The display currencies; new subscriptions are paid in the one picked.
pub(super) const CURRENCIES: [(&str, &str); 3] =
    [("USD", "美元"), ("JPY", "日元"), ("CNY", "人民币")];

pub(super) fn set_currency(s: &mut State, code: &str) {
    s.dispatch(Action::SaveSettings(json!({ "currency": code })));
}

/// Every language in its own name, in a dropdown: fifteen don't fit a row of tabs. With `layer`
/// it only mounts the open list there.
pub(super) fn language_select(s: &State, k: &Kit, layer: Option<&mut Vec<El>>) -> El {
    use genmubot_client_core::i18n::LANGUAGES;
    let names = LANGUAGES
        .iter()
        .map(|(_, name)| (*name).to_owned())
        .collect();
    let current = LANGUAGES
        .iter()
        .position(|(code, _)| *code == s.language)
        .unwrap_or_default();
    crate::view::select_sm(
        s,
        k,
        "general-language",
        &tr("语言"),
        names,
        current,
        false,
        |s, index| s.dispatch(Action::SetLanguage(LANGUAGES[index].0.to_owned())),
        layer,
    )
}

pub(super) fn ask_select(s: &State, k: &Kit, layer: Option<&mut Vec<El>>) -> El {
    use crate::view::selection_bar::{askable, asks};
    let mut ids = vec!["ask".to_owned()];
    let mut names = vec![tr("最常用")];
    for bot in s.bots.iter().filter(|bot| askable(bot)) {
        if let (Some(id), Some(name)) = (bot["id"].as_str(), bot["name"].as_str()) {
            ids.push(format!("bot:{id}"));
            let mut label = name.to_owned();
            let mut n = 1;
            while names.contains(&label) {
                n += 1;
                label = format!("{name} ({n})");
            }
            names.push(label);
        }
    }
    let current = s
        .selection_bar
        .iter()
        .find(|pick| asks(pick))
        .and_then(|pick| ids.iter().position(|id| id == pick))
        .unwrap_or_default();
    crate::view::select_sm(
        s,
        k,
        "general-selection-ask",
        &tr("问哪个 Bot"),
        names,
        current,
        false,
        move |s, index| {
            if let Some(pick) = s.selection_bar.iter_mut().find(|pick| asks(pick)) {
                pick.clone_from(&ids[index]);
            }
        },
        layer,
    )
}

fn desktop_bots(s: &State, k: &Kit, rows: &mut Vec<El>) {
    use crate::view::{checkbox, island_dock::companions, list_row};
    let desk = &s.island_dock.companions;
    rows.push(switch_row(
        k,
        "general-desktop-bots",
        "桌面 Bot",
        desk.enabled(),
        false,
        |s| {
            let desktop = &mut s.island_dock.companions;
            desktop.set_enabled(!desktop.enabled());
        },
    ));
    if !desk.enabled() {
        return;
    }
    let bots: Vec<_> = s.bots.iter().filter(|b| companions::eligible(b)).collect();
    if bots.is_empty() {
        return;
    }
    let names = bots
        .iter()
        .filter(|b| desk.selected(b))
        .map(|b| b.str_nonempty("name").unwrap_or("Bot"))
        .collect::<Vec<_>>();
    let summary = match names.as_slice() {
        [] => tr("选择 Bot"),
        [name] => name.to_string(),
        [name, ..] => format!("{name} +{}", names.len() - 1),
    };
    let title = row()
        .min_h(32.)
        .gap(8.)
        .center_y()
        .child(label("显示的 Bot", k).min_w(0.).max_lines(1))
        .child(rune::el().grow(1.))
        .child(
            text(summary)
                .shrink()
                .min_w(0.)
                .max_lines(1)
                .font(crate::theme::font(k, 13., 400.))
                .color(k.c.text_muted),
        );
    rows.push(crate::view::disclosure(
        k,
        "general-desktop-pick",
        title,
        None,
        is_open(s, "general-desktop-open"),
        |s| toggle_open(s, "general-desktop-open"),
        || {
            super::list_rows(
                k,
                col().w_full(),
                bots.into_iter().map(|b| {
                    let id = b["id"].as_str().unwrap_or_default().to_owned();
                    let name = b.str_nonempty("name").unwrap_or("Bot");
                    let selected = desk.selected(b);
                    list_row::pressable(k, false)
                        .key(format!("desktop-pick-{id}"))
                        .role("checkbox")
                        .label(name)
                        .checked(selected)
                        .min_h(36.)
                        .gap(8.)
                        .px(10.)
                        .child(crate::art::avatar(s, b, 24., k.dark))
                        .child(
                            text(name)
                                .font(label_font(k))
                                .color(k.c.text_base)
                                .min_w(0.)
                                .grow(1.)
                                .max_lines(1),
                        )
                        .children((b["main"] == true).then(|| {
                            text(tr("主 Bot"))
                                .font(crate::theme::font(k, 12., 500.))
                                .color(k.c.text_muted)
                        }))
                        .child(checkbox::mark(k, selected))
                        .on_press(move |s: &mut State, _: &mut rune::Tx| companions::toggle(s, &id))
                }),
            )
        },
    ));
}

fn current_keep_awake(s: &State) -> bool {
    s.boot["keep_awake"] == true
}

pub(super) fn general(s: &State, k: &Kit) -> El {
    let machine = machine(s);
    let currency = current_currency(s);
    let languages = language_select(s, k, None);
    let mut currencies = choices(k, "general-currencies", "货币");
    for (code, name) in CURRENCIES {
        currencies = currencies.child(choice_on(
            k,
            "general-currencies",
            &format!("general-currency-{code}"),
            &tr(name),
            currency == code,
            !s.ready || s.busy,
            move |s| set_currency(s, code),
        ));
    }
    let mod_label = if cfg!(target_os = "macos") {
        "⌘ Enter"
    } else {
        "Ctrl Enter"
    };
    let send_keys = choices(k, "general-send-keys", "发送消息")
        .child(choice_on(
            k,
            "general-send-keys",
            "general-send-enter",
            "Enter",
            s.send_key == "enter",
            false,
            |s| s.send_key = "enter".into(),
        ))
        .child(choice_on(
            k,
            "general-send-keys",
            "general-send-mod",
            mod_label,
            s.send_key == "mod",
            false,
            |s| s.send_key = "mod".into(),
        ));
    let developer_row = switch_row_hint(
        k,
        "general-developer",
        "开发者模式",
        "显示代码改动、终端、GitHub PR 面板、SSH 部署与自定义 MCP；不影响权限和审批。",
        s.developer,
        false,
        |s| {
            s.developer = !s.developer;
        },
    );
    let basics = super::section(
        k,
        "基本",
        None,
        [
            setting_row("语言", languages, k),
            setting_row("货币", currencies, k),
            setting_row("发送消息", send_keys, k),
            shared_memory(k),
        ],
    )
    .key("general-preferences");
    let mut alerts = vec![switch_row(
        k,
        "general-notifications",
        "回复完成或需要你时通知",
        s.notify,
        false,
        |s| {
            s.notify = !s.notify;
        },
    )];
    if s.notify {
        alerts.push(switch_row(
            k,
            "general-notification-preview",
            "通知中显示消息预览",
            s.notification_preview,
            false,
            |s| s.notification_preview = !s.notification_preview,
        ));
    }
    // This computer's own switches, where it keeps its data and how to remove it.
    let mut computer: Vec<El> = Vec::new();
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        desktop_bots(s, k, &mut computer);
        let edge_active = s.usage_edge && !crate::view::island_dock::usage_present(s);
        computer.push(switch_row_hint(
            k,
            "general-usage-edge",
            "侧边用量栏",
            "在屏幕边缘显示一条可随时查看额度的浮条",
            edge_active,
            false,
            move |s| crate::view::island_dock::set_usage_edge(s, !edge_active),
        ));
    }
    if s.autostart_available {
        let enabled = s.autostart;
        computer.push(switch_row(
            k,
            "general-autostart",
            "开机启动",
            enabled,
            s.busy,
            move |s| s.dispatch(Action::SetAutostart(!enabled)),
        ));
    }
    // Power/sleep policies belong with advanced controls so daily desktop settings stay focused.
    let mut advanced_rows = vec![developer_row];
    if let (Some("macos"), Some(stay)) = (machine["os"].as_str(), s.boot["stay_online"].as_bool()) {
        advanced_rows.push(switch_row_hint(
            k,
            "general-stay-online",
            "保持这台电脑在线",
            "常驻阻止电脑休眠，让其他设备和外部消息通道随时可用",
            stay,
            !s.ready || s.busy,
            move |s| s.dispatch(Action::SaveSettings(json!({"stay_online": !stay}))),
        ));
    }
    if machine["os"].as_str() == Some("macos") {
        let keep_awake = current_keep_awake(s);
        advanced_rows.push(switch_row_hint(
            k,
            "general-keep-awake",
            "运行时防止休眠",
            "仅在有 Bot 执行任务期间阻止电脑自动睡眠",
            keep_awake,
            !s.ready || s.busy,
            move |s| s.dispatch(Action::SaveSettings(json!({"keep_awake": !keep_awake}))),
        ));
    }
    if s.crash_dir.is_some() {
        advanced_rows.push(switch_row(
            k,
            "general-crash-reports",
            "发送错误报告",
            s.crash_reports,
            false,
            crate::crashes::toggle,
        ));
    }
    if s.usage_dir.is_some() {
        advanced_rows.push(switch_row(
            k,
            "general-usage-stats",
            "发送使用统计",
            s.usage_stats,
            false,
            crate::usage::toggle,
        ));
    }
    let mut body = col()
        .w_full()
        .gap(16.0)
        .key("general-settings")
        .child(basics)
        .child(super::section(k, "通知", None, alerts).key("general-notifications-group"));
    if !computer.is_empty() {
        body = body.child(super::section(k, "这台电脑", None, computer).key("general-machine"));
    }
    let machine_loaded = s.panel_cache.get("/settings").is_some_and(Value::is_object)
        || machine["os"].as_str().is_some()
        || machine["currency"].as_str().is_some();
    if !machine_loaded {
        let loading = s.ready && s.settings_pending;
        let retry = (!loading).then(|| {
            crate::view::icon_button_off(
                "general-machine-retry",
                tr("重试"),
                &crate::view::icons::REFRESH,
                28.0,
                k,
                !s.ready || s.busy,
                |s| s.dispatch(Action::ReadPanel("/settings".into())),
            )
        });
        let status_row = crate::view::parts::read_status(
            k,
            ["正在读取这台电脑的设置…", "尚未读取这台电脑的设置"],
            None,
            retry,
        )
        .px(10.0)
        .py(6.0);
        body = body.child(group(k).key("general-machine-status").child(status_row));
    }
    let open = is_open(s, "general-advanced-open");
    body.child(crate::view::disclosure(
        k,
        "general-advanced-toggle",
        row().min_h(32.0).center_y().child(label("高级设置", k)),
        None,
        open,
        |s| toggle_open(s, "general-advanced-open"),
        || super::list_rows(k, col().w_full().key("general-advanced"), advanced_rows),
    ))
}

pub(super) fn avatars(s: &State, k: &Kit) -> El {
    let avatar_actions = row().center_y().gap(4.0).flex_wrap().child(
        crate::theme::Button::new(tr("更改"))
            .compact()
            .disabled(!s.ready || s.busy)
            .on_press(|s: &mut State| {
                if is_open(s, "general-avatar-open") {
                    clear_avatar_editor(s);
                } else {
                    toggle_open(s, "general-avatar-open");
                }
            })
            .build(k)
            .key("general-avatar-change"),
    );
    let avatar_row = row()
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .py(3.0)
        .gap(12.0)
        .center_y()
        .child(crate::art::owner_avatar(s, k, 24.0))
        .child(label("我的头像", k).grow(1.0))
        .child(avatar_actions);
    super::section(k, "头像", None, [avatar_row])
        .key("appearance-avatars")
        .child(divider(k))
        .child(switch_row(
            k,
            "general-owner-avatars",
            "对话里显示我的头像",
            s.avatars_owner,
            false,
            |s| s.avatars_owner = !s.avatars_owner,
        ))
        .child(divider(k))
        .child(switch_row(
            k,
            "general-bot-avatars",
            "对话里显示 Bot 头像",
            s.avatars_bot,
            false,
            |s| s.avatars_bot = !s.avatars_bot,
        ))
}

pub(super) fn avatar_editor(s: &State, k: &Kit) -> Option<super::Question> {
    if !is_open(s, "general-avatar-open") {
        return None;
    }
    let current = s.boot.str_nonempty("owner_avatar").unwrap_or("🙂");
    let chosen = s
        .edits
        .get("general-avatar")
        .map_or(current, |edit| edit.text.as_str())
        .to_owned();
    let saved = chosen.clone();
    let save = super::primary(
        k,
        "general-avatar-save",
        "保存",
        !s.ready || s.busy,
        move |s| {
            s.dispatch(Action::SaveSettings(json!({"owner_avatar": saved.clone()})));
        },
    );
    let body = col()
        .w_full()
        .gap(10.0)
        .child(super::super::emoji_picker::embedded(
            s,
            k,
            super::super::emoji_picker::Target::Owner,
            &chosen,
            376.0,
            s.busy,
        ))
        .children(
            s.error
                .as_deref()
                .map(|error| super::super::notice::danger(k, error).key("general-avatar-error")),
        );
    let has_avatar = !s.boot["owner_avatar"].as_str().unwrap_or("").is_empty();
    let mut footer_buttons = Vec::new();
    if has_avatar {
        footer_buttons.push(
            row().grow(1.0).min_w(0.0).child(
                crate::theme::Button::new(tr("移除"))
                    .danger_ghost()
                    .disabled(!s.ready || s.busy)
                    .on_press(|s: &mut State| {
                        s.dispatch(Action::SaveSettings(json!({"owner_avatar": ""})));
                    })
                    .build(k)
                    .key("general-avatar-remove"),
            ),
        );
    }
    footer_buttons.push(super::ghost_action(
        k,
        "general-avatar-cancel",
        "取消",
        s.busy,
        |s| {
            clear_avatar_editor(s);
            s.error = None;
        },
    ));
    footer_buttons.push(save);
    let sheet = super::dialog_sheet(
        s,
        k,
        "general-avatar-dialog",
        &tr("更改我的头像"),
        body,
        footer_buttons,
        None,
    );
    Some(super::question(
        s,
        k,
        "general-avatar-editor",
        sheet,
        (400.0, true),
        |s| {
            if !s.busy {
                clear_avatar_editor(s);
            }
        },
    ))
}

fn shared_memory(k: &Kit) -> El {
    col()
        .w_full()
        .key("general-shared-memory")
        .child(super::open_row(
            k,
            "general-memory-open",
            "共享记忆",
            false,
            |s: &mut State| crate::view::space::reveal(s, "shared"),
        ))
}

/// Which buttons the selection toolbar over selected words has: its actions, Ask Bot among them,
/// under a preview of the bar. None, no bar.
pub(super) fn selection_picks(s: &State, k: &Kit) -> El {
    use crate::view::selection_bar::{ACTIONS, asks};
    let mut picks = row().w_full().flex_wrap().gap(6.0).px(10.0).py(8.0);
    for (id, name) in ACTIONS {
        let on = s.selection_bar.iter().any(|pick| match id {
            "ask" => asks(pick),
            _ => pick == id,
        });
        picks = picks.child(
            crate::view::checkbox::Checkbox::new(on)
                .label(tr(name))
                .on_toggle(move |s: &mut State| {
                    let had = s.selection_bar.len();
                    s.selection_bar.retain(|pick| match id {
                        "ask" => !asks(pick),
                        _ => pick != id,
                    });
                    if s.selection_bar.len() == had {
                        s.selection_bar.push(id.to_owned());
                    }
                })
                .build(k)
                .key(format!("selection-pick-{id}")),
        );
    }
    let rows = crate::view::selection_bar::preview(s, k)
        .into_iter()
        .chain([picks]);
    let mut card = super::section(k, "功能条", None, rows).key("general-selection-bar");
    if s.selection_bar.iter().any(|pick| asks(pick)) {
        card = card
            .child(divider(k))
            .child(setting_row("问哪个 Bot", ask_select(s, k, None), k));
    }
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        card = card.child(divider(k)).child(switch_row(
            k,
            "general-selection-anywhere",
            "在其他应用里也显示",
            s.selection_anywhere,
            false,
            |s| s.selection_anywhere = !s.selection_anywhere,
        ));
        if s.selection_anywhere {
            card = other_apps(card, s, k);
        }
        let shortcut = if cfg!(target_os = "macos") {
            "Option + Shift + Space"
        } else {
            "Alt + Shift + Space"
        };
        let quick_ask_line = row()
            .key("quick-ask-hotkey-toggle")
            .role("switch")
            .label(tr("全局快捷键随时问"))
            .checked(s.quick_ask_hotkey)
            .focusable(true)
            .w_full()
            .min_h(36.0)
            .px(10.0)
            .py(3.0)
            .gaps(4.0, 8.0)
            .center_y()
            .flex_wrap()
            .radius(crate::theme::radius::MD)
            .help(tr("随时呼出浮窗向 Bot 提问，再次按下关闭"))
            .child(
                label("全局快捷键随时问", k)
                    .grow(1.0)
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(shortcut)
                            .font(crate::theme::font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .label(shortcut)
                            .key("quick-ask-hotkey-badge"),
                    )
                    .child(crate::theme::switch_track(s.quick_ask_hotkey, false, k)),
            );
        let quick_ask_row = crate::view::list_row::states(k, quick_ask_line, false)
            .on_press(|s: &mut State| s.quick_ask_hotkey = !s.quick_ask_hotkey);
        card = card.child(divider(k)).child(quick_ask_row);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if s.selection_anywhere && !s.selection_trusted {
            card = card.child(divider(k)).child(setting_row(
                "需要辅助功能权限",
                crate::theme::Button::new(tr("打开系统权限"))
                    .compact()
                    .on_press(|_: &mut State| crate::desktop::anywhere::ask())
                    .build(k)
                    .key("general-selection-permission"),
                k,
            ));
        }
    }
    card
}

/// Where the bar opens in other apps: only with ⌥ (Alt) held, or everywhere but the apps listed,
/// each with its ✕, and Restore defaults once the list is not the one it came with.
fn other_apps(mut card: El, s: &State, k: &Kit) -> El {
    use crate::view::selection_bar::Rules;
    let held = if cfg!(target_os = "macos") {
        "按住 ⌥ 选中才显示"
    } else {
        "按住 Alt 选中才显示"
    };
    let rules = &s.selection_rules;
    card = card.child(divider(k)).child(switch_row(
        k,
        "general-selection-hold",
        held,
        rules.hold,
        false,
        |s| {
            s.selection_rules.hold = !s.selection_rules.hold;
        },
    ));
    if rules.hold {
        return card;
    }
    let mut listed = row().w_full().flex_wrap().gap(6.0).px(10.0).pb(8.0);
    for (at, (_, name)) in rules.skipped.iter().enumerate() {
        listed = listed.child(
            row()
                .key(format!("selection-skipped-{at}"))
                .gap(2.0)
                .pl(8.0)
                .center_y()
                .radius(crate::theme::radius::MD)
                .fill(crate::theme::chosen_fill(k))
                .child(
                    text(name.clone())
                        .font(crate::theme::font(k, 12.0, 400.0))
                        .color(k.c.text_base),
                )
                .child(crate::view::icon_button_off(
                    format!("selection-unskip-{at}"),
                    genmubot_client_core::i18n::t("在{0}里也显示", &[name]),
                    &crate::view::icons::X,
                    24.0,
                    k,
                    false,
                    move |s| {
                        if at < s.selection_rules.skipped.len() {
                            s.selection_rules.skipped.remove(at);
                        }
                    },
                )),
        );
    }
    let mut head = setting_row("不在这些应用里显示", rune::el(), k);
    if rules.skipped != Rules::default().skipped {
        head = setting_row(
            "不在这些应用里显示",
            crate::theme::Button::new(tr("恢复默认"))
                .compact()
                .on_press(|s: &mut State| s.selection_rules.skipped = Rules::default().skipped)
                .build(k)
                .key("general-selection-skip-reset"),
            k,
        );
    }
    card.child(divider(k)).child(head).child(listed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn other_apps_list_the_apps_left_out_until_the_held_key_is_asked_for() {
        use crate::view::market::tests::tap;
        use crate::view::selection_bar::Rules;
        fn card(s: &State, _: &mut rune::Cx<State>) -> El {
            selection_picks(s, &crate::theme::kit(false)).w(420.0)
        }
        let s = State {
            selection_anywhere: true,
            selection_trusted: true,
            ..State::default()
        };
        let mut rt = Runtime::new(s, card, (480.0, 1000.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let all = Rules::default().skipped.len();
        assert!(rt.find("general-selection-skip-reset").is_none());
        tap(&mut rt, "selection-unskip-0");
        assert_eq!(rt.state.selection_rules.skipped.len(), all - 1);
        tap(&mut rt, "general-selection-skip-reset");
        assert_eq!(rt.state.selection_rules, Rules::default());
        tap(&mut rt, "general-selection-hold");
        assert!(rt.state.selection_rules.hold);
        assert!(rt.find("selection-skipped-0").is_none());
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn quick_ask_hotkey_toggle_renders_flips_state_without_requiring_accessibility_permission() {
        use crate::view::market::tests::tap;
        fn card(s: &State, _: &mut rune::Cx<State>) -> El {
            selection_picks(s, &crate::theme::kit(false)).w(420.0)
        }
        let s = State {
            selection_anywhere: false,
            quick_ask_hotkey: false,
            selection_trusted: false,
            ..State::default()
        };
        let mut rt = Runtime::new(s, card, (480.0, 1000.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("quick-ask-hotkey-toggle").is_some());
        assert!(rt.find("quick-ask-hotkey-badge").is_some());
        let expected_shortcut = if cfg!(target_os = "macos") {
            "Option + Shift + Space"
        } else {
            "Alt + Shift + Space"
        };
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.label.as_deref() == Some(expected_shortcut)),
            "shortcut badge renders platform hotkey"
        );
        assert!(
            rt.find("general-selection-permission").is_none(),
            "permission prompt hidden while both global features are off"
        );

        tap(&mut rt, "quick-ask-hotkey-toggle");
        assert!(rt.state.quick_ask_hotkey);
        assert!(
            rt.find("general-selection-permission").is_none(),
            "native Quick-Ask hotkey does not require Accessibility permission"
        );

        tap(&mut rt, "quick-ask-hotkey-toggle");
        assert!(!rt.state.quick_ask_hotkey);
        assert!(rt.find("general-selection-permission").is_none());

        rt.update(|s, _| s.selection_anywhere = true);
        rt.frame(0.0);
        assert!(
            rt.find("general-selection-permission").is_some(),
            "selection-anywhere still prompts for Accessibility permission when untrusted"
        );
    }

    #[test]
    fn shared_currency_tracks_fresh_bootstrap_instead_of_a_cached_settings_snapshot() {
        let mut state = State::default();
        state
            .panel_cache
            .insert("/settings".into(), json!({"currency":"USD"}));
        state.boot["currency"] = json!("JPY");
        assert_eq!(current_currency(&state), "JPY");
        state.boot["currency"] = json!("CNY");
        assert_eq!(current_currency(&state), "CNY");
        state.boot["currency"] = json!("unrecognized");
        assert_eq!(current_currency(&state), "USD");
    }

    #[test]
    fn keep_awake_tracks_the_primary_bootstrap_instead_of_the_old_settings_cache() {
        let mut s = State::default();
        s.panel_cache
            .insert("/settings".into(), json!({"os":"macos","keep_awake":false}));
        s.boot["keep_awake"] = json!(true);
        assert!(current_keep_awake(&s));
        s.boot["keep_awake"] = json!(false);
        assert!(!current_keep_awake(&s));
        s.panel_cache
            .insert("/settings".into(), json!({"os":"macos","keep_awake":true}));
        s.boot["keep_awake"] = Value::Null;
        assert!(
            !current_keep_awake(&s),
            "an old native DTO must never supply a fallback setting"
        );
    }

    #[test]
    fn the_crash_report_switch_shows_where_notes_are_kept_and_follows_its_file() {
        let home = tempfile::tempdir().unwrap();
        let dir = crate::crashes::dir(home.path());
        let mut rt = Runtime::new(
            State {
                ready: true,
                fixture: true,
                crash_dir: Some(dir.clone()),
                ..State::default()
            },
            |s, _| general(s, &crate::theme::for_state(s)),
            (540.0, 1400.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);
        // Advanced settings start collapsed so everyday controls stay front and center.
        assert!(rt.find("general-developer").is_none());
        assert!(rt.find("general-crash-reports").is_none());
        let (tx, ty) = rt.find("general-advanced-toggle").unwrap();
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("general-developer").is_some());
        let initial = rt.state.crash_reports;
        let (x, y) = rt.find("general-crash-reports").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.crash_reports, !initial);
        assert_eq!(crate::crashes::enabled(&dir), !initial);
        let (x, y) = rt.find("general-crash-reports").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.crash_reports, initial);
        assert_eq!(crate::crashes::enabled(&dir), initial);
        // A phone, or a scene with no profile, keeps no notes and shows no switch.
        rt.update(|s, _| s.crash_dir = None);
        rt.frame(0.0);
        assert!(rt.find("general-crash-reports").is_none());
    }

    fn press(rt: &mut Runtime<State>, key: Key) -> String {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.elements()
            .into_iter()
            .find(|item| item.focused)
            .and_then(|item| item.key)
            .unwrap()
    }

    #[test]
    fn owner_avatar_acknowledgment_updates_the_workbench_and_closes_the_editor() {
        let mut s = State::default();
        s.edits
            .insert("general-avatar-open".into(), TextEdit::new("on"));
        s.edits.insert("general-avatar".into(), TextEdit::new("🤖"));
        s.owner_avatar_saved("🤖".into());
        assert_eq!(s.boot["owner_avatar"], "🤖");
        assert!(!is_open(&s, "general-avatar-open"));
        assert!(!s.edits.contains_key("general-avatar"));
        s.owner_avatar_saved(String::new());
        assert!(s.boot["owner_avatar"].is_null());
    }

    #[test]
    fn headings_and_memory_belong_to_their_divided_settings_card() {
        for width in [312.0, 540.0] {
            let mut rt = Runtime::new(
                State::default(),
                |s, _| general(s, &crate::theme::kit(false)),
                (width, 820.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let tree = rt.elements();
            let index = |key: &str| {
                tree.iter()
                    .position(|e| e.key.as_deref() == Some(key))
                    .unwrap()
            };
            let card = index("general-preferences");
            let rows: Vec<_> = tree
                .iter()
                .enumerate()
                .filter(|(_, e)| e.parent == Some(card))
                .collect();
            assert!(
                tree.iter()
                    .any(|e| e.parent == Some(rows[0].0) && e.role == "heading")
            );
            assert_eq!(rows.last().unwrap().0, index("general-shared-memory"));
            for (i, (_, e)) in rows.iter().enumerate() {
                if i % 2 == 1 {
                    assert_eq!(e.rect[3], 1.0);
                } else {
                    assert!(e.rect[3] >= 32.0);
                }
            }
            assert!(rt.find("general-memory-open").is_some());
        }
    }

    #[test]
    fn general_settings_tabs_roam_and_take_one_tab_stop_per_group() {
        let mut rt = Runtime::new(
            State {
                ready: true,
                fixture: true,
                language: "ja".into(),
                send_key: "mod".into(),
                ..State::default()
            },
            |s, _| general(s, &crate::theme::for_state(s)),
            (540.0, 800.0),
            Env::new(false, 1.0),
        );
        // The controls stay in the Tab order with macOS Keyboard Navigation off.
        rt.set_full_keyboard_access(false);
        rt.frame(0.0);
        let language = rt
            .elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some("general-language-trigger"))
            .unwrap();
        assert_eq!(language.role, "combobox");
        // Like a native pop-up button, the language menu joins the Tab order only with
        // Keyboard Navigation on.
        assert_eq!(press(&mut rt, Key::Tab), "general-currency-USD");
        assert_eq!(press(&mut rt, Key::End), "general-currency-CNY");
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::SaveSettings(payload)) if payload["currency"] == "CNY"
        ));
        assert_eq!(press(&mut rt, Key::Tab), "general-send-mod");
        assert_eq!(press(&mut rt, Key::Home), "general-send-enter");
        assert_eq!(rt.state.send_key, "enter");
        assert_eq!(press(&mut rt, Key::Enter), "general-send-enter");
        rt.update(|s, _| s.busy = true);
        rt.frame(0.0);
        assert!(rt.elements().iter().all(|item| {
            !item
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("general-currency-"))
                || !item.focusable
        }));
    }

    #[test]
    fn machine_settings_card_shows_loading_until_failed_or_offline() {
        let mut rt = Runtime::new(
            State {
                ready: true,
                ..State::default()
            },
            |s, _| general(s, &crate::theme::for_state(s)),
            (540.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.update(|s, _| s.dispatch(Action::ReadPanel("/settings".into())));
        rt.frame(0.0);
        assert!(rt.find("general-machine-status").is_some());
        assert!(rt.find("general-machine-retry").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(tr("正在读取这台电脑的设置…").as_str()))
        );

        rt.update(|s, _| {
            s.panel = Some("settings".into());
            crate::controller::apply_panel(s, "/settings".into(), Err("failed".into()));
        });
        assert_eq!(rt.state.error.as_deref(), Some("failed"));
        // The next action takes the message away, not the way to try again.
        rt.update(|s, _| s.error = None);
        rt.frame(0.0);
        assert!(rt.find("general-machine-retry").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(tr("尚未读取这台电脑的设置").as_str()))
        );

        rt.click("general-machine-retry");
        rt.frame(0.0);
        assert!(rt.find("general-machine-retry").is_none());
    }

    #[test]
    fn avatar_editor_shows_save_error_inside_modal() {
        let mut s = State {
            ready: true,
            error: Some("save failed".into()),
            ..State::default()
        };
        s.edits
            .insert("general-avatar-open".into(), TextEdit::new("on"));
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::for_state(s);
                avatar_editor(s, &k).map_or_else(rune::el, |(el, _)| el)
            },
            (480.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("general-avatar-error").is_some());
    }
}
