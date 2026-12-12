//! BotMenu's explicit target is independent from the selected conversation.
use crate::{
    bot_operations::{BotAction, BotError, BotResult, Effect, Intent},
    model::{Action, State},
    theme::{font, tr},
};
use rune::{El, TextEdit, col, row};
use rune_kit::{Kit, TextInput};

use super::copy;
use super::menu::Menu;

pub struct PendingGroup {
    pub bot: String,
    pub session: Option<u32>,
}
/// Which SubMenu hangs beside the menu while `moving`.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Aside {
    #[default]
    Groups,
    People,
}
pub struct MenuState {
    pub bot: Option<String>,
    pub moving: bool,
    pub aside: Aside,
    pub group_name: TextEdit,
    pub pending_group: Option<PendingGroup>,
    pub confirm_delete_group: Option<String>,
    pub deleting: bool,
    pub delete_files: bool,
    pub error: Option<String>,
}
impl Default for MenuState {
    fn default() -> Self {
        Self {
            bot: None,
            moving: false,
            aside: Aside::Groups,
            group_name: TextEdit::new(""),
            pending_group: None,
            confirm_delete_group: None,
            deleting: false,
            delete_files: false,
            error: None,
        }
    }
}

pub fn open(s: &mut State, bot: &str) {
    if s.bots
        .iter()
        .any(|b| b["id"].as_str() == Some(bot) && crate::model::chat_only(b))
    {
        return;
    }
    s.bot_menu.bot = Some(bot.into());
    s.bot_menu.moving = false;
    s.bot_menu.confirm_delete_group = None;
    set_deleting(s, false);
    s.menu_at = None;
    s.panel = Some("bot-menu".into());
    if team(s) {
        s.edits.retain(|key, _| !key.starts_with(SENT));
    }
}
/// In a team, in one's own workbench: where a Bot is sent from.
fn team(s: &State) -> bool {
    s.team().is_some_and(|team| team["guest"] != true)
}
const SENT: &str = "team-sent-";
/// A send came back for the menu's Bot.
pub fn sent(s: &mut State, ok: bool) {
    if let Some(user) = s.edits.remove("team-sending").filter(|_| ok) {
        s.edits
            .insert(format!("{SENT}{}", user.text), TextEdit::new("on"));
    }
}
fn locked(s: &State) -> bool {
    super::bot_details::operations_locked(s)
        || s.bot_menu
            .bot
            .as_deref()
            .is_some_and(|bot| s.computer_move_pending(bot))
}
fn write(s: &mut State, action: BotAction, close: bool) {
    if locked(s) {
        return;
    }
    s.dispatch(Action::BotOperation(action));
    if close {
        s.panel = None;
    }
}
const DELETE_DETAILS: &str = "它会从应用里消失，例行任务停止。工作目录里的文件留在电脑上。";
const DELETE_WITH_FILES_DETAILS: &str = "例行任务将停止，Bot 专用目录中的文件将永久删除。";
const DELETE_ROOM_DETAILS: &str =
    "群聊会从应用里删除，聊天记录将不再保留。群成员 Bot 和它们的文件不受影响。";

fn set_deleting(s: &mut State, deleting: bool) {
    s.bot_menu.deleting = deleting;
    s.bot_menu.delete_files = false;
    s.bot_menu.error = None;
}

pub(super) fn delete_details(files: bool) -> String {
    tr(if files {
        DELETE_WITH_FILES_DETAILS
    } else {
        DELETE_DETAILS
    })
}

// Checkbox frame and the gap above it, both shared by the two deletion dialogs.
pub(super) const DELETE_FILES_ROW: f32 = 38.0;

pub(super) fn delete_files_option(
    k: &Kit,
    checked: bool,
    disabled: bool,
    toggle: impl Fn(&mut State) + 'static,
) -> El {
    super::checkbox::Checkbox::new(checked)
        .label(tr("同时删除文件"))
        .disabled(disabled)
        .on_toggle(toggle)
        .build(k)
        .key("bot-delete-files")
}

/// What the menu asks before going on: the question, and what follows from a yes.
fn asked(bot: &serde_json::Value, files: bool) -> (String, String) {
    let name = bot["name"].as_str().unwrap_or("Bot");
    let details = if bot["members"].is_array() {
        tr(DELETE_ROOM_DETAILS)
    } else {
        delete_details(files)
    };
    (
        genmubot_client_core::i18n::t("删除「{0}」？", &[name]),
        details,
    )
}

