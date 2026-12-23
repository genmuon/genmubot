use super::*;

pub(super) fn thread_close_disabled(s: &State) -> bool {
    !s.ready || s.running || s.busy || s.attachment_busy()
}

// Both menus use one confirmation. A saved tab can be closed in place, but only
// while its original Bot, backend session and permission still match.
pub(super) fn can_close_target(s: &State, scope: &crate::composition::Scope) -> bool {
    let target = &scope.conversation;
    let Some(current) = s.composition_scope() else {
        return false;
    };
    if scope.session != current.session
        || target.bot != current.conversation.bot
        || target.thread.is_empty()
        || thread_close_disabled(s)
        || (*scope != current && !s.threads.iter().any(|tab| tab["id"] == target.thread))
    {
        return false;
    }
    let bot = s.bots.iter().find(|bot| bot["id"] == target.bot);
    bot.is_some_and(|bot| !bot["members"].is_array()) && closable(s, bot, &target.thread)
}

pub(super) fn request_thread_close(s: &mut State, scope: crate::composition::Scope) {
    if !can_close_target(s, &scope) {
        return;
    }
    super::panels::close(s);
    let target = &scope.conversation;
    let saved = s.threads.iter().any(|tab| tab["id"] == target.thread);
    let unsent = s
        .pending
        .get(&target.bot)
        .is_some_and(|tabs| tabs.contains(&target.thread));
    if !saved && unsent {
        s.dispatch(Action::CloseThread {
            target: scope.conversation,
            confirmed: false,
        });
    } else {
        open_panel(s, CLOSE_THREAD_PANEL, None);
        s.closing_thread = Some(scope);
    }
}

pub(in crate::view) fn close_thread_details(s: &State) -> String {
    let details = tr(CLOSE_THREAD_DETAILS);
    if let Some(scope) = &s.closing_thread
        && s.selected.as_deref() == Some(&scope.conversation.bot)
        && let Some(title) = s
            .threads
            .iter()
            .find(|tab| tab["id"] == scope.conversation.thread)
            .and_then(|tab| tab["title"].as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty())
    {
        return format!("{}\n{details}", title.replace(['\r', '\n'], " "));
    }
    details
}

pub(in crate::view) fn close_thread_panel(s: &State, k: &Kit) -> El {
    let available = s
        .closing_thread
        .as_ref()
        .is_some_and(|scope| can_close_target(s, scope));
    let mut body = col()
        .w_full()
        .gap(10.0)
        .child(super::confirm_dialog::consequence(
            k,
            close_thread_details(s),
        ));
    if let Some(error) = s.error.as_ref() {
        body = body.child(super::notice::danger(k, error));
    }
    super::confirm_dialog::Confirm::body(
        (&tr(CLOSE_THREAD_TITLE), body, &tr("关掉这个对话")),
        ("thread-close-cancel", "thread-close-confirm"),
        (false, s.busy, !available),
    )
    .build(s, k, super::panels::close, |s: &mut State| {
        if let Some(scope) = s.closing_thread.clone()
            && can_close_target(s, &scope)
        {
            s.error = None;
            s.dispatch(Action::CloseThread {
                target: scope.conversation,
                confirmed: true,
            });
        }
    })
}

pub(in crate::view) fn archived(s: &State) -> bool {
    s.thread.as_deref().is_some_and(|id| {
        s.threads
            .iter()
            .any(|tab| tab["id"] == id && tab["archived"] == true)
    })
}

/// Keep the saved row next to its target. The heading only formats the active title, and
/// the menu can read badges and pins without searching the full list again for every row.
pub(in crate::view) fn conversation_choices<'a>(
    s: &'a State,
    bot: &str,
) -> Vec<(Option<&'a str>, Option<&'a Value>)> {
    let shared = crate::composition::SHARED_CHAT_THREAD;
    let private_default =
        s.chat_only() && (s.private_thread.is_some() || s.thread.as_deref() == Some(shared));
    let mut choices = Vec::with_capacity(s.threads.len() + 2);
    choices.push((private_default.then_some(shared), None));
    if private_default {
        choices.push((None, None));
    }
    for thread in &s.threads {
        let Some(id) = thread["id"].as_str() else {
            continue;
        };
        if private_default
            && s.private_thread.as_deref() == Some(id)
            && s.thread.as_deref() != Some(id)
        {
            continue;
        }
        choices.push((Some(id), Some(thread)));
    }
    for id in s.pending.get(bot).into_iter().flatten().chain(&s.thread) {
        if id != shared
            && !choices
                .iter()
                .any(|(target, _)| *target == Some(id.as_str()))
        {
            choices.push((Some(id.as_str()), None));
        }
    }
    choices
}