pub(super) fn cancel_delete(s: &mut State) {
    if locked(s) {
        return;
    }
    set_deleting(s, false);
    if s.panel.as_deref() == Some("bot-menu") {
        s.panel = None;
    }
}

pub(super) fn delete_title(s: &State) -> String {
    let id = s.bot_menu.bot.as_deref();
    s.bots
        .iter()
        .find(|bot| id.is_some() && bot["id"].as_str() == id)
        .map(|bot| asked(bot, s.bot_menu.delete_files).0)
        .unwrap_or_else(|| tr("删除"))
}

/// How tall the menu stands while it asks to delete its Bot, at `width`.
pub(crate) fn delete_height(s: &State, k: &Kit, width: f32) -> f32 {
    let id = s.bot_menu.bot.as_deref();
    let bot = s
        .bots
        .iter()
        .find(|bot| id.is_some() && bot["id"].as_str() == id);
    let is_room = bot.is_some_and(|bot| bot["members"].is_array());
    let (title, details) = bot
        .map(|bot| asked(bot, s.bot_menu.delete_files))
        .unwrap_or_default();
    let error = s.bot_menu.error.as_deref().map_or(0.0, |msg| {
        let words = genmubot_client_core::i18n::t_server(msg);
        let text_w = (width - 152.0).max(80.0);
        let (_, h) = rune::text::measure(&words, &[], font(k, 12.0, 400.0), Some(text_w));
        (h + 16.0).max(36.0) + 10.0
    });
    let files_row = if is_room { 0.0 } else { DELETE_FILES_ROW };
    super::confirm_dialog::height(s, k, &title, &details, width) + files_row + error
}

/// The question before a Bot is deleted; its actions hang as `menu`.
pub fn panel(s: &State, k: &Kit) -> El {
    let Some(id) = s.bot_menu.bot.as_deref() else {
        return col().child(copy(tr("请选择 Bot"), k));
    };
    let Some(bot) = s.bots.iter().find(|bot| bot["id"].as_str() == Some(id)) else {
        return col().child(copy(tr("这个 Bot 已不在列表中。"), k));
    };
    let is_room = bot["members"].is_array();
    let disabled = locked(s);
    let blocked = bot["main"] == true || bot["can_change_provider"] == false;
    let target = id.to_owned();
    let files = !is_room && s.bot_menu.delete_files;
    let (title, details) = asked(bot, files);
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(super::confirm_dialog::consequence(k, details));
    if !is_room {
        body = body.child(delete_files_option(k, files, disabled || blocked, |s| {
            s.bot_menu.delete_files = !s.bot_menu.delete_files;
        }));
    }
    if let Some(error) = &s.bot_menu.error {
        body = body.child(super::notice::danger(k, error.clone()));
    }
    // The menu shrinks to the question (`delete_height`): no rows, no scroll, no inset.
    super::confirm_dialog::Confirm {
        title: &title,
        body,
        confirm: &tr("删除"),
        danger: true,
        busy: disabled,
        blocked,
        cancel_key: "bot-delete-cancel",
        confirm_key: "bot-delete-confirm",
    }
    .build(s, k, cancel_delete, move |s| {
        write(
            s,
            BotAction::DeleteBot {
                bot: target.clone(),
                intent: Intent::DeleteBot {
                    bot: target.clone(),
                    files,
                },
            },
            false,
        )
    })
    .key("bot-context-menu")
    .role("alertdialog")
    .label(title.clone())
}