pub(in crate::view) fn choice_title(
    s: &State,
    index: usize,
    target: Option<&str>,
    saved: Option<&Value>,
) -> String {
    let Some(thread) = saved else {
        return tr(if index == 0 {
            "主对话"
        } else if target.is_some() {
            "新对话"
        } else if s.private_thread.is_some() {
            "私密对话"
        } else {
            "返回"
        });
    };
    let title = thread.str_nonempty("title").map_or_else(
        || {
            tr(if thread["archived"] == true {
                "主对话"
            } else {
                "新对话"
            })
        },
        str::to_owned,
    );
    let title = if thread["archived"] == true {
        format!("{}\u{2003}{title}", tr("归档"))
    } else {
        title
    };
    match thread.str_nonempty("owner") {
        Some(owner) => format!("{owner}\u{2003}{title}"),
        None => title,
    }
}

pub(super) fn main_pending_approvals(s: &State, bot: Option<&Value>) -> u64 {
    let from_bot = bot
        .and_then(|b| b["main_pending_approvals"].as_u64())
        .unwrap_or(0);
    s.main_pending_approvals.max(from_bot)
}

pub(super) fn choice_pending_approvals(
    s: &State,
    bot: Option<&Value>,
    index: usize,
    target: Option<&str>,
    saved: Option<&Value>,
) -> u64 {
    if index == 0 {
        return main_pending_approvals(s, bot);
    }
    if let Some(thread) = saved {
        return thread["pending_approvals"].as_u64().unwrap_or(0);
    }
    if target.is_some() {
        return 0;
    }
    if let Some(count) = s
        .private_thread
        .as_deref()
        .and_then(|id| s.threads.iter().find(|t| t["id"] == id))
        .and_then(|t| t["pending_approvals"].as_u64())
    {
        return count;
    }
    // When a member views their unnamed default private thread (`target == None`), the server
    // omits `own` from `threads` (`central::conversations`); fall back to pending cards shown.
    if s.thread.is_none() && s.private_thread.is_some() {
        return s
            .messages
            .iter()
            .filter(|m| matches!(m["role"].as_str(), Some("approval" | "question")))
            .filter(|m| m["action"]["status"] == "pending")
            .count() as u64;
    }
    0
}

pub(super) fn save_thread_rename(s: &mut State, bot: &str, thread: &str) {
    if !s.ready || s.busy {
        return;
    }
    let Some(ThreadTools {
        id,
        rename: Some(edit),
    }) = s.thread_tools.take()
    else {
        return;
    };
    if id != thread {
        return;
    }
    let trimmed = edit.text.trim().to_owned();
    let title = if trimmed.is_empty() {
        Some(None)
    } else {
        Some(Some(trimmed))
    };
    s.dispatch(Action::UpdateThreadMeta {
        bot: bot.to_owned(),
        thread: thread.to_owned(),
        title,
        pinned: None,
    });
}

pub(super) fn choose_thread(s: &mut State, tx: &rune::Tx, target: &Option<String>) {
    super::panels::close(s);
    super::chat_side::close_overlay(s);
    if s.thread != *target {
        s.select_thread(target.clone());
    }
    type_next(s, tx);
}