/// The contact's actions, opened where it was right-clicked.
pub fn menu(s: &State, k: &Kit) -> Option<Menu> {
    if s.bot_menu.deleting {
        return None;
    }
    let id = s.bot_menu.bot.as_deref()?;
    let bot = s.bots.iter().find(|bot| bot["id"].as_str() == Some(id))?;
    let disabled = locked(s);
    let shared = bot["team"].is_object();
    let mut menu = Menu::new(200.0);
    if let Some(error) = &s.bot_menu.error {
        let error = genmubot_client_core::i18n::t_server(error);
        let (w, h) = rune::text::measure(&error, &[], font(k, 13.0, 400.0), Some(184.0));
        menu = menu.raw(
            copy(error, k)
                .color(crate::theme::danger(k))
                .px(8.0)
                .py(4.0),
            w.min(184.0) + 16.0,
            h + 8.0,
        );
    }
    if super::quota::sleeping(s, id) {
        // Asleep: only waking it by upgrading (on desktop; phones until in-app purchase), or deleting it.
        if !super::quota::PHONE {
            menu = menu.item(
                "bot-menu-upgrade",
                tr("升级套餐"),
                super::quota::open_upgrade,
            );
        }
        if bot["main"] != true && bot["special"].is_null() {
            menu = menu
                .item("bot-menu-delete", tr("删除"), |s| set_deleting(s, true))
                .danger()
                .disabled(disabled);
        }
        return Some(menu);
    }
    let own = !shared && bot.get("members").is_none() && bot["special"].is_null();
    if bot["main"] != true && own {
        let target = id.to_owned();
        menu = menu
            .item("bot-menu-main", tr("设为主 Bot"), move |s| {
                write(
                    s,
                    BotAction::MakeMain {
                        bot: target.clone(),
                    },
                    true,
                )
            })
            .disabled(disabled);
    }
    let target = id.to_owned();
    let pinned = bot["pinned"] == true;
    menu = menu
        .item(
            "bot-menu-pin",
            tr(if pinned { "取消置顶" } else { "置顶" }),
            move |s| {
                write(
                    s,
                    BotAction::SetPinned {
                        bot: target.clone(),
                        pinned: !pinned,
                    },
                    true,
                )
            },
        )
        .disabled(disabled);
    if !shared {
        menu = aside_item(
            menu,
            s,
            "bot-menu-move",
            tr("移至"),
            Aside::Groups,
            disabled,
        );
    }
    let target = id.to_owned();
    menu = menu
        .item("bot-menu-unread", tr("标为未读"), move |s| {
            write(
                s,
                BotAction::MarkUnread {
                    bot: target.clone(),
                },
                true,
            )
        })
        .disabled(disabled);
    let target = id.to_owned();
    let is_room = bot["members"].is_array();
    {
        menu = menu
            .item(
                "bot-menu-rename",
                tr(if is_room {
                    "成员和名称"
                } else {
                    "重命名 Bot"
                }),
                move |s| {
                    if is_room {
                        super::room::open(s, Some(&target));
                    } else {
                        super::bot_details::rename(s, &target);
                    }
                },
            )
            .disabled(disabled);
    }
    if team(s) && own && !s.hooks.decorators().team_bot_transfer_people(s).is_empty() {
        menu = aside_item(
            menu,
            s,
            "bot-menu-send",
            tr("转给…"),
            Aside::People,
            disabled,
        );
    }
    let copied = id.to_owned();
    menu = menu
        .item_tx("bot-menu-copy-id", tr("复制对话 ID"), move |s, tx| {
            tx.copy(copied.clone());
            s.panel = None;
        })
        .trailing(&super::icons::COPY);
    if bot["main"] != true {
        let target = id.to_owned();
        menu = menu
            .item("bot-menu-hide", tr("从侧边栏隐藏"), move |s| {
                write(
                    s,
                    BotAction::SetHidden {
                        bot: target.clone(),
                        hidden: true,
                    },
                    true,
                )
            })
            .disabled(disabled);
    }
    if bot["main"] != true && bot["special"].is_null() {
        let busy_delete = bot["can_change_provider"] == false;
        menu = menu
            .sep()
            .item("bot-menu-delete", tr("删除"), |s| set_deleting(s, true))
            .danger()
            .disabled(disabled || busy_delete);
        if busy_delete {
            menu = menu.detail(tr("任务运行中，完成后可删除"));
        }
    }
    Some(menu)
}

/// A row whose SubMenu is `aside`. A click, Return or → opens it, as the pointer does; it never
/// toggles it shut.
fn aside_item(
    menu: Menu,
    s: &State,
    key: &'static str,
    label: String,
    aside: Aside,
    disabled: bool,
) -> Menu {
    let open = move |s: &mut State| {
        if !(s.bot_menu.moving && s.bot_menu.aside == aside) {
            open_aside(s, aside);
        }
    };
    let menu = menu
        .item(key, label, open)
        .trailing(&super::icons::CHEVRON_RIGHT)
        .open(s.bot_menu.moving && s.bot_menu.aside == aside)
        .disabled(disabled);
    if disabled {
        return menu;
    }
    // Menu.tsx SubMenu: the pointer opens it; resting on another row closes it, unless its
    // new-group field is being typed into.
    menu.submenu(open, |s| {
        if !s.bot_menu.group_name.focused {
            s.bot_menu.moving = false;
            s.bot_menu.confirm_delete_group = None;
        }
    })
}

/// The open SubMenu's row in the menu, and what the SubMenu is called.
pub fn aside_row(s: &State) -> (&'static str, &'static str) {
    match s.bot_menu.aside {
        Aside::Groups => ("bot-menu-move", "移至"),
        Aside::People => ("bot-menu-send", "转给…"),
    }
}

fn open_aside(s: &mut State, aside: Aside) {
    s.bot_menu.moving = true;
    s.bot_menu.aside = aside;
    s.bot_menu.confirm_delete_group = None;
    if aside == Aside::Groups {
        s.dispatch(Action::BotOperation(BotAction::ReadGroups));
    }
}

/// Opens the SubMenu of the row the keyboard is on (`focused`, its key path), if it has one.
pub fn open_focused(s: &mut State, focused: &str) -> bool {
    let rows = [
        (Aside::Groups, "bot-menu-move"),
        (Aside::People, "bot-menu-send"),
    ];
    let Some((aside, _)) = rows.iter().find(|(_, key)| focused.ends_with(key)) else {
        return false;
    };
    open_aside(s, *aside);
    true
}

fn choices(s: &State) -> Menu {
    let id = s.bot_menu.bot.clone().unwrap_or_default();
    let disabled = locked(s);
    let mut menu = Menu::new(220.0);
    for (user, name) in s.hooks.decorators().team_bot_transfer_people(s) {
        let bot = id.clone();
        let went = s.edits.contains_key(&format!("{SENT}{user}"));
        menu = menu
            .item(format!("bot-send-{user}"), name, move |s| {
                // It stays open: the tick on the row says the Bot went.
                s.edits.insert("team-sending".into(), TextEdit::new(&user));
                let hooks = std::sync::Arc::clone(&s.hooks);
                hooks.decorators().send_bot_to_member(s, &bot, &user);
            })
            .checked(went)
            .disabled(disabled || went);
    }
    menu
}

pub fn submenu(s: &State, k: &Kit) -> Option<Menu> {
    if !s.bot_menu.moving || s.bot_menu.deleting {
        return None;
    }
    if s.bot_menu.aside != Aside::Groups {
        return Some(choices(s));
    }
    let id = s.bot_menu.bot.as_deref()?;
    let bot = s.bots.iter().find(|bot| bot["id"].as_str() == Some(id))?;
    let disabled = locked(s);
    let ungroup = id.to_owned();
    let confirming_any = s.bot_menu.confirm_delete_group.is_some();
    let mut menu = Menu::new(if confirming_any { 320.0 } else { 220.0 })
        .item("bot-group-none", tr("未分组"), move |s| {
            write(
                s,
                BotAction::MoveToGroup {
                    bot: ungroup.clone(),
                    group: None,
                },
                true,
            )
        })
        .checked(bot["group_id"].is_null() || bot["group_id"] == "")
        .disabled(disabled);
    for group in s.groups.iter().filter(|group| group["id"].is_string()) {
        let group_id = group["id"].as_str().unwrap().to_owned();
        let name = group["name"].as_str().unwrap_or("").to_owned();
        let chosen = group_id.clone();
        let target = id.to_owned();
        let remove = group_id.clone();
        let checked = bot["group_id"] == group_id;
        let (w, _) = rune::text::measure(&name, &[], font(k, 13.0, 500.0), None);
        let mut line = super::menu::line(
            k,
            format!("bot-group-move-{group_id}"),
            name.clone(),
            None,
            None,
            false,
            Some(checked),
            false,
        )
        .grow(1.0)
        .w(0.0)
        .min_w(0.0);
        line = if disabled {
            line.disabled(true).opacity(0.45)
        } else {
            line.on_press(move |s: &mut State| {
                write(
                    s,
                    BotAction::MoveToGroup {
                        bot: target.clone(),
                        group: Some(chosen.clone()),
                    },
                    true,
                )
            })
        };
        let confirming_delete =
            s.bot_menu.confirm_delete_group.as_deref() == Some(group_id.as_str());
        let delete_control = if confirming_delete {
            crate::theme::Button::new(tr("确认删除"))
                .variant(rune_kit::ButtonVariant::Danger)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(disabled)
                .on_press(move |s: &mut State| {
                    s.bot_menu.confirm_delete_group = None;
                    write(
                        s,
                        BotAction::DeleteGroup {
                            group: remove.clone(),
                        },
                        false,
                    );
                })
                .build(k)
                .key(format!("bot-group-delete-confirm-{group_id}"))
        } else {
            let ask_id = remove.clone();
            super::icon_button_off(
                format!("bot-group-delete-{group_id}"),
                genmubot_client_core::i18n::t("删除分组 {0}", &[&name]),
                &super::icons::TRASH_2,
                28.0,
                k,
                disabled,
                move |s| {
                    s.bot_menu.confirm_delete_group = Some(ask_id.clone());
                },
            )
        };
        let extra_w = if confirming_delete {
            let (cw, _) = rune::text::measure(&tr("确认删除"), &[], font(k, 12.0, 500.0), None);
            (cw + 28.0).ceil().max(76.0)
        } else {
            30.0
        };
        menu = menu.raw(
            row()
                .w_full()
                .gap(2.0)
                .center_y()
                .child(line)
                .child(delete_control),
            w + 16.0 + if checked { 24.0 } else { 0.0 } + extra_w,
            28.0,
        );
    }
    let target = id.to_owned();
    let named = s.bot_menu.group_name.text.trim();
    let too_long = named.encode_utf16().count() > 30 || named.len() > 60;
    let valid = !named.is_empty() && !too_long;
    let create = move |s: &mut State| {
        if locked(s) {
            return;
        }
        let name = s.bot_menu.group_name.text.trim().to_owned();
        if name.is_empty() || name.encode_utf16().count() > 30 || name.len() > 60 {
            return;
        }
        s.bot_menu.pending_group = Some(PendingGroup {
            bot: target.clone(),
            session: s.backend_session,
        });
        s.dispatch(Action::BotOperation(BotAction::CreateGroup { name }));
        s.panel = None;
    };
    let ready = !disabled && valid;
    let enter = create.clone();
    menu = menu.raw(
        row()
            .w_full()
            .gap(2.0)
            .center_y()
            .child(
                crate::theme::well_state(
                    k,
                    TextInput::new(&s.bot_menu.group_name)
                        .label(tr("新分组名称"))
                        .placeholder(tr("新分组"))
                        .width(None)
                        .height(28.0)
                        .disabled(disabled)
                        .invalid(too_long)
                        .on_edit(|s: &mut State| &mut s.bot_menu.group_name)
                        .on_submit(move |s: &mut State, _| {
                            if ready {
                                enter(s);
                            }
                        })
                        .plain()
                        .build(k),
                    crate::theme::Field::new(s.bot_menu.group_name.focused)
                        .invalid(too_long)
                        .disabled(disabled),
                )
                .key("bot-group-name")
                .ml(4.0)
                .grow(1.0)
                .w(0.0)
                .min_w(0.0),
            )
            .child(super::icon_button_off(
                "bot-group-create",
                tr("新建分组"),
                &super::icons::PLUS,
                28.0,
                k,
                disabled || !valid,
                create,
            )),
        0.0,
        28.0,
    );
    if too_long {
        let hint = tr("最多 30 个字符");
        let face = font(k, 12.0, 400.0);
        let (hw, hh) = rune::text::measure(&hint, &[], face, Some(204.0));
        menu = menu.raw(
            rune::text(hint)
                .font(face)
                .color(crate::theme::danger(k))
                .wrap_anywhere()
                .px(8.0)
                .py(2.0),
            hw.min(204.0) + 16.0,
            hh + 4.0,
        );
    }
    Some(menu)
}