pub(in crate::view) fn thread_menu(s: &State, k: &Kit, narrow: bool) -> Option<menu::Menu> {
    let bot_id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|item| item["id"] == bot_id);
    let choices = conversation_choices(s, bot_id);
    let can_new = can_start_thread(s, bot);
    let recent = (narrow || !s.chat_side)
        .then(|| super::chat_side::recent::section(s, k))
        .flatten();
    if choices.len() < 2 && !can_new {
        let menu = menu::Menu::new(340.);
        return match recent {
            Some((cards, height)) => Some(menu.raw(cards, super::chat_side::WIDTH, height)),
            None => super::chat_side::has_activity_or_bookmarks(s, bot_id).then_some(menu),
        };
    }
    let team = bot.is_some_and(|item| item["team"].is_object());
    let row_height = if narrow { menu::SHEET_ROW } else { menu::ROW };
    let key_size = if narrow { 36.0 } else { 24.0 };
    let mut list = menu::Menu::new(340.0);
    for (index, (target, saved_thread)) in choices.into_iter().enumerate() {
        let title = choice_title(s, index, target, saved_thread);
        let pending = choice_pending_approvals(s, bot, index, target, saved_thread);
        let target = target.map(str::to_owned);
        let active = s.thread == target;
        let key = match (index, target.as_deref()) {
            (0, _) => "thread-main".into(),
            (_, None) => "thread-private".into(),
            (_, Some(id)) => format!("thread-{id}"),
        };
        let pinned = saved_thread.is_some_and(|t| t["pinned"] == true);
        let private_member_tab = team && target.as_deref().is_some_and(|id| id.starts_with("u-"));
        let editable = !s.chat_only()
            && !private_member_tab
            && saved_thread.is_some_and(|t| t["archived"] != true);
        let close = target
            .as_deref()
            .filter(|tid| !active && saved_thread.is_some() && closable(s, bot, tid))
            .and_then(|tid| {
                let mut scope = s.composition_scope()?;
                scope.conversation.thread = tid.to_owned();
                Some(scope)
            });
        let tools = s
            .thread_tools
            .as_ref()
            .filter(|tools| index != 0 && target.as_ref() == Some(&tools.id));
        if let Some(ThreadTools {
            id: tid,
            rename: None,
        }) = tools
            && (editable || close.is_some())
        {
            let mut actions = menu::Menu::new(340.0)
                .item("thread-actions-back", title, |s| s.thread_tools = None)
                .icon(&icons::ARROW_LEFT)
                .sep();
            if editable {
                let bot = bot_id.to_owned();
                let pin_id = tid.clone();
                let raw_title = saved_thread
                    .and_then(|t| t["title"].as_str())
                    .unwrap_or("")
                    .to_owned();
                let disabled = !s.ready || s.busy;
                actions = actions
                    .item(
                        format!("thread-pin-{tid}"),
                        tr(if pinned {
                            "取消置顶"
                        } else {
                            "置顶对话"
                        }),
                        move |s| {
                            s.thread_tools = None;
                            s.dispatch(Action::UpdateThreadMeta {
                                bot: bot.clone(),
                                thread: pin_id.clone(),
                                title: None,
                                pinned: Some(!pinned),
                            });
                        },
                    )
                    .icon(&icons::PIN)
                    .disabled(disabled)
                    .item(
                        format!("thread-rename-{tid}"),
                        tr("重命名对话"),
                        move |s| {
                            if let Some(tools) = &mut s.thread_tools {
                                let mut edit = rune::TextEdit::new(&raw_title);
                                edit.focused = true;
                                tools.rename = Some(edit);
                            }
                        },
                    )
                    .icon(&super::panels::icons::PENCIL)
                    .disabled(disabled);
            }
            if let Some(scope) = close {
                actions = actions
                    .sep()
                    .item(
                        format!("thread-close-{tid}"),
                        tr("关掉这个对话"),
                        move |s| request_thread_close(s, scope.clone()),
                    )
                    .icon(&icons::X)
                    .danger()
                    .disabled(thread_close_disabled(s));
            }
            return Some(actions);
        }
        if editable
            && let Some(ThreadTools {
                id: tid,
                rename: Some(edit),
            }) = tools
        {
            let disabled = !s.ready || s.busy;
            let bot_enter = bot_id.to_owned();
            let tid_enter = tid.to_owned();
            let bot_save = bot_id.to_owned();
            let tid_save = tid.to_owned();
            let field = crate::theme::well_state(
                k,
                rune_kit::TextInput::new(edit)
                    .label(tr("重命名对话"))
                    .placeholder(tr("对话名称"))
                    .width(None)
                    .height(28.0)
                    .disabled(disabled)
                    .on_edit(|s: &mut State| {
                        if let Some(edit) = s
                            .thread_tools
                            .as_mut()
                            .and_then(|tools| tools.rename.as_mut())
                        {
                            edit
                        } else {
                            // A trailing focus/blur/input event after dismissal must not panic.
                            s.edits.entry("thread-rename-sink".into()).or_default()
                        }
                    })
                    .on_submit(move |s: &mut State, _| {
                        save_thread_rename(s, &bot_enter, &tid_enter)
                    })
                    .on_key(|s: &mut State, event, _| {
                        if event.key == rune::Key::Escape {
                            if s.thread_tools
                                .as_ref()
                                .and_then(|tools| tools.rename.as_ref())
                                .is_some_and(|edit| edit.preedit().is_some())
                            {
                                return true;
                            }
                            s.thread_tools = None;
                            true
                        } else {
                            false
                        }
                    })
                    .plain()
                    .build(k),
                crate::theme::Field::new(edit.focused).disabled(disabled),
            )
            .key("thread-rename-input")
            .ml(4.0)
            .grow(1.0)
            .w(0.0)
            .min_w(0.0);
            let save_btn = icon_button_off(
                "thread-rename-save",
                tr("保存"),
                &icons::CHECK,
                key_size,
                k,
                disabled,
                move |s| save_thread_rename(s, &bot_save, &tid_save),
            );
            let cancel_btn = icon_button(
                "thread-rename-cancel",
                tr("取消"),
                &icons::X,
                key_size,
                k,
                |s| s.thread_tools = None,
            );
            list = list.raw(
                row()
                    .key(format!("thread-rename-row-{tid}"))
                    .w_full()
                    .gap(4.0)
                    .pr(2.0)
                    .center_y()
                    .child(field)
                    .child(save_btn)
                    .child(cancel_btn),
                320.0,
                row_height.max(32.0),
            );
            continue;
        }

        let has_actions = editable || close.is_some();
        if has_actions || pending > 0 || pinned {
            let lead = if pinned {
                let pin_key = target.as_deref().map_or_else(
                    || "thread-pinned".into(),
                    |id| format!("thread-pinned-{id}"),
                );
                Some(
                    rune::icon(&icons::PIN, 14.0)
                        .key(pin_key)
                        .color(k.c.text_accent)
                        .a11y_hidden(),
                )
            } else if index != 0 && team {
                Some(icons::hover_glyph(
                    &icons::USER,
                    16.0,
                    1.8,
                    [k.c.text_base, k.c.text_accent],
                    false,
                ))
            } else {
                None
            };
            let trailing = (pending > 0).then(|| {
                let badge_key = match (index, target.as_deref()) {
                    (0, _) => "thread-pending-main".into(),
                    (_, Some(id)) => format!("thread-pending-{id}"),
                    (_, None) => "thread-pending-private".into(),
                };
                super::badge::badge(
                    genmubot_client_core::i18n::t("待批 {0}", &[&pending.to_string()]),
                    super::badge::Tone::Warning,
                    k,
                )
                .key(badge_key)
            });
            let (tw, _) = rune::text::measure(&title, &[], font(k, 13.0, 500.0), None);
            let mut width = tw + 16.0;
            if lead.is_some() {
                width += 24.0;
            }
            if pending > 0 {
                width += 64.0;
            }
            if active {
                width += 24.0;
            }
            let target_select = target.clone();
            let line = super::menu::line(
                k,
                key,
                title.clone(),
                lead,
                trailing,
                false,
                Some(active),
                false,
            )
            .min_h(row_height)
            .grow(1.0)
            .w(0.0)
            .min_w(0.0)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                choose_thread(s, tx, &target_select);
            });
            let mut entry = row().w_full().gap(2.0).center_y().child(line);
            if let Some(tid) = target.as_deref() {
                entry = entry.key(format!("thread-row-{tid}"));
            }
            if has_actions && let Some(tid) = target {
                width += key_size + 2.0;
                entry = entry.child(
                    icon_button(
                        format!("thread-actions-{tid}"),
                        tr("更多操作"),
                        &icons::DOTS,
                        key_size,
                        k,
                        move |s| {
                            s.thread_tools = Some(ThreadTools {
                                id: tid.clone(),
                                rename: None,
                            })
                        },
                    )
                    .label(format!("{}, {title}", tr("更多操作"))),
                );
            }
            list = list.raw(entry, width, row_height);
        } else {
            list = list
                .item_tx(key, title, move |s: &mut State, tx| {
                    choose_thread(s, tx, &target);
                })
                .checked(active);
            if index != 0 && team {
                list = list.icon(&icons::USER);
            }
        }
    }
    if can_new {
        list = list
            .sep()
            .item_tx("thread-menu-new", tr("新对话"), |s: &mut State, tx| {
                super::panels::close(s);
                super::chat_side::close_overlay(s);
                type_next(s, tx);
                s.dispatch(Action::NewThread);
            })
            .icon(&icons::PLUS)
            .disabled(!s.ready || s.busy);
    }
    if let Some((cards, height)) = recent {
        list = list.raw(cards, super::chat_side::WIDTH, height);
    }
    Some(list)
}

pub(super) fn thread_closable(s: &State, bot: Option<&Value>) -> bool {
    s.thread
        .as_deref()
        .is_some_and(|thread| closable(s, bot, thread))
}

/// Whether this member may close `thread`, one of the open Bot's conversations.
pub(super) fn closable(s: &State, bot: Option<&Value>, thread: &str) -> bool {
    if thread == crate::composition::SHARED_CHAT_THREAD {
        return false;
    }
    let Some(saved) = s.threads.iter().find(|tab| tab["id"] == thread) else {
        return true;
    };
    if saved["archived"] == true {
        return false;
    }
    // Only the member who opened a parallel conversation can close it.
    if let Some(own) = s.private_thread.as_deref() {
        return thread != own
            && thread
                .strip_prefix(own)
                .is_some_and(|rest| rest.starts_with('-'));
    }
    let private_member_tab = thread.starts_with("u-") && bot.is_some_and(|b| b["team"].is_object());
    !s.chat_only() && !private_member_tab
}

pub(super) fn can_start_private_thread(s: &State) -> bool {
    s.private_thread.is_some()
        && s.thread.as_deref() != Some(crate::composition::SHARED_CHAT_THREAD)
}

pub(super) fn has_readiness_sheet(s: &State, bot: Option<&Value>, narrow: bool) -> bool {
    narrow
        && s.developer
        && bot.is_some_and(|bot| crate::model::chat_only(bot) && !bot["members"].is_array())
}