pub fn apply_result(s: &mut State, result: &BotResult) {
    if matches!(result.resource, crate::bot_operations::Resource::Groups)
        && let Some(groups) = result.value["groups"].as_array()
    {
        s.groups = groups.clone();
    }
    if let Effect::CreatedGroup(group) = &result.effect
        && let Some(pending) = s.bot_menu.pending_group.take()
    {
        s.bot_menu.group_name = TextEdit::new("");
        if s.fixture || s.ready && s.backend_session == pending.session {
            s.dispatch(Action::BotOperation(BotAction::MoveToGroup {
                bot: pending.bot,
                group: Some(group.clone()),
            }));
        } else {
            s.error = Some(tr("分组已创建。后台已重新连接，请刷新后手动移动 Bot。"));
        }
    }
    if let Effect::DeletedBot(bot) = &result.effect
        && s.bot_menu.bot.as_deref() == Some(bot)
    {
        set_deleting(s, false);
        if s.panel.as_deref() == Some("bot-menu") {
            s.panel = None;
        }
    }
}
pub fn apply_error(s: &mut State, action: &BotAction, error: &BotError) {
    let matched = (matches!(action, BotAction::CreateGroup { .. })
        && s.bot_menu.pending_group.take().is_some())
        || action
            .target_bot()
            .is_some_and(|bot| s.bot_menu.bot.as_deref() == Some(bot))
        || matches!(action, BotAction::DeleteGroup { .. });
    if matched {
        s.bot_menu.error = Some(error.message.clone());
        if s.panel.as_deref() != Some("bot-menu") {
            s.error = Some(error.message.clone());
        }
    }
}

#[cfg(test)]
#[path = "bot_menu_tests.rs"]
mod tests;