pub(super) struct MoreMenuFlags {
    pub(super) managing: bool,
    pub(super) new_thread: bool,
    pub(super) closing: bool,
    pub(super) readiness: bool,
    pub(super) computer_grants: bool,
    pub(super) exportable: bool,
}

impl MoreMenuFlags {
    pub(super) fn any(&self) -> bool {
        self.managing
            || self.new_thread
            || self.closing
            || self.readiness
            || self.computer_grants
            || self.exportable
    }
}

pub(super) fn more_menu_flags(s: &State, bot: Option<&Value>, narrow: bool) -> MoreMenuFlags {
    let room = bot.is_some_and(|b| b["members"].is_array());
    MoreMenuFlags {
        managing: !s.chat_only() && bot.is_none_or(|b| b["special"] != "cat"),
        new_thread: can_start_thread(s, bot),
        closing: !room && thread_closable(s, bot),
        readiness: has_readiness_sheet(s, bot, narrow),
        computer_grants: bot.is_some_and(|bot| bot_details::has_team_computer_grants(s, bot)),
        exportable: !s.messages.is_empty() && s.ready,
    }
}

pub(in crate::view) fn more_menu(
    s: &State,
    viewport_width: f32,
    narrow: bool,
) -> Option<menu::Menu> {
    let id = s.selected.clone()?;
    let bot = s.bots.iter().find(|bot| bot["id"] == id);
    let room = bot.is_some_and(|b| b["members"].is_array());
    let team = bot.is_some_and(|b| b["team"].is_object());
    let flags = more_menu_flags(s, bot, narrow);
    if !flags.any() {
        return None;
    }
    let MoreMenuFlags {
        managing,
        new_thread,
        closing,
        readiness,
        computer_grants,
        exportable,
    } = flags;
    let mut list = menu::Menu::new(272.0);
    if managing {
        let settings_id = id.clone();
        list = list
            .item(
                "bot-settings",
                tr(if room {
                    "成员和名称"
                } else {
                    "Bot 设置"
                }),
                move |s: &mut State| {
                    super::panels::close(s);
                    if room {
                        super::room::open(s, Some(&settings_id));
                    } else {
                        super::bot_details::open(s, &settings_id, viewport_width);
                    }
                },
            )
            .icon(if room {
                &icons::USERS
            } else {
                &icons::SLIDERS_HORIZONTAL
            });
    }
    if new_thread {
        list = list
            .item_tx("thread-new", tr("新对话"), |s: &mut State, tx| {
                super::panels::close(s);
                if s.ready && !s.busy {
                    type_next(s, tx);
                    s.dispatch(Action::NewThread);
                }
            })
            .icon(&icons::PLUS)
            .disabled(!s.ready || s.busy);
    }
    if readiness && let Some(path) = bot.and_then(crate::model::development_readiness_for) {
        list = list
            .item(
                READINESS_PANEL,
                tr("检查开发环境"),
                move |s: &mut State| {
                    super::panels::close(s);
                    open_panel(s, READINESS_PANEL, None);
                    super::bot_details::request_development_readiness(s, &path);
                },
            )
            .icon(&icons::LIST_CHECKS);
    }
    if computer_grants {
        list = list
            .item(COMPUTER_GRANTS_PANEL, tr(COMPUTER_GRANTS_TITLE), |s| {
                super::panels::close(s);
                open_panel(s, COMPUTER_GRANTS_PANEL, None);
            })
            .icon(&super::action_card::MONITOR);
    }
    if exportable {
        if managing || new_thread || readiness || computer_grants {
            list = list.sep();
        }
        let copy_bot = id.clone();
        list = list
            .item(
                "chat-export-copy",
                tr("复制整段对话 (Markdown)"),
                move |s: &mut State| {
                    super::panels::close(s);
                    if s.ready && !s.messages.is_empty() {
                        s.dispatch(Action::ExportThreadCopy {
                            bot: copy_bot.clone(),
                            thread: s.thread.clone(),
                        });
                    }
                },
            )
            .icon(&icons::COPY);
        if !team {
            let space_bot = id;
            list = list
                .item(
                    "chat-export-space",
                    tr("导出对话到资料空间"),
                    move |s: &mut State| {
                        super::panels::close(s);
                        if s.ready && !s.busy && !s.messages.is_empty() {
                            s.dispatch(Action::ExportThreadToSpace {
                                bot: space_bot.clone(),
                                thread: s.thread.clone(),
                            });
                        }
                    },
                )
                .icon(&icons::DOWNLOAD)
                .disabled(s.busy);
        }
    }
    if closing {
        if managing || new_thread || readiness || computer_grants || exportable {
            list = list.sep();
        }
        let close_off = thread_close_disabled(s);
        list = list
            .item("thread-close", tr("关掉这个对话"), |s: &mut State| {
                if let Some(scope) = s.composition_scope() {
                    request_thread_close(s, scope);
                }
            })
            .icon(&icons::X)
            .disabled(close_off);
        if close_off {
            let reason = if s.running {
                tr("回复完成后可关闭")
            } else if s.attachment_busy() {
                tr("附件处理完成后可关闭")
            } else if !s.ready {
                tr("后台尚未连接")
            } else {
                tr("操作完成后可关闭")
            };
            list = list.detail(reason);
        }
    }
    Some(list)
}

/// Resolve the active title and the other tabs' badge from the same set of visible threads.
pub(super) fn heading(
    s: &State,
    bot_id: &str,
    bot: Option<&Value>,
    name: &str,
) -> (String, String, bool, u64) {
    if bot.is_some_and(|b| b["members"].is_array()) {
        let members = bot
            .and_then(|b| b["members"].as_array())
            .map_or(0, Vec::len);
        return (
            name.to_owned(),
            genmubot_client_core::i18n::t("{0} 个 Bot", &[&members.to_string()]),
            false,
            0,
        );
    }
    let choices = conversation_choices(s, bot_id);
    let picker = choices.len() > 1 || can_start_thread(s, bot);
    let mut title = None;
    let mut pending = 0_u64;
    for (index, (target, saved)) in choices.into_iter().enumerate() {
        if target == s.thread.as_deref() {
            title.get_or_insert_with(|| choice_title(s, index, target, saved));
        } else {
            pending =
                pending.saturating_add(choice_pending_approvals(s, bot, index, target, saved));
        }
    }
    let provider = bot.filter(|_| s.developer).and_then(|b| {
        let catalog = s.catalogue(Some(bot_id));
        let vendor = b["vendor"].as_str().and_then(|vendor| {
            catalog["vendors"]
                .as_array()?
                .iter()
                .find(|item| item["id"] == vendor)?["name"]
                .as_str()
        });
        vendor.or_else(|| {
            Some(match b["provider"].as_str()? {
                "codex" => "Codex",
                "claude" => "Claude",
                "cursor" => "Grok Build",
                "antigravity" => "Antigravity",
                "opencode" => "OpenCode",
                "gemini" => "Gemini",
                other => other,
            })
        })
    });
    let subtitle = match provider.filter(|provider| !provider.is_empty()) {
        Some(provider) => format!("{name}\u{2003}{provider}"),
        None => name.to_owned(),
    };
    let title = title.unwrap_or_else(|| tr("主对话"));
    (title, subtitle, picker, pending)
}

/// Says beside the open conversation's name that the team reads it: the one a shared Bot has for
/// everybody, not a member's own nor an admin's extra one.
fn team_hint(s: &State, k: &Kit, bot: &Value) -> Option<El> {
    let team = &bot["team"];
    let member = crate::model::chat_only(bot);
    // Until a team Bot is shared, only admins have it.
    if !team.is_object() || (!member && team["department"].is_null()) {
        return None;
    }
    let shared = match s.thread.as_deref() {
        Some(id) => id == crate::composition::SHARED_CHAT_THREAD || team["main_thread"] == id,
        // A member's first conversation is their own where the Bot allows private ones.
        None => !member || (team["private"] != true && s.private_thread.is_none()),
    };
    shared.then(|| {
        text(tr("团队可见"))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .max_lines(1)
    })
}

/// Which of the Bot's conversations is open, beside the context ring. Its name takes what the
/// `chips` leave of `left` and goes where that is too little. That the team reads it is never
/// cut, so the chips make way for it. Overview's picker says both itself.
pub(super) fn open_conversation(
    s: &State,
    k: &Kit,
    bot: &Value,
    title: &str,
    chips: &mut Vec<El>,
    left: f32,
) -> Option<El> {
    if super::chat_side::on_overview(s) || conversation_choices(s, bot["id"].as_str()?).len() < 2 {
        return None;
    }
    let hint = team_hint(s, k, bot);
    // Less the button's own padding and gap.
    let left = left - 23.0 - span(hint.as_slice());
    if hint.is_some() {
        fit(chips, left);
    }
    let left = (left - span(chips)).min(160.0);
    let face = font(k, 12.0, 500.0);
    // A letter or two would say nothing.
    let named = left >= rune::text::measure(title, &[], face, None).0.min(48.0);
    if !named && hint.is_none() {
        return None;
    }
    let label = match hint {
        Some(_) => format!("{title}, {}", tr("团队可见")),
        None => title.to_owned(),
    };
    Some(
        capsule_chip(k, "chat-conversation", Some(label.clone()))
            .help(format!("{label}\n{}", tr("切换对话")))
            // The picker takes its place, so whoever is typing keeps the keyboard.
            .preserve_focus_on_press(!super::quota::PHONE)
            .children(named.then(|| {
                text(title.to_owned())
                    .font(face)
                    .color(k.c.text_base)
                    .max_lines(1)
                    .max_w(left)
                    .truncate()
            }))
            .children(hint)
            .on_press(|s: &mut State| {
                super::chat_side::open_tab(s, crate::model::ChatSideTab::Overview);
            }),
    )
}

/// The selector belongs to the selected Bot's overview, a row of its card below its identity.
pub(in crate::view) fn thread_picker(s: &State, k: &Kit, bot: &Value) -> Option<El> {
    let id = bot["id"]
        .as_str()
        .filter(|id| Some(*id) == s.selected.as_deref())?;
    let name = bot["name"].as_str().unwrap_or("Bot");
    let (title, subtitle, picker, pending) = heading(s, id, Some(bot), name);
    if !picker {
        return None;
    }
    let hint = team_hint(s, k, bot);
    let context = match hint {
        Some(_) => format!("{title}, {}, {subtitle}", tr("团队可见")),
        None => format!("{title}, {subtitle}"),
    };
    let value = row()
        .gap(6.0)
        .center_y()
        .child(
            text(title)
                .key("chat-heading")
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(hint)
        .children(
            super::sidebar::approval_badge(pending, k)
                .map(|badge| badge.key("thread-pending-badge")),
        );
    let label = tr("切换对话");
    let field = row()
        .key(THREAD_MENU)
        .w_full()
        .min_w(0.0)
        .help(format!("{label}\n{context}"));
    let open = s.panel.as_deref() == Some(THREAD_MENU);
    let picker = crate::view::list_row::boxed(
        k,
        field
            .label(label)
            .a11y_value(context)
            .role("combobox")
            .expanded(open)
            .focusable(true)
            .h(36.0)
            .pl(12.0)
            .pr(10.0)
            .gap(6.0)
            .center_y()
            .child(value.grow(1.0).min_w(0.0))
            .child(crate::view::menu_chevron(open, 14.0).color(k.c.text_weak))
            .on_press(|s: &mut State| open_panel(s, THREAD_MENU, None)),
    );
    Some(goes_on_typing(s, picker))
}
