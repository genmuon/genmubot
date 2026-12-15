//! Native conversation title, bookmarks and composer.
use super::*;
use crate::model::ThreadTools;

#[path = "composer_mentions.rs"]
pub(super) mod mentions;

pub(crate) const CLOSE_THREAD_PANEL: &str = "close-thread";
pub(super) const CLOSE_THREAD_TITLE: &str = "关掉这个对话？";
const CLOSE_THREAD_DETAILS: &str = "这段对话会从聊天里消失，Bot 的记忆还在。";
pub(super) const SEND_MODE: &str = "composer-queue-send";
pub(super) const SEND_MENU: &str = "composer-send-options";
pub(crate) const THREAD_MENU: &str = "chat-thread-picker";
pub(crate) const MORE_MENU: &str = "chat-more";
/// The context ring in the toolbar, and the menu it opens.
pub(crate) const CONTEXT_MENU: &str = "dev-capsule-context";
pub(super) const ROOM_MODE_PILL: &str = "room-mode-pill";
pub(crate) const ROOM_MODE_MENU: &str = "room-mode-menu";
pub(super) const ROOM_SUMMARIZE_BTN: &str = "room-summarize-btn";
pub(crate) const ROOM_SUMMARIZE_MENU: &str = "room-summarize-menu";
pub(super) const READINESS_PANEL: &str = "chat-development-readiness";
pub(super) const COMPUTER_GRANTS_PANEL: &str = "chat-computer-grants";
pub(super) const COMPUTER_GRANTS_TITLE: &str = "我的电脑授权";

fn composer_send_enabled(s: &State) -> bool {
    s.ready
        && !archived(s)
        && s.selected
            .as_deref()
            .is_some_and(|bot| !s.send_waits_for_computer(bot) && !s.node_model_unavailable(bot))
        && !s.chat_loading
        && !s.local_execution_unavailable()
        && s.conversation_model_status().is_none()
        && !s.busy
        && !s.long_send_active()
        && s.attachments_ready()
        && !s.attachment_busy()
        && (!s.composer.text.trim().is_empty()
            || !s.selected_attachments().is_empty()
            || !s.selected_repositories().is_empty())
}

fn stop_reply(s: &mut State) {
    if s.ready
        && s.running
        && s.may_stop()
        && let Some((task, _, _)) = s.thinking.first()
    {
        s.dispatch(Action::Stop(task.clone()));
    }
}

pub(super) fn send_menu(s: &State) -> menu::Menu {
    use crate::model::SendOrigin;
    let send = s.running && composer_send_enabled(s) && s.composer.preedit().is_none();
    let room = s.is_room_selected();
    let mut menu = menu::Menu::new(292.0);
    if !room && s.follow_up_target().is_some() {
        menu = menu
            .item("composer-follow-up", tr("补充当前任务"), |s| {
                super::panels::close(s);
                if s.running && s.follow_up_target().is_some() {
                    s.queue_send();
                }
            })
            .detail(tr("来不及补充时自动排队"))
            .icon(&icons::ARROW_UP_SEND)
            .disabled(!send);
    }
    menu.item("composer-queue", tr("排队发送"), |s| {
        super::panels::close(s);
        s.send_with(SendOrigin::QueuedComposer);
    })
    .detail(if cfg!(any(target_os = "ios", target_os = "android")) {
        tr("当前任务完成后再发送")
    } else {
        format!("{} · Alt+Enter", tr("当前任务完成后再发送"))
    })
    .icon(&super::panels::icons::FILE_TEXT)
    .disabled(!send || s.queued_messages.is_none())
    .sep()
    .item("composer-supplement", tr("打断并补充"), |s| {
        super::panels::close(s);
        if let Some(task) = s.supplement_task.clone() {
            s.send_with(SendOrigin::SupplementComposer(task));
        }
    })
    .detail(tr("会停止正在执行的命令"))
    .icon(&icons::ARROW_UP_SEND)
    .disabled(!send || s.supplement_task.is_none())
    .item("composer-stop", tr("停止当前任务"), |s| {
        super::panels::close(s);
        stop_reply(s);
    })
    .icon(&icons::SQUARE)
    .danger()
    .disabled(!s.ready || !s.running || !s.may_stop())
}

fn open_send_menu(s: &mut State, at: [f32; 2]) {
    if s.ready && s.running {
        open_panel(s, SEND_MENU, None);
        s.menu_at = Some(at);
    }
}

/// Work the Bot does in the background for this conversation, each with its own Stop: a message
/// sent here leaves it going.
fn background_runs(s: &State, k: &Kit) -> Option<El> {
    if s.background.is_empty() {
        return None;
    }
    let disabled = !s.ready;
    let mut list = col().key("composer-background").px(12.0).pt(10.0).gap(4.0);
    for run in &s.background {
        let task = run.task_id.clone();
        list = list.child(
            row()
                .key(format!("background-{task}"))
                .gap(6.0)
                .center_y()
                .child(
                    text(genmubot_client_core::i18n::t(
                        "后台进行中：{0}",
                        &[run.title.as_str()],
                    ))
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .max_lines(1)
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    crate::theme::Button::new(tr("停止"))
                        .variant(rune_kit::ButtonVariant::Ghost)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(disabled)
                        .on_press(move |s| s.dispatch(Action::Stop(task.clone())))
                        .build(k)
                        .key(format!("background-stop-{}", run.task_id)),
                ),
        );
    }
    Some(list)
}

fn queued_row_label(s: &State, message: &crate::model::QueuedMessage) -> String {
    let attachments = s
        .messages
        .iter()
        .find(|m| m["role"] == "user" && m["task_id"] == message.task)
        .and_then(|m| m["attachments"].as_array());
    let names: Vec<&str> = attachments
        .into_iter()
        .flatten()
        .filter_map(|file| {
            file["filename"]
                .as_str()
                .or_else(|| file["name"].as_str())
                .filter(|name| !name.is_empty())
        })
        .collect();
    let attachment_label = if !names.is_empty() {
        Some(names.join(", "))
    } else if let Some(count) = attachments.map(Vec::len).filter(|&n| n > 0) {
        Some(genmubot_client_core::i18n::t(
            "附件 ({0})",
            &[&count.to_string()],
        ))
    } else if message.has_attachments {
        Some(tr("附件"))
    } else {
        None
    };
    let text_empty = message.text.trim().is_empty();
    match (text_empty, attachment_label) {
        (true, Some(label)) => label,
        (true, None) => tr("附件"),
        (false, Some(label)) => format!("{} · {label}", message.text),
        (false, None) => message.text.clone(),
    }
}

fn can_promote_queued(s: &State, message: &crate::model::QueuedMessage) -> bool {
    s.ready
        && !s.busy
        && !s.chat_loading
        && !archived(s)
        && !s.local_execution_unavailable()
        && s.conversation_model_status().is_none()
        && s.selected
            .as_deref()
            .is_some_and(|bot| !s.send_waits_for_computer(bot) && !s.node_model_unavailable(bot))
        && s.running
        && s.follow_up.is_some()
        && s.supplement_task.is_some()
        && !message.held
        && !message.receiving
        && (!message.text.trim().is_empty() || message.has_attachments)
        && s.queue_editor
            .as_ref()
            .is_none_or(|edit| edit.task != message.task)
}

fn promote_queued_message(s: &mut State, task: &str, expected: &str) {
    let Some(target) = s.supplement_task.clone() else {
        return;
    };
    if !s.queued_messages.as_ref().is_some_and(|messages| {
        messages
            .iter()
            .any(|m| m.task == task && m.text == expected && can_promote_queued(s, m))
    }) {
        return;
    }
    let already_pending = s.actions.iter().any(|action| match action {
        Action::PromoteQueued { .. } | Action::Send { .. } => true,
        Action::Scoped { action, .. } => {
            matches!(
                action.as_ref(),
                Action::PromoteQueued { .. } | Action::Send { .. }
            )
        }
        _ => false,
    });
    if already_pending {
        return;
    }
    if crate::composition::protected_chat_text(expected) {
        s.error = Some(crate::composition::protected_chat_notice());
        return;
    }
    let Some(scope) = s.composition_scope() else {
        return;
    };
    s.dispatch(Action::PromoteQueued {
        target,
        scope,
        task: task.to_owned(),
        expected: expected.to_owned(),
    });
}

fn edit_queued(s: &mut State, task: &str, expected: &str) {
    let mut text = rune::TextEdit::new(expected);
    s.composer.focused = false;
    text.focused = true;
    s.queue_editor = Some(crate::model::QueueEditor {
        task: task.to_owned(),
        expected: expected.to_owned(),
        text,
    });
}

fn save_queue_editor(s: &mut State) -> bool {
    if !s.ready || s.busy || s.chat_loading {
        return false;
    }
    let Some(scope) = s.composition_scope() else {
        return false;
    };
    let Some(edit) = &s.queue_editor else {
        return false;
    };
    if edit.text.preedit().is_some() || edit.text.text == edit.expected {
        return false;
    }
    let Some(message) = s.queued_messages.as_ref().and_then(|items| {
        items
            .iter()
            .find(|row| row.task == edit.task && row.text == edit.expected && !row.receiving)
    }) else {
        return false;
    };
    if edit.text.text.trim().is_empty() && !message.has_attachments {
        return false;
    }
    if crate::composition::protected_chat_text(&edit.text.text) {
        s.error = Some(crate::composition::protected_chat_notice());
        return true;
    }
    s.dispatch(Action::EditQueued {
        scope,
        task: edit.task.clone(),
        expected: edit.expected.clone(),
        content: edit.text.text.clone(),
        resume: false,
    });
    true
}

pub(super) fn start_new_thread_shortcut(s: &mut State) -> bool {
    if !s.ready {
        return false;
    }
    let Some(id) = s.selected.as_deref() else {
        return false;
    };
    let bot = s.bots.iter().find(|b| b["id"].as_str() == Some(id));
    if !can_start_thread(s, id, bot) {
        return false;
    }
    s.dispatch(Action::NewThread);
    true
}

pub(crate) fn can_start_thread(s: &State, bot_id: &str, bot: Option<&Value>) -> bool {
    let Some(bot) = bot else {
        return false;
    };
    let is_room = bot["members"].is_array();
    let is_special = bot["special"].as_str().is_some_and(|v| !v.is_empty());
    let is_sleeping = super::quota::sleeping(s, bot_id);
    let allowed = !s.chat_only() || can_start_private_thread(s);
    !is_room && !is_special && !is_sleeping && allowed
}

pub(super) fn cycle_thread(s: &mut State, delta: isize) -> bool {
    let Some(bot) = s.selected.as_deref() else {
        return false;
    };
    let choices = conversation_choices(s, bot);
    if choices.len() < 2 {
        return false;
    }
    let current = choices
        .iter()
        .position(|(target, _)| *target == s.thread.as_deref())
        .unwrap_or(0);
    let next = (current as isize + delta).rem_euclid(choices.len() as isize) as usize;
    if choices[next].0 != s.thread.as_deref() {
        s.select_thread(choices[next].0.map(str::to_owned));
    }
    true
}

fn visible_bot_ids(s: &State) -> Vec<String> {
    let mut bots: Vec<usize> = s
        .bots
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            b["hidden"] != true
                && b["deleted"] != true
                && b["id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty() && !super::quota::sleeping(s, id))
        })
        .map(|(i, _)| i)
        .collect();
    bots.sort_by_key(|i| s.bots[*i]["main"] != true);
    let pinned: Vec<usize> = bots
        .iter()
        .copied()
        .filter(|i| s.bots[*i]["pinned"] == true)
        .collect();
    bots.retain(|i| !pinned.contains(i));
    let is_team = |i: &usize| s.bots[*i]["team"].is_object();
    let needs = |i: &usize| {
        s.bots[*i]["pending_actions"].as_u64().unwrap_or(0) > 0
            || (s.bots[*i]["unread"] == true
                && s.bots[*i]["unread_failed"].as_bool().unwrap_or_else(|| {
                    !s.bots[*i]["team"].is_object() && s.bots[*i]["last_failed"] == true
                }))
    };
    let (team_pinned, personal_pinned): (Vec<_>, Vec<_>) = pinned.into_iter().partition(is_team);
    let (team, personal): (Vec<_>, Vec<_>) = bots.into_iter().partition(is_team);
    let (waiting, normal): (Vec<_>, Vec<_>) = personal.into_iter().partition(needs);

    let mut ordered = Vec::with_capacity(
        personal_pinned.len() + waiting.len() + team_pinned.len() + team.len() + normal.len(),
    );
    ordered.extend(personal_pinned);
    ordered.extend(waiting);
    ordered.extend(team_pinned);
    if !team.is_empty() {
        let dept_of = |i: &usize| s.bots[*i]["team"]["department"].as_str().map(str::to_owned);
        let mut departments: Vec<Option<String>> = team.iter().map(dept_of).collect();
        departments.sort_by_key(|id| (id.is_none(), id.clone()));
        departments.dedup();
        for department in departments {
            ordered.extend(team.iter().copied().filter(|i| dept_of(i) == department));
        }
    }
    let mut group_ids: Vec<Option<&str>> = vec![None];
    group_ids.extend(s.groups.iter().filter_map(|g| g["id"].as_str().map(Some)));
    for gid in group_ids {
        ordered.extend(
            normal
                .iter()
                .copied()
                .filter(|i| s.bots[*i]["group_id"].as_str().filter(|v| !v.is_empty()) == gid),
        );
    }
    for i in normal {
        if !ordered.contains(&i) {
            ordered.push(i);
        }
    }
    ordered
        .into_iter()
        .filter_map(|i| s.bots[i]["id"].as_str().map(str::to_owned))
        .collect()
}

pub(super) fn switch_visible_bot(s: &mut State, index: usize) -> bool {
    let ids = visible_bot_ids(s);
    let Some(id) = ids.get(index) else {
        return false;
    };
    s.select_bot(id.clone());
    true
}

fn latest_editable_turn(s: &State) -> Option<String> {
    if !s.ready
        || s.busy
        || s.chat_loading
        || s.running
        || archived(s)
        || s.is_room_selected()
        || s.long_send_active()
    {
        return None;
    }
    let message = s.messages.iter().rev().find(|m| m["role"] == "user")?;
    if s.other_author(message).is_some() || message["failed"] == true {
        return None;
    }
    let status = message["task_status"].as_str();
    let task = message["task_id"]
        .as_str()
        .filter(|task| !task.is_empty())?;
    if matches!(status, Some("queued" | "running")) || message["streaming"] == true {
        return None;
    }
    s.retry_sources
        .get(task)
        .is_some_and(|sent| sent.attachment_ids.is_empty())
        .then(|| task.to_owned())
}

fn queued_messages(s: &State, k: &Kit, narrow: bool) -> Option<El> {
    let messages = s.queued_messages.as_deref().unwrap_or_default();
    if messages.is_empty() && s.queue_editor.is_none() {
        return None;
    }
    let disabled = !s.ready || s.busy || s.chat_loading;
    let look = super::icon_key::Look::default().disabled(disabled);
    let size = if narrow { 36.0 } else { 26.0 };
    let row_height = if narrow { 40.0 } else { 32.0 };
    let list_height = row_height * messages.len().min(3) as f32;
    let mut list = col().w_full();
    for message in messages {
        let task = &message.task;
        let expected = &message.text;
        let label = queued_row_label(s, message);
        let look = look.disabled(disabled || message.receiving);
        let label = if message.receiving {
            format!("{} · {label}", tr("正在发送"))
        } else if message.held {
            format!("{} · {label}", tr("已暂停"))
        } else if s.follow_up == Some(true)
            && message.follow_up.is_some()
            && message.follow_up == s.supplement_task
        {
            format!("{} · {label}", tr("待补充"))
        } else {
            label
        };
        let promote = if message.held {
            let task = task.clone();
            let expected = expected.clone();
            Some(
                link_capsule(
                    k,
                    &format!("queue-resume-{task}"),
                    &tr("继续"),
                    k.c.text_accent,
                    None,
                )
                .disabled(disabled)
                .on_press(move |s: &mut State| {
                    if let Some(scope) = s.composition_scope() {
                        s.dispatch(Action::EditQueued {
                            scope,
                            task: task.clone(),
                            expected: expected.clone(),
                            content: expected.clone(),
                            resume: true,
                        });
                    }
                }),
            )
        } else {
            can_promote_queued(s, message).then(|| {
                let task = task.clone();
                let expected = expected.clone();
                link_capsule(
                    k,
                    &format!("queue-promote-{task}"),
                    &if narrow {
                        tr("打断")
                    } else {
                        tr("打断并补充")
                    },
                    k.c.text_accent,
                    None,
                )
                .label(tr("打断并补充"))
                .on_press(move |s: &mut State| promote_queued_message(s, &task, &expected))
            })
        };
        let edit = super::icon_key::icon_key(
            format!("queue-edit-{task}"),
            tr("编辑排队消息"),
            &super::panels::icons::PENCIL,
            size,
            k,
            look.disabled(disabled || message.receiving || s.queue_editor.is_some()),
            {
                let task = task.clone();
                let expected = expected.clone();
                move |s| edit_queued(s, &task, &expected)
            },
        );
        let cancel = super::icon_key::icon_key(
            format!("queue-cancel-{task}"),
            tr("撤回排队消息"),
            &icons::X,
            size,
            k,
            look,
            {
                let task = task.clone();
                let expected = expected.clone();
                move |s| {
                    if let Some(scope) = s.composition_scope() {
                        s.dispatch(Action::CancelQueued {
                            scope,
                            task: task.clone(),
                            expected: expected.clone(),
                        });
                    }
                }
            },
        );
        list = list.child(
            row()
                .key(format!("queued-{task}"))
                .h(row_height)
                .transition(rune::Transition::asymmetric(
                    rune::Transition::offset(0.0, 6.0).combined(rune::Transition::opacity()),
                    rune::Transition::offset(8.0, 0.0),
                ))
                .transition_motion(
                    rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
                    rune::Curve::tween(0.10, rune::Easing::EASE_OUT),
                )
                .gap(6.0)
                .center_y()
                .child(
                    text(label)
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .children(promote)
                .child(edit)
                .child(cancel)
                // The last rule separates the queue from the draft. Each rule moves with its row.
                .child(
                    crate::theme::hairline(k)
                        .key(format!("queue-rule-{task}"))
                        .pin(Some(0.0), None, Some(0.0), Some(0.0))
                        .a11y_hidden(),
                ),
        );
    }
    // A message sent while the Bot waits on an approval card queues instead of cutting it short.
    let card_waiting = s
        .messages
        .iter()
        .any(|m| m["role"] == "approval" && m["action"]["status"] == "pending");
    let mut queue = col()
        .key("composer-queue-list")
        .transition(rune::Transition::reveal(rune::Edge::Bottom))
        .transition_motion(
            rune::Curve::tween(0.20, rune::Easing::EASE_OUT),
            rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
        )
        .px(12.0)
        .pt(10.0)
        .gap(4.0)
        .children((!messages.is_empty()).then(|| {
            text(if card_waiting && messages.iter().any(|m| !m.held) {
                tr("Bot 在等你批准，这些消息排在后面")
            } else {
                tr("已排队")
            })
            .font(font(k, 12.0, 500.0))
            .color(k.c.text_muted)
        }))
        .children((!messages.is_empty()).then(|| {
            col()
                .key("composer-queue-scroll")
                .w_full()
                .h(list_height)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list)
        }));
    if let Some(edit) = &s.queue_editor {
        let message = messages.iter().find(|row| row.task == edit.task);
        let changed = message.is_none_or(|m| m.text != edit.expected);
        let valid = edit.text.preedit().is_none()
            && if changed {
                !edit.text.text.trim().is_empty() && s.composer.preedit().is_none()
            } else {
                message.is_some_and(|m| {
                    !m.receiving
                        && edit.text.text != edit.expected
                        && (!edit.text.text.trim().is_empty() || m.has_attachments)
                })
            };
        let input = rune::text_input(&edit.text, font(k, 14.0, 400.0))
            .key("queued-input")
            .label(tr("编辑排队消息"))
            .color(k.c.text_base)
            .caret(k.c.text_base, k.selection())
            .w_full()
            .on_edit(|s: &mut State| {
                &mut s.queue_editor.as_mut().expect("visible queue editor").text
            })
            .on_input_paste(|s: &mut State, content, _| {
                if crate::composition::protected_chat_text(content.text()) {
                    s.error = Some(crate::composition::protected_chat_notice());
                    true
                } else {
                    false
                }
            })
            .on_input_change(|s: &mut State, _| {
                if let Some(edit) = &mut s.queue_editor
                    && edit.text.preedit().is_none()
                    && crate::composition::protected_chat_text(&edit.text.text)
                {
                    edit.text = rune::TextEdit::new("");
                    s.error = Some(crate::composition::protected_chat_notice());
                }
            })
            .on_input_key(|s: &mut State, event, _| {
                if s.queue_editor
                    .as_ref()
                    .is_some_and(|edit| edit.text.preedit().is_some())
                {
                    return false;
                }
                if event.key == rune::Key::Escape {
                    s.queue_editor = None;
                    return true;
                }
                if event.key == rune::Key::Enter {
                    let submits = !cfg!(any(target_os = "ios", target_os = "android"))
                        && if s.send_key == "mod" {
                            event.mods.cmd || event.mods.ctrl
                        } else {
                            !event.mods.shift
                        };
                    if submits {
                        save_queue_editor(s);
                        return true;
                    }
                }
                false
            });
        queue = queue.child(
            col()
                .gap(6.0)
                .padding(8.0)
                .radius(crate::theme::radius::MD)
                .fill(k.c.text_base.alpha(0.05))
                .children(changed.then(|| {
                    text(tr("原消息已变化，修改尚未发送"))
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_muted)
                }))
                .child(rune::auto_grow(input, 1, 3))
                .child(
                    row()
                        .gap(6.0)
                        .child(el().grow(1.0))
                        .child(
                            crate::theme::Button::new(tr("取消"))
                                .variant(rune_kit::ButtonVariant::Ghost)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press(|s| s.queue_editor = None)
                                .build(k)
                                .key("queue-edit-dismiss"),
                        )
                        .child(
                            crate::theme::Button::new(if changed {
                                tr("加入草稿")
                            } else {
                                tr("保存")
                            })
                            .variant(rune_kit::ButtonVariant::Submit)
                            .control_size(rune_kit::ControlSize::Small)
                            .disabled(disabled || !valid)
                            .on_press(move |s| {
                                if changed {
                                    if let Some(edit) = s.queue_editor.take() {
                                        let end = s.composer.text.len();
                                        s.composer.anchor = end;
                                        s.composer.focus = end;
                                        let gap = if end == 0 { "" } else { "\n\n" };
                                        s.composer.insert(&format!("{gap}{}", edit.text.text));
                                        s.composer_edited();
                                    }
                                } else {
                                    save_queue_editor(s);
                                }
                            })
                            .build(k)
                            .key("queue-edit-save"),
                        ),
                ),
        );
    }
    Some(queue)
}

fn thread_close_disabled(s: &State) -> bool {
    !s.ready || s.running || s.busy || s.attachment_busy()
}

// Both menus use one confirmation. A saved tab can be closed in place, but only
// while its original Bot, backend session and permission still match.
fn can_close_target(s: &State, scope: &crate::composition::Scope) -> bool {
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

fn request_thread_close(s: &mut State, scope: crate::composition::Scope) {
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

pub(super) fn close_thread_details(s: &State) -> String {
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

pub(super) fn close_thread_panel(s: &State, k: &Kit) -> El {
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
    super::confirm_dialog::Confirm {
        title: &tr(CLOSE_THREAD_TITLE),
        body,
        confirm: &tr("关掉这个对话"),
        danger: false,
        busy: s.busy,
        blocked: !available,
        cancel_key: "thread-close-cancel",
        confirm_key: "thread-close-confirm",
    }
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

pub(super) fn archived(s: &State) -> bool {
    s.thread.as_deref().is_some_and(|id| {
        s.threads
            .iter()
            .any(|tab| tab["id"] == id && tab["archived"] == true)
    })
}

/// Keep the saved row next to its target. The heading only formats the active title, and
/// the menu can read badges and pins without searching the full list again for every row.
fn conversation_choices<'a>(s: &'a State, bot: &str) -> Vec<(Option<&'a str>, Option<&'a Value>)> {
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

fn choice_title(s: &State, index: usize, target: Option<&str>, saved: Option<&Value>) -> String {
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
    let title = thread["title"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map_or_else(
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
        format!("{} · {title}", tr("归档"))
    } else {
        title
    };
    match thread["owner"].as_str().filter(|v| !v.is_empty()) {
        Some(owner) => format!("{owner} · {title}"),
        None => title,
    }
}

fn main_pending_approvals(s: &State, bot: Option<&Value>) -> u64 {
    let from_bot = bot
        .and_then(|b| b["main_pending_approvals"].as_u64())
        .unwrap_or(0);
    s.main_pending_approvals.max(from_bot)
}

fn choice_pending_approvals(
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

fn save_thread_rename(s: &mut State, bot: &str, thread: &str) {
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

fn choose_thread(s: &mut State, target: &Option<String>) {
    super::panels::close(s);
    super::chat_side::close_overlay(s);
    if s.thread != *target {
        s.select_thread(target.clone());
    }
}

pub(super) fn thread_menu(s: &State, k: &Kit, narrow: bool) -> Option<menu::Menu> {
    let bot_id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|item| item["id"] == bot_id);
    let choices = conversation_choices(s, bot_id);
    let can_new = can_start_thread(s, bot_id, bot);
    if choices.len() < 2 && !can_new {
        return None;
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
            .on_press(move |s: &mut State| {
                choose_thread(s, &target_select);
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
                    .label(format!("{} · {title}", tr("更多操作"))),
                );
            }
            list = list.raw(entry, width, row_height);
        } else {
            list = list
                .item(key, title, move |s: &mut State| {
                    choose_thread(s, &target);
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
            .item("thread-menu-new", tr("新对话"), |s: &mut State| {
                super::panels::close(s);
                super::chat_side::close_overlay(s);
                s.dispatch(Action::NewThread);
            })
            .icon(&icons::PLUS)
            .disabled(!s.ready || s.busy);
    }
    Some(list)
}

fn thread_closable(s: &State, bot: Option<&Value>) -> bool {
    s.thread
        .as_deref()
        .is_some_and(|thread| closable(s, bot, thread))
}

/// Whether this member may close `thread`, one of the open Bot's conversations.
fn closable(s: &State, bot: Option<&Value>, thread: &str) -> bool {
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

fn can_start_private_thread(s: &State) -> bool {
    s.private_thread.is_some()
        && s.thread.as_deref() != Some(crate::composition::SHARED_CHAT_THREAD)
}

fn has_readiness_sheet(s: &State, bot: Option<&Value>, narrow: bool) -> bool {
    narrow
        && s.developer
        && bot.is_some_and(|bot| crate::model::chat_only(bot) && !bot["members"].is_array())
}

struct MoreMenuFlags {
    managing: bool,
    new_thread: bool,
    closing: bool,
    readiness: bool,
    computer_grants: bool,
    exportable: bool,
}

impl MoreMenuFlags {
    fn any(&self) -> bool {
        self.managing
            || self.new_thread
            || self.closing
            || self.readiness
            || self.computer_grants
            || self.exportable
    }
}

fn more_menu_flags(s: &State, id: &str, bot: Option<&Value>, narrow: bool) -> MoreMenuFlags {
    let room = bot.is_some_and(|b| b["members"].is_array());
    MoreMenuFlags {
        managing: !s.chat_only(),
        new_thread: can_start_thread(s, id, bot),
        closing: !room && thread_closable(s, bot),
        readiness: has_readiness_sheet(s, bot, narrow),
        computer_grants: bot.is_some_and(|bot| bot_details::has_team_computer_grants(s, bot)),
        exportable: !s.messages.is_empty() && s.ready,
    }
}

pub(super) fn more_menu(s: &State, viewport_width: f32, narrow: bool) -> Option<menu::Menu> {
    let id = s.selected.clone()?;
    let bot = s.bots.iter().find(|bot| bot["id"] == id);
    let room = bot.is_some_and(|b| b["members"].is_array());
    let team = bot.is_some_and(|b| b["team"].is_object());
    let flags = more_menu_flags(s, &id, bot, narrow);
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
            .item("thread-new", tr("新对话"), |s: &mut State| {
                super::panels::close(s);
                if s.ready && !s.busy {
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

pub(crate) fn dev_context_path(bot_id: &str, thread: Option<&str>) -> String {
    let encoded_bot = crate::composition::encode(bot_id);
    match thread.filter(|t| !t.is_empty()) {
        Some(t) => format!(
            "/bots/{encoded_bot}/dev-context?thread={}",
            crate::composition::encode(t)
        ),
        None => format!("/bots/{encoded_bot}/dev-context"),
    }
}

/// Whether the toolbar reads this conversation's context: a wide window and a plain Bot.
/// Everyone gets the context ring; only developers get the repository and PR chips.
fn context_eligible(bot: Option<&Value>, narrow: bool) -> bool {
    !narrow && bot.is_some_and(|b| !b["members"].is_array() && b["special"].is_null())
}

fn dev_context_value<'a>(s: &'a State, bot_id: &str) -> Option<&'a Value> {
    let path = dev_context_path(bot_id, s.thread.as_deref());
    s.panel_cache.get(&path).filter(|value| value.is_object())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContextTone {
    Normal,
    Warning,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContextCategoryKey {
    Messages,
    McpTools,
    SystemTools,
    SystemPrompt,
    Skills,
    Memory,
}

impl ContextCategoryKey {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "messages" => Some(Self::Messages),
            "mcp_tools" => Some(Self::McpTools),
            "system_tools" => Some(Self::SystemTools),
            "system_prompt" => Some(Self::SystemPrompt),
            "skills" => Some(Self::Skills),
            "memory" => Some(Self::Memory),
            _ => None,
        }
    }

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::McpTools => "mcp-tools",
            Self::SystemTools => "system-tools",
            Self::SystemPrompt => "system-prompt",
            Self::Skills => "skills",
            Self::Memory => "memory",
        }
    }

    pub(super) const fn label_key(self) -> &'static str {
        match self {
            Self::Messages => "对话消息",
            Self::McpTools => "MCP 工具",
            Self::SystemTools => "系统工具",
            Self::SystemPrompt => "系统提示词",
            Self::Skills => "技能",
            Self::Memory => "记忆文件",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ContextBreakdownItem {
    pub(super) name: String,
    pub(super) tokens: u64,
    pub(super) shared: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ContextBreakdownCategory {
    pub(super) key: ContextCategoryKey,
    pub(super) tokens: u64,
    pub(super) items: Vec<ContextBreakdownItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DevContextMeter {
    pub(super) used_tokens: u64,
    pub(super) max_tokens: Option<u64>,
    pub(super) pct: Option<u64>,
    pub(super) turns: u64,
    continuation: bool,
    pub(super) model: Option<String>,
    pub(super) last_compacted_at: Option<String>,
    pub(super) free_tokens: Option<u64>,
    pub(super) breakdown: Vec<ContextBreakdownCategory>,
}

impl DevContextMeter {
    fn parse(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let used_tokens = value["used_tokens"].as_u64().unwrap_or(0);
        let turns = value["turns"].as_u64().unwrap_or(0);
        if used_tokens == 0 && turns == 0 {
            return None;
        }
        let max_tokens = value["max_tokens"].as_u64().filter(|&m| m > 0);
        let pct = value["pct"]
            .as_u64()
            .or_else(|| max_tokens.map(|max| ((used_tokens.saturating_mul(100)) / max).min(100)));
        let free_tokens = value["free_tokens"]
            .as_u64()
            .or_else(|| max_tokens.map(|max| max.saturating_sub(used_tokens)));
        let breakdown = value["breakdown"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        let key = ContextCategoryKey::parse(entry["key"].as_str()?)?;
                        let tokens = entry["tokens"].as_u64().unwrap_or(0);
                        let items = entry["items"]
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|item| {
                                        let name = item["name"]
                                            .as_str()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())?
                                            .to_owned();
                                        let tokens = item["tokens"].as_u64().unwrap_or(0);
                                        let shared = item["shared"] == true;
                                        Some(ContextBreakdownItem {
                                            name,
                                            tokens,
                                            shared,
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Some(ContextBreakdownCategory { key, tokens, items })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            used_tokens,
            max_tokens,
            pct,
            turns,
            continuation: value["continuation"] == true,
            model: value["model"]
                .as_str()
                .filter(|m| !m.trim().is_empty())
                .map(str::to_owned),
            last_compacted_at: value["last_compacted_at"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
            free_tokens,
            breakdown,
        })
    }

    pub(super) fn tone(&self) -> ContextTone {
        match self.pct {
            Some(pct) if pct >= 90 => ContextTone::Danger,
            Some(pct) if pct >= 75 => ContextTone::Warning,
            _ => ContextTone::Normal,
        }
    }

    pub(super) fn label(&self) -> String {
        match self.max_tokens {
            Some(max) => {
                let used_s = format_context_tokens(self.used_tokens);
                let max_s = format_context_tokens(max);
                match self.pct {
                    Some(pct) => format!("{used_s} / {max_s} · {pct}%"),
                    None => format!("{used_s} / {max_s}"),
                }
            }
            None if self.turns > 0 => {
                genmubot_client_core::i18n::t("{0} 轮", &[&self.turns.to_string()])
            }
            None => format_context_tokens(self.used_tokens),
        }
    }
}

pub(super) fn format_context_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        let s = format!("{:.1}", n as f64 / 1_000_000.0);
        format!("{}M", s.strip_suffix(".0").unwrap_or(&s))
    } else if n >= 10_000 {
        format!("{}k", n / 1_000)
    } else if n >= 1_000 {
        let s = format!("{:.1}", n as f64 / 1_000.0);
        format!("{}k", s.strip_suffix(".0").unwrap_or(&s))
    } else {
        n.to_string()
    }
}

struct DevContext<'a> {
    repo: Option<&'a str>,
    branch: Option<&'a str>,
    worktree: bool,
    pull: Option<(&'a str, u64, bool)>,
    node: Option<(&'a str, bool)>,
    context: Option<DevContextMeter>,
}

impl<'a> DevContext<'a> {
    fn parse(ctx: &'a Value) -> Option<Self> {
        let non_empty = |v: &'a Value| v.as_str().filter(|s| !s.is_empty());
        let parsed = Self {
            repo: non_empty(&ctx["repo"]),
            branch: non_empty(&ctx["branch"]),
            worktree: ctx["worktree"] == true,
            pull: ctx["pull"]
                .is_object()
                .then(|| {
                    Some((
                        non_empty(&ctx["pull"]["repo"])?,
                        ctx["pull"]["number"].as_u64().filter(|n| *n > 0)?,
                        ctx["pull"]["following"] == true,
                    ))
                })
                .flatten(),
            node: ctx["node"]
                .is_object()
                .then(|| {
                    Some((
                        non_empty(&ctx["node"]["name"])?,
                        ctx["node"]["online"] == true,
                    ))
                })
                .flatten(),
            context: DevContextMeter::parse(&ctx["context"]),
        };
        (parsed.repo.is_some()
            || parsed.branch.is_some()
            || parsed.pull.is_some()
            || parsed.node.is_some()
            || parsed.context.is_some())
        .then_some(parsed)
    }
}

pub(super) fn context_meter(s: &State) -> Option<DevContextMeter> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id);
    dev_context(s, id, bot, false)?.context
}

fn dev_context<'a>(
    s: &'a State,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
) -> Option<DevContext<'a>> {
    if !context_eligible(bot, narrow) {
        return None;
    }
    dev_context_value(s, bot_id).and_then(DevContext::parse)
}

#[cfg(test)]
fn dev_capsule_visible(s: &State, bot: Option<&Value>, narrow: bool) -> bool {
    s.developer
        && bot
            .and_then(|b| b["id"].as_str())
            .and_then(|id| dev_context(s, id, bot, narrow))
            .is_some()
}

pub(super) fn sync_dev_context(s: &mut State) -> bool {
    if !s.ready || s.fixture {
        return false;
    }
    let Some(bot_id) = s.selected.as_deref() else {
        return false;
    };
    let Some(bot) = s.bots.iter().find(|b| b["id"].as_str() == Some(bot_id)) else {
        return false;
    };
    if bot["members"].is_array() || !bot["special"].is_null() {
        return false;
    }
    let path = dev_context_path(bot_id, s.thread.as_deref());
    if s.panel_cache.contains_key(&path) {
        return false;
    }
    s.panel_cache.insert(path.clone(), Value::Null);
    s.dispatch(Action::ReadPanel(path));
    true
}

/// One chip of the toolbar: 28 points tall in its 32-point row, a button when it has a
/// label.
fn capsule_chip(k: &Kit, key: &'static str, label: Option<String>) -> El {
    let chip = row()
        .key(key)
        .h(28.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(crate::theme::radius::PILL);
    match label {
        Some(label) => chip
            .role("button")
            .label(label)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::PILL)
            .hover(crate::theme::hover_fill(k))
            .press(k.c.pressed),
        None => chip,
    }
}

/// The context ring's 18 points: a faint track, the used share from twelve o'clock.
fn context_ring(share: f32, ink: rune::Color, k: &Kit) -> El {
    use std::f32::consts::{FRAC_PI_2, TAU};
    const SIZE: f32 = 18.0;
    let (c, line) = (SIZE / 2.0, 2.5);
    let r = c - line / 2.0;
    // The track is a border, not a stroke: a see-through stroke shows every joint of its curve.
    let track = el()
        .absolute(0.0, 0.0)
        .size(SIZE, SIZE)
        .radius(crate::theme::radius::PILL)
        .border(line, k.c.text_base.alpha(0.12));
    let mut shape = rune::Shape::new();
    if share > 0.0 {
        let (from, to) = (-FRAC_PI_2, -FRAC_PI_2 + share.min(1.0) * TAU);
        let steps = (((to - from) / TAU) * 48.0).ceil().max(2.0) as usize;
        let arc: Vec<[f32; 2]> = (0..=steps)
            .map(|i| {
                let a = from + (to - from) * i as f32 / steps as f32;
                [c + r * a.cos(), c + r * a.sin()]
            })
            .collect();
        shape = shape.stroke_with(arc, false, line, rune::LineCap::Round, ink);
    }
    row()
        .size(SIZE, SIZE)
        .a11y_hidden()
        .child(track)
        .child(rune::canvas(shape).absolute(0.0, 0.0).size(SIZE, SIZE))
}

/// The toolbar's chips, few and icon-led. A developer's, while `chips` has room for them:
/// the repository (its branch, worktree and where it runs in its hover help), the PR and the run
/// location only while it is offline. Everyone's: the context ring, once there is usage to show,
/// which offers Compact context.
fn dev_context_pills(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
    settings_width: f32,
    chips: bool,
) -> Vec<El> {
    let mut pills: Vec<El> = Vec::new();
    let Some(ctx) = dev_context(s, bot_id, bot, narrow) else {
        return pills;
    };
    let chips = chips && s.developer;
    let success_dot = crate::theme::status(k.dark, crate::theme::Kind::Success).fill;
    let dot = |color, size: f32| {
        el().size(size, size)
            .radius(crate::theme::radius::PILL)
            .fill(color)
            .a11y_hidden()
    };
    let name_font = font(k, 12.0, 500.0);

    // The repository: its glyph and short name; the branch, worktree and node on hover.
    if chips && (ctx.repo.is_some() || ctx.branch.is_some()) {
        let full_repo = ctx.repo.unwrap_or_default();
        let short = full_repo.rsplit('/').next().unwrap_or(full_repo);
        let shown = if short.is_empty() {
            ctx.branch.unwrap_or_default()
        } else {
            short
        };
        let glyph = if full_repo.contains('/') {
            &icons::GITHUB
        } else {
            &super::panels::icons::FOLDER
        };
        let mut about: Vec<String> = [full_repo, ctx.branch.unwrap_or_default()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect();
        if ctx.worktree {
            about.push(tr("工作树"));
        }
        if let Some((node, true)) = ctx.node {
            about.push(tr(node));
        }
        let about = about.join(" · ");
        let chip = capsule_chip(k, "dev-capsule-repo", Some(about.clone()))
            .help(format!("{about}\n{}", tr("查看代码变更")))
            .child(rune::icon(glyph, 14.0).color(k.c.text_weak).a11y_hidden())
            .child(
                text(shown)
                    .font(name_font)
                    .color(k.c.text_base)
                    .max_lines(1)
                    .max_w(120.0)
                    .truncate(),
            );
        pills.push(chip.on_press(|s: &mut State| {
            super::chat_side::open_tab(s, crate::model::ChatSideTab::Changes);
        }));
    }

    // The PR: a dot while it is followed, then its number; it opens the PR card.
    if let (true, Some((repo, number, following))) = (chips, ctx.pull) {
        let url = format!("https://github.com/{repo}/pull/{number}");
        let ink = if following {
            success_dot
        } else {
            k.c.text_muted.alpha(0.6)
        };
        pills.push(
            capsule_chip(k, "dev-capsule-pull", Some(format!("PR #{number}")))
                .gap(4.0)
                .help(format!("{repo} #{number}"))
                .child(dot(ink, 6.0))
                .child(
                    text(format!("#{number}"))
                        .font(crate::theme::tnum(name_font))
                        .color(k.c.text_accent)
                        .max_lines(1),
                )
                .on_press(move |s: &mut State| {
                    let kind = if s.team().is_some() {
                        "team-github"
                    } else {
                        "github"
                    };
                    super::connector_widget::pull::open_link_with(s, &url, kind);
                }),
        );
    }

    // Where it runs earns a chip only while that computer is offline.
    if let (true, Some((node_name, false))) = (chips, ctx.node) {
        let label = tr(node_name);
        let offline_label = genmubot_client_core::i18n::t("{0} · 不在线", &[&label]);
        let readiness = bot.and_then(crate::model::development_readiness_for);
        let clickable = !s.chat_only() || readiness.is_some();
        let mut chip = capsule_chip(
            k,
            "dev-capsule-node",
            clickable.then(|| offline_label.clone()),
        )
        .gap(4.0)
        .help(offline_label.clone())
        .child(dot(k.c.text_muted.alpha(0.6), 6.0))
        .child(
            text(offline_label.clone())
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1)
                .max_w(120.0)
                .truncate(),
        );
        if !clickable {
            chip = chip.label(offline_label);
        }
        if clickable {
            let id = bot_id.to_owned();
            chip = chip.on_press(move |s: &mut State| {
                if !s.chat_only() {
                    super::bot_details::open(s, &id, settings_width);
                } else if let Some(path) = readiness.as_deref() {
                    open_panel(s, READINESS_PANEL, None);
                    super::bot_details::request_development_readiness(s, path);
                }
            });
        }
        pills.push(chip);
    }

    // The context ring: quiet while there is room, its share in words once it runs high.
    if let Some(meter) = ctx.context {
        let tone = meter.tone();
        let ink = match tone {
            ContextTone::Normal => k.c.text_accent,
            ContextTone::Warning => k.c.warning.fg,
            ContextTone::Danger => crate::theme::danger(k),
        };
        let used = genmubot_client_core::i18n::t("上下文已用 {0}", &[&meter.label()]);
        let share = meter.pct.map_or(0.0, |pct| pct as f32 / 100.0);
        let side = !narrow
            && bot.is_some_and(|b| !b["members"].is_array())
            && (!s.chat_only() || (s.developer && bot.is_some_and(|b| b["team"].is_object())));
        let expanded = if side {
            s.chat_side && s.chat_side_tab == crate::model::ChatSideTab::Context
        } else {
            s.panel.as_deref() == Some(CONTEXT_MENU)
        };
        s.motion.mark_mounted_anchor(CONTEXT_MENU);
        let mut chip = capsule_chip(k, CONTEXT_MENU, Some(used.clone()))
            .help(format!(
                "{used}\n{}",
                tr(if side {
                    "查看上下文详情"
                } else {
                    "压缩上下文"
                })
            ))
            .expanded(expanded)
            .on_press(move |s: &mut State| {
                if side {
                    if s.chat_side && s.chat_side_tab == crate::model::ChatSideTab::Context {
                        super::chat_side::close(s);
                    } else {
                        super::chat_side::open_tab(s, crate::model::ChatSideTab::Context);
                    }
                } else {
                    open_panel(s, CONTEXT_MENU, None);
                }
            })
            .on_drawn_layout_tx(|s: &mut State, rect, tx| {
                s.motion.record_anchor(CONTEXT_MENU, rect);
                tx.live_only();
            })
            .px(5.0)
            .gap(4.0)
            .child(context_ring(share, ink, k));
        if let (Some(pct), false) = (meter.pct, tone == ContextTone::Normal) {
            chip = chip.child(
                text(format!("{pct}%"))
                    .font(crate::theme::tnum(font(k, 12.0, 600.0)))
                    .color(ink)
                    .max_lines(1)
                    .a11y_hidden(),
            );
        }
        pills.push(chip);
    }
    pills
}

pub(super) fn context_menu(s: &State, k: &Kit) -> Option<menu::Menu> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id);
    let meter = dev_context(s, id, bot, false)?.context?;
    let summarizing = s.compact_running();
    let can_compact = s.can_compact_thread(id) && meter.turns > 0;
    let busy = !can_compact
        || summarizing
        || s.handoff_in_flight.is_some()
        || s.busy
        || s.running
        || !s.ready;
    let label = if summarizing {
        tr("正在压缩…")
    } else {
        tr("压缩上下文")
    };
    let used_summary = genmubot_client_core::i18n::t("上下文已用 {0}", &[&meter.label()]);
    let mut meta_parts = Vec::new();
    if meter.max_tokens.is_some() {
        meta_parts.push(genmubot_client_core::i18n::t(
            "{0} 轮",
            &[&meter.turns.to_string()],
        ));
    }
    if let Some(model) = meter.model.as_deref().filter(|m| !m.is_empty()) {
        meta_parts.push(model.to_owned());
    }
    let mut summary_col = col()
        .key("dev-capsule-context-summary")
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(2.0)
        .child(
            text(used_summary)
                .font(crate::theme::tnum(font(k, 12.0, 500.0)))
                .color(k.c.text_base)
                .max_lines(1)
                .truncate(),
        );
    let summary_h = if !meta_parts.is_empty() {
        summary_col = summary_col.child(
            text(meta_parts.join(" · "))
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_muted)
                .max_lines(1)
                .truncate(),
        );
        44.0
    } else {
        28.0
    };
    let disabled_reason = if !summarizing && busy {
        if s.running || s.busy {
            Some(tr("回复完成后可压缩"))
        } else if meter.turns == 0 {
            Some(tr("新对话暂无可压缩内容"))
        } else if !can_compact {
            Some(tr("当前对话暂不支持压缩"))
        } else if !s.ready {
            Some(tr("后台尚未连接"))
        } else {
            None
        }
    } else {
        None
    };
    let mut list = menu::Menu::new(268.0)
        .raw(summary_col, 260.0, summary_h)
        .sep()
        .item("dev-capsule-handoff", label, |s: &mut State| {
            super::panels::close(s);
            s.queue_handoff_thread();
        })
        .icon(&icons::SPARKLES)
        .disabled(busy);
    if let Some(reason) = disabled_reason {
        list = list.detail(reason);
    }
    Some(list)
}

fn room_header_pills(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
    spare: f32,
) -> Vec<El> {
    let mut pills = Vec::new();
    let Some(bot) = bot.filter(|b| b["members"].is_array()) else {
        return pills;
    };
    if !s.ready || crate::model::chat_only(bot) || super::quota::sleeping(s, bot_id) {
        return pills;
    }
    let compact = narrow || spare < 360.0;
    let icon_only_mode = spare < 220.0;
    let busy = s.busy;
    let current_mode = super::room::normalize_mode(bot["room_mode"].as_str());
    let mode_name = tr(super::room::mode_label(current_mode));
    s.motion.mark_mounted_anchor(ROOM_MODE_PILL);
    let mut mode_pill = capsule_chip(
        k,
        ROOM_MODE_PILL,
        Some(format!("{} · {mode_name}", tr("发言模式"))),
    )
    .gap(4.0)
    .help(tr(super::room::mode_subtitle(current_mode)))
    .expanded(s.panel.as_deref() == Some(ROOM_MODE_MENU))
    .disabled(busy)
    .on_drawn_layout_tx(|s: &mut State, rect, tx| {
        s.motion.record_anchor(ROOM_MODE_PILL, rect);
        tx.live_only();
    });
    if busy {
        mode_pill = mode_pill
            .focusable(false)
            .hover(Color::TRANSPARENT)
            .press(Color::TRANSPARENT)
            .opacity(0.45);
    } else {
        mode_pill = mode_pill.on_press(|s: &mut State| open_panel(s, ROOM_MODE_MENU, None));
    }
    mode_pill = if icon_only_mode {
        mode_pill.px(7.0).child(
            rune::icon(&icons::SLIDERS_HORIZONTAL, 14.0)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
    } else {
        mode_pill.child(
            text(mode_name)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                // When space is tight, leave room for the other controls.
                .max_w(if compact && !narrow { 96.0 } else { 136.0 })
                .truncate(),
        )
    }
    .child(
        rune::icon(&icons::CHEVRON_DOWN, 14.0)
            .color(k.c.text_weak)
            .a11y_hidden(),
    );
    pills.push(mode_pill);

    let summarize_label = tr("总结沉淀");
    let summarize_help = if s.messages.is_empty() {
        tr("先发送消息后再总结")
    } else if s.running || s.chat_loading {
        tr("回复完成后可总结")
    } else {
        summarize_label.clone()
    };
    s.motion.mark_mounted_anchor(ROOM_SUMMARIZE_BTN);
    let mut summarize_btn = capsule_chip(k, ROOM_SUMMARIZE_BTN, Some(summarize_label.clone()))
        .gap(4.0)
        .help(summarize_help)
        .expanded(s.panel.as_deref() == Some(ROOM_SUMMARIZE_MENU))
        .disabled(busy)
        .on_drawn_layout_tx(|s: &mut State, rect, tx| {
            s.motion.record_anchor(ROOM_SUMMARIZE_BTN, rect);
            tx.live_only();
        });
    if compact {
        summarize_btn = summarize_btn.px(7.0);
    }
    if busy {
        summarize_btn = summarize_btn
            .focusable(false)
            .hover(Color::TRANSPARENT)
            .press(Color::TRANSPARENT)
            .opacity(0.45);
    } else {
        summarize_btn =
            summarize_btn.on_press(|s: &mut State| open_panel(s, ROOM_SUMMARIZE_MENU, None));
    }
    summarize_btn = summarize_btn.child(
        rune::icon(&icons::SPARKLES, 14.0)
            .color(k.c.text_accent)
            .a11y_hidden(),
    );
    if !compact {
        summarize_btn = summarize_btn.child(
            text(summarize_label)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                .max_w(104.0)
                .truncate(),
        );
    }
    pills.push(summarize_btn);
    pills
}

pub(super) fn room_mode_menu(s: &State) -> Option<menu::Menu> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id)?;
    if !bot["members"].is_array()
        || !s.ready
        || crate::model::chat_only(bot)
        || super::quota::sleeping(s, id)
    {
        return None;
    }
    let current = super::room::normalize_mode(bot["room_mode"].as_str());
    let disabled = s.busy || !s.ready;
    let mut list = menu::Menu::new(280.0);
    for &(mode, label, subtitle) in &super::room::MODES {
        let room_id = id.to_owned();
        list = list
            .item(format!("{ROOM_MODE_MENU}-{mode}"), tr(label), move |s| {
                super::panels::close(s);
                if s.busy || !s.ready {
                    return;
                }
                let latest = s
                    .bots
                    .iter()
                    .find(|b| b["id"] == room_id)
                    .map(|b| super::room::normalize_mode(b["room_mode"].as_str()));
                if latest != Some(mode) {
                    s.dispatch(Action::SetRoomMode {
                        id: room_id.clone(),
                        mode: mode.to_owned(),
                    });
                }
            })
            .detail(tr(subtitle))
            .checked(current == mode)
            .disabled(disabled);
    }
    Some(list)
}

pub(super) fn room_summarize_menu(s: &State, k: &Kit) -> Option<menu::Menu> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id)?;
    if !bot["members"].is_array()
        || !s.ready
        || crate::model::chat_only(bot)
        || super::quota::sleeping(s, id)
    {
        return None;
    }
    let disabled = s.messages.is_empty() || s.chat_loading || s.running || s.busy || !s.ready;
    let disabled_reason = if disabled {
        if s.messages.is_empty() {
            Some(tr("先发送消息后再总结"))
        } else if s.chat_loading {
            Some(tr("聊天记录加载完成后可总结"))
        } else if s.running || s.busy {
            Some(tr("回复完成后可总结"))
        } else {
            Some(tr("后台尚未连接"))
        }
    } else {
        None
    };
    let targets: [(&str, &str, &'static rune::Icon); 3] = [
        ("chat", "发到群里总结", &icons::SPARKLES),
        ("shared_memory", "总结并写入共享记忆", &icons::BOOKMARK),
        ("space", "总结并存到资料空间", &super::panels::icons::FOLDER),
    ];
    let mut list = menu::Menu::new(340.0);
    if let Some(reason) = disabled_reason {
        list = list
            .raw(
                row()
                    .key("room-summarize-menu-hint")
                    .w_full()
                    .h(24.0)
                    .px(10.0)
                    .center_y()
                    .child(
                        text(reason)
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .max_lines(1)
                            .truncate(),
                    ),
                320.0,
                24.0,
            )
            .sep();
    }
    for (target, label, glyph) in targets {
        let room_id = id.to_owned();
        list = list
            .item(
                format!("{ROOM_SUMMARIZE_MENU}-{target}"),
                tr(label),
                move |s| {
                    super::panels::close(s);
                    if s.messages.is_empty() || s.chat_loading || s.running || s.busy || !s.ready {
                        return;
                    }
                    s.dispatch(Action::SummarizeRoom {
                        id: room_id.clone(),
                        target: target.to_owned(),
                    });
                },
            )
            .icon(glyph)
            .disabled(disabled);
    }
    Some(list)
}

/// Keep the actions in the window toolbar, without a separate glass surface.
fn toolbar(pills: Vec<El>, keys: Vec<El>, k: &Kit) -> Option<El> {
    if pills.is_empty() && keys.is_empty() {
        return None;
    }
    let split = !pills.is_empty() && !keys.is_empty();
    let strip = row()
        .key("chat-tools")
        .min_w(0.0)
        .min_h(32.0)
        .px(2.0)
        .gap(2.0)
        .center_y()
        .children(pills)
        // Takes up whatever width the corner gives it (the side panel's), keeping the keys right.
        .child(el().grow(1.0))
        .children(split.then(|| {
            el().w(1.0)
                .h(16.0)
                .mx(4.0)
                .fill(k.c.border_muted)
                .a11y_hidden()
        }))
        .children(keys);
    Some(strip)
}

fn virtual_browser_pill(s: &State, k: &Kit, bot_id: &str, narrow: bool) -> Option<El> {
    if !s.virtual_browser_active() {
        return None;
    }
    let vb = s.virtual_browser.as_ref()?;
    let url = vb["url"].as_str().unwrap_or("");
    let title = vb["title"].as_str().unwrap_or("");
    let held = vb["held"] == true;
    let host = super::panels::screen::display_host(url);
    let caption = if !host.is_empty() {
        host.to_owned()
    } else if !title.is_empty() {
        title.to_owned()
    } else {
        tr("虚拟浏览器")
    };
    let dot_color = crate::theme::status(
        k.dark,
        if held {
            crate::theme::Kind::Warning
        } else {
            crate::theme::Kind::Success
        },
    )
    .fill;
    let open = !narrow && s.chat_side && s.chat_side_tab == crate::model::ChatSideTab::Browser;
    let bot_id = bot_id.to_owned();
    let mut pill = row()
        .key("chat-virtual-browser-pill")
        .role("button")
        .label(format!("{} · {caption}", tr("虚拟浏览器")))
        .expanded(open)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .child(
            rune::icon(&icons::GLOBE, 14.0)
                .color(if held {
                    k.c.text_accent
                } else {
                    k.c.text_muted
                })
                .a11y_hidden(),
        )
        .child(
            el().size(6.0, 6.0)
                .radius(crate::theme::radius::PILL)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(caption)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                .max_w(180.0)
                .truncate(),
        );
    if held {
        pill = pill.child(super::badge::badge(
            tr("已接管"),
            super::badge::Tone::Warning,
            k,
        ));
    }
    let pill = pill.on_press(move |s: &mut State| {
        if narrow {
            let target =
                super::chat_side::virtual_browser_bot_id(s).unwrap_or_else(|| bot_id.clone());
            super::panels::screen::open_virtual_browser_page(s, &target);
        } else if s.chat_side && s.chat_side_tab == crate::model::ChatSideTab::Browser {
            super::chat_side::toggle(s);
        } else {
            super::chat_side::open_tab(s, crate::model::ChatSideTab::Browser);
        }
    });
    Some(crate::theme::surface(pill, s, k, 3).radius(crate::theme::radius::PILL))
}

/// Resolve the active title and the other tabs' badge from the same set of visible threads.
fn heading(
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
    let picker = choices.len() > 1 || can_start_thread(s, bot_id, bot);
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
        Some(provider) => format!("{name} · {provider}"),
        None => name.to_owned(),
    };
    let title = title.unwrap_or_else(|| tr("主对话"));
    (title, subtitle, picker, pending)
}

/// The selector belongs to the selected Bot's overview, immediately below its identity.
pub(super) fn thread_picker(s: &State, k: &Kit, bot: &Value) -> Option<El> {
    let id = bot["id"]
        .as_str()
        .filter(|id| Some(*id) == s.selected.as_deref())?;
    let name = bot["name"].as_str().unwrap_or("Bot");
    let (title, subtitle, picker, pending) = heading(s, id, Some(bot), name);
    if !picker {
        return None;
    }
    let context = format!("{title} · {subtitle}");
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
        .children(
            super::sidebar::approval_badge(pending, k)
                .map(|badge| badge.key("thread-pending-badge")),
        );
    let field = row()
        .key(THREAD_MENU)
        .w_full()
        .min_w(0.0)
        .help(context.clone());
    Some(super::select_trigger(
        k,
        field.label(tr("切换对话")).a11y_value(context),
        value,
        s.panel.as_deref() == Some(THREAD_MENU),
        false,
        |s| open_panel(s, THREAD_MENU, None),
    ))
}

/// The phone title is informational. Only the right panel opens the list. A wide chat only
/// reserves content height for the browser when there is one.
fn navigation_header(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
    settings_width: f32,
) -> El {
    let mut header = col()
        .key("chat-header")
        .w_full()
        .items_center()
        .gap(6.0)
        .pb(8.0);
    if narrow {
        // Keep a readable title beside Back. A wider phone or narrow desktop
        // can still fit the room's speaking mode instead of its icon.
        let spare = (settings_width / crate::theme::zoom(s) - 200.0).max(0.0);
        header = header.children(chat_tools(s, k, bot_id, bot, true, settings_width, spare));
    }
    header
        .children(virtual_browser_pill(s, k, bot_id, narrow))
        .on_drawn_layout_tx(|s: &mut State, _, tx| {
            let changed = sync_dev_context(s) | super::chat_side::sync_bookmarks(s);
            if !changed {
                tx.live_only();
            }
        })
}

fn chat_tools(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
    settings_width: f32,
    spare: f32,
) -> Option<El> {
    let room = bot.is_some_and(|b| b["members"].is_array());
    let key_size = if narrow { 32.0 } else { 28.0 };
    let mut keys = Vec::new();
    let team_developer = s.developer && bot.is_some_and(|bot| bot["team"].is_object());
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let (title, context, can_switch, pending) = heading(s, bot_id, bot, name);
    let list_only = narrow || (s.chat_only() && !team_developer && !s.chat_side);
    if !room && (can_switch || !list_only) {
        let open = if list_only {
            s.panel.as_deref() == Some(THREAD_MENU)
        } else {
            s.chat_side
        };
        if list_only {
            s.motion.mark_mounted_anchor("chat-side-toggle");
        }
        if !open && let Some(badge) = super::sidebar::approval_badge(pending, k) {
            keys.push(badge.key("thread-pending-badge"));
        }
        let label = tr(if list_only {
            "切换对话"
        } else if open {
            "收起这段对话"
        } else {
            "这段对话"
        });
        keys.push(
            round_icon_button(
                "chat-side-toggle",
                label.clone(),
                &icons::PANEL_RIGHT,
                key_size,
                k,
                move |s| {
                    if list_only {
                        open_panel(s, THREAD_MENU, None);
                    } else {
                        super::chat_side::toggle(s);
                    }
                },
            )
            .expanded(open)
            .a11y_value(format!("{context} · {title}"))
            .help(format!("{label} · {context} · {title}")),
        );
    }
    if more_menu_flags(s, bot_id, bot, narrow).any() {
        s.motion.mark_mounted_anchor(MORE_MENU);
        keys.push(
            round_icon_button(
                MORE_MENU,
                tr("更多操作"),
                &icons::DOTS,
                key_size,
                k,
                |s| open_panel(s, MORE_MENU, None),
            )
            .expanded(s.panel.as_deref() == Some(MORE_MENU)),
        );
    }
    let pills = if room {
        room_header_pills(s, k, bot_id, bot, narrow, spare)
    } else {
        dev_context_pills(
            s,
            k,
            bot_id,
            bot,
            narrow,
            settings_width,
            spare >= PILLS_ROOM,
        )
    };
    let tools = toolbar(pills, keys, k);
    if !narrow {
        return tools;
    }
    let caption = if title == name {
        title.clone()
    } else {
        format!("{name} · {title}")
    };
    let controls = row()
        .key("chat-navigation")
        .w_full()
        .min_h(36.0)
        .gap(4.0)
        .center_y()
        .child(round_icon_button(
            "back-bots",
            tr("返回 Bot 列表"),
            &icons::ARROW_LEFT,
            36.0,
            k,
            State::deselect_bot,
        ))
        .child(
            text(caption)
                .key("chat-heading")
                .role("heading")
                .help(format!("{title} · {context}"))
                .font(font(k, 14.0, 600.0))
                .color(k.c.text_base)
                .min_w(0.0)
                .grow(1.0)
                .truncate(),
        )
        .children(tools);
    Some(controls)
}

/// The right-hand toolbar is independent of the Bot list and its placement.
pub(super) fn corner_tools(s: &State, k: &Kit, settings_width: f32, room: f32) -> Option<El> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id);
    chat_tools(s, k, id, bot, false, settings_width, room)
}

/// About the widest the developer's chips get with their names at their 120-point caps, an
/// offline run location and a high context share, plus the hairline and two keys: about 530.
// Known limit: a fixed estimate, not a measurement; measure the strip if it ever runs over.
const PILLS_ROOM: f32 = 560.0;

const CHAT_COLUMN: f32 = 850.0;

// Keep the full reply and composer on the same left edge. Centering may already
// clear the resting rail or the independent owner bar when the sidebar is hidden.
fn desktop_chat_left(width: f32, sidebar_width: f32) -> f32 {
    let margin = (width - sidebar_width - 20.0 - CHAT_COLUMN).max(0.0) * 0.5;
    let reserved = island_dock::RAIL.max(island_dock::OWNER_WIDTH - sidebar_width);
    20.0 + (reserved - margin).max(0.0)
}

pub(super) fn chat(
    s: &State,
    k: &Kit,
    narrow: bool,
    width: f32,
    height: f32,
    sidebar_width: f32,
) -> El {
    let settings_width = width * crate::theme::zoom(s);
    let Some(bot_id) = s.selected.as_deref() else {
        let mut welcome = col()
            .w_full()
            .max_w(280.0)
            .items_center()
            .gap(6.0)
            .px(12.0)
            .py(16.0)
            .radius(crate::theme::radius::MD)
            // EmptyState: the well, as everywhere else.
            .fill(crate::theme::well_fill(k))
            .box_shadow(crate::theme::well_shade(k))
            .child(
                text(tr("选择一个 Bot"))
                    .role("heading")
                    .font(crate::theme::title_font(s, k))
                    .color(k.c.text_base),
            );
        if !s.ready && !s.status.is_empty() {
            welcome = welcome.child(
                text(genmubot_client_core::i18n::t_server(&s.status))
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
            );
        }
        let page = col().key("welcome").h_full().px(16.0).center();
        return page.child(
            welcome.child(
                crate::theme::Button::new(tr("创建新 Bot"))
                    .variant(rune_kit::ButtonVariant::Submit)
                    .label_with(|style, color| {
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(rune::icon(&icons::PLUS, 16.0).color(color).a11y_hidden())
                            .child(text(tr("创建新 Bot")).font(style).color(color))
                    })
                    .on_press(super::sidebar::open_new_bot)
                    .build(k)
                    .key("welcome-create")
                    .mt(4.0),
            ),
        );
    };
    let bot = s.bots.iter().find(|b| b["id"] == bot_id);
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let header = navigation_header(s, k, bot_id, bot, narrow, settings_width);
    let mut surface = col()
        .key("chat-surface")
        .h_full()
        .min_h(0.0)
        .on_drop_files(|s: &mut State, files, _| s.queue_files(files.to_vec()))
        .on_drop_hover(|s: &mut State, over, _| s.files_over = over)
        .on_paste_content(|s: &mut State, content, _| {
            super::composer_attachments::paste(s, content);
        });
    let chat_scroll = s.composer_drag_scroll.chat_scroll.clone();
    let mut scroll = col()
        .key("chat-scroll")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .on_at_bottom(|s: &mut State, at| s.chat_away = !at)
        .drawn_rect_into(&s.composer_drag_scroll.chat_rect)
        .on_scroll_offset(move |pos| {
            chat_scroll.set([pos.offset[1], pos.max[1], pos.viewport[1], pos.drawn[1]]);
        })
        .on_drawn_layout_tx(|s: &mut State, [_, y, _, _], tx| {
            s.chat_top = y;
            tx.live_only();
        });
    if let Some(before) = s.older {
        // A page can advance the cursor without producing a new visible bubble.
        let page = format!(
            "{}/{}/{}",
            s.selected.as_deref().unwrap_or(""),
            s.thread.as_deref().unwrap_or(""),
            before
        );
        scroll = scroll.child(
            col()
                .key(format!("older-{page}"))
                .self_center()
                .child(button_off(
                    "load-older",
                    tr("加载更早的消息"),
                    k,
                    s.busy,
                    |s| s.dispatch(Action::LoadOlder),
                ))
                .on_drawn_layout_tx(move |s: &mut State, [_, y, _, h], tx| {
                    if s.older == Some(before)
                        && !s.busy
                        && y + h >= s.chat_top - 400.0
                        && s.older_asked != page
                    {
                        s.older_asked = page.clone();
                        s.dispatch(Action::LoadOlder);
                    } else {
                        tx.live_only();
                    }
                }),
        );
    }
    if s.chat_loading && s.messages.is_empty() {
        scroll = scroll.child(
            col().grow(1.0).min_h(240.0).center().child(
                super::parts::spinner(k, 20.0)
                    .key("chat-loading")
                    .role("status")
                    .label(tr("正在读取")),
            ),
        );
    } else if s.messages.is_empty() {
        let is_cat = bot.is_some_and(|b| b["special"] == "cat");
        let is_sleeping = super::quota::sleeping(s, bot_id);
        let is_room = bot.is_some_and(|b| b["members"].is_array());
        let mut empty = col()
            .key("chat-empty")
            .grow(1.0)
            .min_h(240.0)
            .px(16.0)
            .center()
            .gap(12.0)
            .child(
                bot.map(|b| crate::art::avatar(s, b, 56.0, k.dark))
                    .unwrap_or_else(el),
            )
            .child(text(name).font(font(k, 20.0, 600.0)).color(k.c.text_base));
        if s.ready && !is_cat && !is_sleeping && !archived(s) {
            const ROOM_STARTERS: [&str; 3] = [
                "大家先各自说说看法",
                "分工梳理这件事的方案",
                "帮大家梳理一下这个议题的思路",
            ];
            let prompts: &[&str] = if is_room {
                &ROOM_STARTERS
            } else {
                &BOT_STARTERS
            };
            let chips = row()
                .key("chat-empty-starters")
                .center_y()
                .max_w(520.0)
                .gap(8.0)
                .justify_center()
                .flex_wrap()
                .children(model_setup_link(s, k, bot))
                .children(prompts.iter().enumerate().map(|(index, prompt)| {
                    let label = tr(prompt);
                    let fill_text = label.clone();
                    crate::theme::raise_on(k, row(), crate::theme::face_fill(k))
                        .key(format!("empty-starter-{index}"))
                        .role("button")
                        .label(label.clone())
                        .focusable(!s.busy)
                        .disabled(s.busy)
                        .min_h(28.0)
                        .px(12.0)
                        .py(4.0)
                        .center()
                        .radius(crate::theme::radius::PILL)
                        .hover(crate::theme::key_hover(k))
                        .press(k.c.pressed)
                        .focus_halo(k, crate::theme::radius::PILL)
                        .child(text(label).font(font(k, 13.0, 400.0)).color(k.c.text_base))
                        .on_press(move |s: &mut State| {
                            if s.ready && !s.busy {
                                s.ask_in_composer(&fill_text);
                                s.composer.focused = true;
                            }
                        })
                }));
            empty = empty.child(chips);
            if !narrow && !cfg!(any(target_os = "ios", target_os = "android")) {
                let mut hint = tr("Cmd+K 搜索 · @ 引用资料 · / 技能与模式");
                if !cfg!(target_os = "macos") {
                    hint = hint.replace("Cmd+K", "Ctrl+K");
                }
                empty = empty.child(
                    text(hint)
                        .key("chat-empty-hint")
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                );
            }
        }
        scroll = scroll.child(empty);
    } else {
        let pad_left = if narrow {
            16.0
        } else {
            desktop_chat_left(width, sidebar_width)
        };
        let pad_right = if narrow { 16.0 } else { 20.0 };
        let row_kit = k.clone();
        let timeline_index = std::rc::Rc::new(std::cell::OnceCell::<
            std::sync::Arc<super::timeline::TimelineIndex>,
        >::new());
        scroll = scroll.child(
            super::virtual_column()
                .key("messages")
                // A row anchor survives changes in earlier replies' heights.
                .on_mount(|s: &mut State, tx| {
                    if let Some((row, at)) = s.chat_positions.remove(&s.draft_key())
                        && s.search.location.is_none()
                        && s.search.highlight.is_none()
                    {
                        tx.scroll_key_to(row, at);
                    }
                    tx.live_only();
                })
                .on_drawn_layout_tx(|s: &mut State, _, tx| {
                    if s.chat_away {
                        let view = s.chat_view;
                        tx.read_anchor("messages", move |s: &mut State, anchor, tx| {
                            if view == s.chat_view && s.chat_away {
                                s.chat_anchor = anchor;
                            }
                            tx.live_only();
                        });
                    }
                    tx.live_only();
                })
                .role("log")
                .label(tr("聊天记录"))
                .w_full()
                .max_w(CHAT_COLUMN)
                .self_center()
                .pt(6.0)
                .pl(pad_left)
                .pr(pad_right)
                .pb(20.0)
                // The virtual list must end the scroll viewport. Give live Bot status
                // its own trailing row so new messages push it down as they grow.
                .virtual_rows(
                    s.messages.len() + usize::from(!s.thinking.is_empty()),
                    110.0 * (s.font_size / 14.0).clamp(0.85, 1.5),
                    |s: &State, i| {
                        if i == s.messages.len() {
                            std::borrow::Cow::Borrowed("thinking")
                        } else {
                            s.message_key_at(i)
                        }
                    },
                    move |s: &State, i| {
                        if i == s.messages.len() {
                            return thinking_rows(s, &row_kit).w_full();
                        }
                        let index = timeline_index
                            .get_or_init(|| super::timeline::TimelineIndex::cached(s));
                        super::timeline::message_row_indexed(
                            s,
                            i,
                            &row_kit,
                            settings_width,
                            Some(index.as_ref()),
                        )
                    },
                )
                .virtual_rows_version((
                    s.selected.as_deref(),
                    s.thread.as_deref(),
                    s.message_keys_revision,
                    s.thinking.is_empty(),
                    s.font_size.to_bits(),
                    s.ui_size.to_bits(),
                )),
        );
    }
    let composer = composer(s, k, narrow, width, height, sidebar_width);
    // Each Bot gets its own scroll viewport; the composer stays mounted across switches.
    let mut page = col()
        .key(format!("chat-page-{}", s.draft_key()))
        .grow(1.0)
        .min_h(0.0)
        .transition(rune::Transition::none())
        .child(super::parts::bare_scrollbar(k, scroll));
    if s.chat_away {
        // Reading further up: one key back down to the newest message.
        page = page.child(
            row()
                .pin(Some(0.0), None, Some(0.0), Some(8.0))
                .justify_center()
                .child(
                    crate::theme::surface(
                        round_icon_button_tx(
                            "chat-latest",
                            tr("回到最新"),
                            &icons::CHEVRON_DOWN,
                            32.0,
                            k,
                            |_: &mut State, tx| tx.scroll_to_bottom("chat-scroll"),
                        ),
                        s,
                        k,
                        19,
                    )
                    .radius(crate::theme::radius::PILL),
                ),
        );
    }
    surface = surface.child(
        col()
            .key("chat-stage")
            .grow(1.0)
            .min_h(0.0)
            // Reserve the actual height of wrapped controls, including while reading older replies.
            .child(header)
            .child(page),
    );
    if let Some(trouble) = offline_trouble(s) {
        surface = surface.child(
            row()
                .key("chat-read-error")
                .role("status")
                .w_full()
                .max_w(CHAT_COLUMN)
                .self_center()
                .gap(8.0)
                .center_y()
                .padding(8.0)
                .mb(6.0)
                .radius(crate::theme::radius::MD)
                .fill(k.c.warning.bg)
                .child(
                    text(trouble)
                        .color(k.c.warning.fg)
                        .font(font(k, 12.0, 400.0))
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere(),
                )
                .child(button("reconnect", tr("重试"), k, |s| {
                    s.dispatch(Action::Refresh)
                })),
        );
    }
    if super::update::unhidden(s)
        && let Some(notice) = super::update::notice(
            s,
            k,
            (width - sidebar_width - 44.0).clamp(0.0, 520.0),
            s.motion.reduced_motion(),
        )
    {
        surface = surface.child(col().w_full().items_center().pb(8.0).child(notice));
    }
    surface = surface.child(composer);
    if s.files_over || super::chat_drop::over(s) {
        // The drop veil while files, a widget card or a letter are carried.
        surface = surface.child(
            col()
                .key("drop-veil")
                .pin(Some(10.0), Some(10.0), Some(10.0), Some(10.0))
                .center()
                .radius(crate::theme::radius::LG)
                .border(1.0, k.c.text_accent.alpha(0.55))
                .fill(k.c.text_accent.alpha(0.04))
                .transition(rune::Transition::opacity())
                .child(
                    row()
                        .px(14.0)
                        .py(8.0)
                        .radius(crate::theme::radius::MD)
                        .fill(crate::theme::raised_fill(k))
                        .child(
                            text(tr("松开添加到对话"))
                                .font(font(k, 13.0, 500.0))
                                .color(k.c.text_base),
                        ),
                ),
        );
    }
    surface
}

const COMPOSER_MIN: f32 = 34.0;
const SEND_GLYPH: f32 = 16.0;
const STOP_MARK: f32 = 10.0;
const COMPOSER_PADDING: f32 = 16.0;

/// Minimum, drag-maximum, and auto-grow-maximum heights for the composer at `line_height`.
fn composer_height_bounds(line_height: f32, window_height: f32) -> (f32, f32, f32) {
    // Even an old saved height must leave room for a full line at the current font size.
    let lowest = COMPOSER_MIN.max((line_height + COMPOSER_PADDING).ceil());
    let highest = (window_height * 0.6).round().max(lowest);
    // The box follows what is typed up to 38% of the window, then scrolls.
    let tallest =
        ((window_height * 0.38).round() - COMPOSER_PADDING).max(lowest - COMPOSER_PADDING);
    (lowest, highest, tallest)
}

/// One bar above the box for a lost chat or service, its reason once and the retry beside it.
/// While it shows, nothing else reports the same loss.
fn offline_trouble(s: &State) -> Option<String> {
    match &s.chat_read_error {
        Some(error) => Some(genmubot_client_core::i18n::t(
            "对话暂时断线，正在重连。{0}",
            &[error],
        )),
        None if !s.ready && s.status.is_empty() => Some(tr("服务未连接")),
        None if !s.ready => Some(format!(
            "{} {}",
            tr("服务未连接"),
            genmubot_client_core::i18n::t_server(&s.status)
        )),
        None => None,
    }
}

fn resize_grip(s: &State, k: &Kit, lowest: f32, highest: f32) -> El {
    let rendered = rune::memo::layout_size("composer-input").map_or(lowest, |size| size[1]);
    let zoom = crate::theme::zoom(s);
    let size = move |height: f32| height.clamp(lowest, highest).round();
    el().key("composer-height-grip")
        .role("separator")
        .label(tr("调整输入框高度"))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::XS)
        .range_value(
            f64::from(size(rendered)),
            f64::from(lowest),
            f64::from(highest),
        )
        .cursor(rune::Cursor::ResizeRow)
        .h(10.0)
        .pin(Some(16.0), Some(0.0), Some(16.0), None)
        .center()
        .hover_group()
        .child(super::parts::resize_bar(
            k,
            false,
            s.composer_drag_height.is_some(),
        ))
        .on_key(move |s: &mut State, event, tx| {
            let delta = match event.key {
                rune::Key::Up => 20.0,
                rune::Key::Down => -20.0,
                _ => return false,
            };
            s.composer_height = Some(size(rendered + delta));
            s.composer_hold_height = true;
            tx.instant();
            true
        })
        .on_drag(move |s: &mut State, drag, tx| match drag.phase {
            rune::Phase::Down => drag.data = rendered,
            rune::Phase::Move if drag.dy.abs() > 1.0 || s.composer_drag_height.is_some() => {
                s.composer_drag_height = Some(size(drag.data - drag.dy / zoom));
                tx.instant();
            }
            rune::Phase::Up => {
                if s.composer_drag_height.take().is_some() && !drag.cancelled() {
                    s.composer_height = Some(size(drag.data - drag.dy / zoom));
                    s.composer_hold_height = true;
                }
                tx.instant();
            }
            _ => {}
        })
        .on_double_press(|s: &mut State| {
            s.composer_drag_height = None;
            s.composer_height = None;
        })
}

fn composer(s: &State, k: &Kit, narrow: bool, width: f32, height: f32, sidebar_width: f32) -> El {
    if archived(s) {
        return row()
            .key("chat-archived")
            .w_full()
            .justify_center()
            .padding(12.0)
            .child(text(format!("{} · {}", tr("归档"), tr("只读"))).color(k.c.text_muted));
    }
    // A message going up as a file is sent as it was when Send was pressed.
    let enabled = s.ready && s.selected.is_some() && !s.long_send_active();
    let editing_this = s.editing_current_turn();
    let clay = crate::theme::is_clay(k);
    let execution_unavailable = s.local_execution_unavailable();
    let model_status = s.conversation_model_status();
    let bot = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == s.selected.as_deref());
    let room = bot.is_some_and(|bot| bot["members"].is_array());
    let plan_available = crate::capabilities::plan_mode(s) && !room && !archived(s);
    let plan_active = plan_available && s.is_plan_mode();
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let references = s.selected_references();
    let draft = !s.composer.text.trim().is_empty()
        || !s.selected_attachments().is_empty()
        || !s.selected_repositories().is_empty()
        || s.attachment_busy();
    let disclose = narrow || width - sidebar_width < 620.0 || room;
    let composer_panel = disclose
        && (matches!(
            s.panel.as_deref(),
            Some("composer-model" | "composer-speed")
        ) || s.panel.as_deref() == Some(super::bot_details::APPROVAL_MENU));
    // The one-line layout leaves room for plain text and the toolbar.
    let only_words = !super::composer_attachments::has_content(s)
        && !s.attachment_busy()
        && s.background.is_empty()
        && !editing_this
        && !plan_active
        && references.reply.is_none()
        && references.mentions.is_none()
        && s.queued_messages.as_ref().is_none_or(Vec::is_empty)
        && s.queue_editor.is_none()
        && !composer_panel;
    let empty = s.composer.text.is_empty() && s.composer.preedit().is_none();
    let idle = only_words && empty;
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let dictating = s.pending_dictation.is_some();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let dictating = false;
    let options_open = disclose && s.composer_options_open;
    // While editing, the box stays one line until the words no longer fit on it. Its room
    // depends on the keys beside it: Input options (with `disclose`) and send (with words).
    // Never one line in a shape yet (a draft at launch, a resize past `disclose`), it tries, and
    // the room it measures there decides from then on.
    let shape = usize::from(disclose) * 2 + usize::from(!empty);
    let fits = empty
        || !s.composer.text.contains('\n')
            && s.composer_room[shape]
                // The send key can take the voice key's place, leaving the editor as it was.
                .or(s.composer_room[shape ^ 1])
                .is_none_or(|[room, then]| {
                    // Measured while one line; the open box keeps the same sides, so a resize shifts it.
                    let room = room + s.composer_width - then;
                    let preedit_len = s.composer.preedit().as_ref().map_or(0, |p| p.0.len());
                    // Huge single-line pastes can never fit the compact one-line composer; skip
                    // O(len) HarfBuzz measurement on multi-KB single lines.
                    if s.composer.text.len().saturating_add(preedit_len) > 512 {
                        return false;
                    }
                    let typed = format!(
                        "{}{}",
                        s.composer.text,
                        s.composer.preedit().map_or("", |p| p.0)
                    );
                    rune::text::measure(&typed, &[], font(k, 15.0, 400.0), None).0 <= room
                });
    let fixed_height = s.composer_hold_height && s.composer_height.is_some();
    let compact = only_words
        && fits
        && !fixed_height
        && s.composer_drag_height.is_none()
        && !options_open
        && !dictating;
    let show_controls = !compact || !disclose;

    let line_height = line(k, 22.5);
    let editor = rune::text_input(&s.composer, font(k, 15.0, 400.0).lh(line_height))
        .key("input")
        .w_full()
        .label(genmubot_client_core::i18n::t("给 {0} 发消息", &[name]))
        .color(k.c.text_base)
        .placeholder(
            genmubot_client_core::i18n::t("给 {0} 发消息", &[name]),
            k.c.text_faint,
        )
        .caret(k.c.text_base, k.selection())
        .disabled(!enabled)
        .on_edit(|s: &mut State| &mut s.composer)
        .on_input_change(|s: &mut State, _| {
            s.composer_drag_scroll.note_key_or_edit();
            s.composer_edited();
            crate::composition::capture_vault_draft(s);
            mentions::sync(s);
        })
        .on_input_paste(|s: &mut State, content, _| {
            s.composer_drag_scroll.note_key_or_edit();
            crate::composition::capture_vault_entry(s, content.text())
                || super::composer_attachments::paste(s, content)
        })
        .on_input_key(move |s: &mut State, event, tx| {
            s.composer_drag_scroll.note_key_or_edit();
            if s.composer.preedit().is_some() {
                return false;
            }
            if mentions::key(s, event, tx) {
                return true;
            }
            if mentions::slash_key(s, event, tx) {
                return true;
            }
            // Prefer editing a pending message without taking it off the server queue.
            if event.key == rune::Key::Up
                && event.mods == rune::Mods::default()
                && s.composer.text.is_empty()
                && s.composer.preedit().is_none()
                && s.selected_attachments().is_empty()
                && s.selected_repositories().is_empty()
                && !s.chat_loading
                && !s.is_room_selected()
                && !s.editing_current_turn()
                && s.queue_editor.is_none()
            {
                if let Some(last) = s.queued_messages.as_deref().and_then(<[_]>::last) {
                    if s.ready && !s.busy && !last.receiving {
                        let (task, text) = (last.task.clone(), last.text.clone());
                        edit_queued(s, &task, &text);
                        return true;
                    }
                } else if !s.running
                    && let Some(task) = latest_editable_turn(s)
                {
                    s.begin_edit_turn(&task);
                    s.composer.focused = true;
                    return true;
                }
            }
            // Escape lets go of the message being answered, or cancels editing the latest turn.
            if event.key == rune::Key::Escape {
                if s.selected_references().reply.is_some() {
                    s.clear_reply();
                    return true;
                }
                if s.editing_current_turn() {
                    s.cancel_edit_turn();
                    return true;
                }
            }
            // Keep the controls mounted as Tab moves from an empty editor to its toolbar.
            if event.key == rune::Key::Tab && compact && disclose {
                s.composer_options_open = true;
            }
            if event.key != rune::Key::Enter {
                return false;
            }
            // Alt+Enter queues the message immediately while the active Bot is running.
            if !cfg!(any(target_os = "ios", target_os = "android"))
                && event.mods.alt
                && !event.mods.shift
                && !event.mods.cmd
                && !event.mods.ctrl
                && s.running
                && !s.is_room_selected()
                && !s.editing_current_turn()
            {
                if composer_send_enabled(s) && s.queued_messages.is_some() {
                    s.send_with(crate::model::SendOrigin::QueuedComposer);
                }
                return true;
            }
            // On phones Return always inserts a line. Desktop follows
            // the selected send key; Rune's paragraph Return otherwise submits.
            let sends = !cfg!(any(target_os = "ios", target_os = "android"))
                && if s.send_key == "mod" {
                    event.mods.cmd || event.mods.ctrl
                } else {
                    !event.mods.shift
                };
            if sends {
                s.queue_send();
            } else {
                s.composer.insert("\n");
                s.composer_edited();
                mentions::sync(s);
            }
            true
        });
    #[cfg(target_os = "android")]
    let editor = editor.on_secondary_press(|s: &mut State, at, _| {
        super::context_menu::open(s, super::context_menu::Target::Composer, at)
    });
    let (lowest, highest, tallest) = composer_height_bounds(line_height, height);
    // A finger gets 40pt keys.
    let key = if cfg!(any(target_os = "ios", target_os = "android")) {
        40.0
    } else {
        34.0
    };
    let held = s
        .composer_drag_height
        .or(s.composer_height.filter(|_| fixed_height));
    let viewport = if compact {
        let one_line = (line_height + 1.0).ceil();
        rune::auto_grow(editor, 1, 1)
            .min_h(one_line)
            .max_h(one_line)
    } else if let Some(height) = held {
        let content = height.clamp(lowest, highest) - COMPOSER_PADDING;
        rune::auto_grow(editor, 1, 7)
            .h(content)
            .min_h(0.0)
            .max_h(content)
    } else {
        let minimum = s
            .composer_height
            .map_or((line_height + 1.0).ceil(), |height| {
                height.clamp(lowest, highest) - COMPOSER_PADDING
            });
        rune::auto_grow(editor, 1, 200)
            .min_h(minimum)
            .max_h(tallest.max(minimum))
    };
    s.composer_drag_scroll.composer_metrics.set([
        line_height,
        line(k, 15.0),
        crate::theme::zoom(s),
        0.0,
    ]);
    let composer_scroll = s.composer_drag_scroll.composer_scroll.clone();
    let viewport = viewport
        .drawn_rect_into(&s.composer_drag_scroll.composer_rect)
        .on_scroll_offset(move |pos| {
            composer_scroll.set([pos.offset[1], pos.max[1], pos.viewport[1], pos.drawn[1]]);
        });
    let editor = col()
        .key("composer-input")
        .min_w(0.0)
        .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            // The caret takes a couple of points at the end of the line.
            // In either order with the form's own report, the width beside it ends up this frame's.
            let next = Some([rect[2] - 6.0, s.composer_width]);
            if !compact || s.composer_room[shape] == next {
                tx.live_only();
                return;
            }
            s.composer_room[shape] = next;
        })
        .px(if compact { 2.0 } else { 8.0 })
        .pt(if compact { 0.0 } else { 10.0 })
        .pb(if compact { 0.0 } else { 4.0 })
        .child(viewport);
    let (above, inline) = if compact {
        (None, Some(editor.grow(1.0)))
    } else {
        (Some(editor.w_full()), None)
    };
    let active = composer_send_enabled(s);
    let options = s.running && !room && active && !editing_this && s.queued_messages.is_some();
    // With a send mode and a draft, the model and the three other settings
    // cannot share the shortest row. Reuse the existing input options key.
    let fold_settings = disclose && options;
    let show_settings = show_controls && (!fold_settings || options_open);
    let tools_open = s.panel.as_deref() == Some("composer-tools");
    let tools_ink = if clay {
        k.c.text_accent
    } else if tools_open {
        k.c.text_base
    } else {
        k.c.text_weak
    };
    s.motion.mark_mounted_anchor("composer-plus");
    let controls = row()
        .key("composer-controls")
        .px(8.0)
        .pt(if compact { 5.0 } else { 2.0 })
        .pb(if compact { 5.0 } else { 8.0 })
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .children(above)
        .child(
            row()
                .key("composer-plus")
                // Complete the press without blurring and reflowing the toolbar underneath it.
                .keeps_text_selection()
                .on_drawn_layout_tx(|s: &mut State, rect, tx| {
                    s.motion.record_anchor("composer-plus", rect);
                    tx.live_only();
                })
                .role("button")
                .label(tr(
                    if super::repositories::github(s).is_some()
                        || crate::composition::vault_entry_available(s)
                    {
                        "消息选项"
                    } else {
                        "添加附件"
                    },
                ))
                .expanded(tools_open)
                .focusable(true)
                .center()
                // Open, it keeps the hover's 7% ink.
                .fill(if clay {
                    crate::theme::clay_tint(k)
                } else if tools_open {
                    k.c.text_base.alpha(0.07)
                } else {
                    Color::TRANSPARENT
                })
                .hover_group()
                .hover(crate::theme::hover_fill(k))
                .press(k.c.pressed)
                .focus_halo(k, crate::theme::radius::PILL)
                .radius(crate::theme::radius::PILL)
                .size(key, key)
                .child(
                    rune::icon(&icons::PLUS, 20.0)
                        .key("composer-plus-icon")
                        .color(tools_ink)
                        .group_color(icons::action_hover_ink(k, tools_ink))
                        .rotate(if tools_open {
                            std::f32::consts::FRAC_PI_4
                        } else {
                            0.0
                        })
                        .rotate_motion(super::motion::CONTROL_SPRING)
                        .a11y_hidden(),
                )
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    if !cfg!(any(target_os = "ios", target_os = "android"))
                        && super::repositories::github(s).is_none()
                        && !crate::composition::vault_entry_available(s)
                    {
                        super::composer_attachments::pick(s, tx);
                    } else if s.panel.as_deref() == Some("composer-tools") {
                        super::panels::close(s);
                    } else {
                        open_panel(s, "composer-tools", None);
                    }
                }),
        )
        .children(show_controls.then(|| {
            // The editor gets the middle of the idle line. A room's chips can wrap when open.
            let chips = super::panels::model_chips(s, k, narrow)
                .min_w(0.0)
                .keeps_text_selection();
            if compact {
                chips.max_w(164.0).shrink()
            } else {
                chips.grow(1.0)
            }
        }))
        .children(inline);
    let actions = row()
        .key("composer-actions")
        .keeps_text_selection()
        .gap(4.0)
        .center_y()
        .children(
            show_settings
                .then(|| super::panels::composer_speed(s, k, key))
                .flatten(),
        )
        .children(
            show_settings
                .then(|| super::bot_details::composer_approval(s, k, key))
                .flatten(),
        )
        .children((show_settings && plan_available).then(|| {
            let ink = if !enabled {
                k.c.text_faint
            } else if plan_active {
                k.c.text_accent
            } else {
                k.c.text_weak
            };
            let hover_ink = if enabled && !plan_active {
                icons::action_hover_ink(k, ink)
            } else {
                ink
            };
            let mut pill = row()
                .key("composer-plan-mode")
                .role("button")
                .label(tr("方案模式"))
                .help(tr(if s.developer {
                    "方案模式：只读分析，不修改文件"
                } else {
                    "先出方案：只讨论和规划，暂不执行修改"
                }))
                .checked(plan_active)
                .focusable(enabled)
                .disabled(!enabled)
                .size((key - 6.0).max(26.0), (key - 6.0).max(26.0))
                .center()
                .radius(crate::theme::radius::PILL)
                .fill(if plan_active {
                    crate::theme::accent_wash(k, crate::theme::face_fill(k))
                } else {
                    Color::TRANSPARENT
                })
                .hover(if enabled {
                    crate::theme::hover_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .press(if enabled {
                    k.c.pressed
                } else {
                    Color::TRANSPARENT
                })
                .focus_halo(k, crate::theme::radius::PILL)
                .child(
                    rune::icon(&icons::MAP, 15.0)
                        .color(ink)
                        .group_color(hover_ink)
                        .a11y_hidden(),
                )
                .on_press(|s: &mut State| s.toggle_plan_mode());
            if enabled {
                pill = pill.hover_group();
            }
            if plan_active {
                pill = pill.border(0.5, k.c.bg_accent.alpha(0.38));
            }
            pill
        }));
    let (actions, settings) = if fold_settings && options_open {
        (
            row().gap(4.0).center_y(),
            Some(actions.w_full().justify_end()),
        )
    } else {
        (actions, None)
    };
    let actions = actions.children((disclose && (compact || options_open || options)).then(|| {
        super::icon_key::icon_key(
            "composer-options",
            tr("输入选项"),
            &icons::SLIDERS_HORIZONTAL,
            key,
            k,
            if options_open {
                super::icon_key::Look::secondary()
            } else {
                super::icon_key::Look::default()
            },
            |s: &mut State| s.composer_options_open = !s.composer_options_open,
        )
        .expanded(options_open)
    }));
    let voice_enabled = enabled
        && cfg!(any(
            target_os = "macos",
            target_os = "windows",
            target_os = "ios",
            target_os = "android",
        ));
    let voice_ink = if !voice_enabled {
        k.c.text_faint
    } else if dictating {
        k.c.text_accent
    } else {
        k.c.text_weak
    };
    let voice_hover = if voice_enabled && !dictating {
        icons::action_hover_ink(k, voice_ink)
    } else {
        voice_ink
    };
    let mut voice_btn = row()
        .key("composer-voice")
        .role("button")
        .label(tr("语音输入"))
        .checked(dictating)
        .focusable(voice_enabled)
        .center()
        .fill(if dictating {
            k.c.text_accent.alpha(0.12)
        } else {
            Color::TRANSPARENT
        })
        .focus_halo(k, crate::theme::radius::PILL)
        .radius(crate::theme::radius::PILL)
        .size(key, key)
        .child(
            rune::icon(&icons::MIC, 20.0)
                .color(voice_ink)
                .group_color(voice_hover)
                .a11y_hidden(),
        )
        .disabled(!voice_enabled)
        .on_press(|_s: &mut State, _tx: &mut rune::Tx| {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                _s.composer.focused = true;
                crate::desktop::speech::listen();
            }
            #[cfg(any(target_os = "ios", target_os = "android"))]
            crate::hooks::default_hooks().mobile().dictate(_s, _tx);
        });
    if voice_enabled {
        voice_btn = voice_btn
            .hover_group()
            .hover(crate::theme::hover_fill(k))
            .press(k.c.pressed);
    }
    let actions = actions.child(voice_btn);
    // While the Bot works and nothing is typed or attached, the send key is the stop key (as in
    // Codex and Claude); a word or a file turns it back, so the next message can still go.
    let stopping = s.running && s.may_stop() && !draft;
    let allowed = if stopping { s.ready } else { active };
    let follow = options && s.follow_up_target().is_some();
    let (id, label, glyph, glyph_size) = if stopping {
        ("stop", "停止", &icons::SQUARE_BOLD, STOP_MARK)
    } else if follow {
        ("send", "补充当前任务", &icons::ARROW_UP_SEND, SEND_GLYPH)
    } else if options && s.supplement_task.is_some() {
        ("send", "排队发送", &icons::ARROW_UP_SEND, SEND_GLYPH)
    } else {
        ("send", "发送", &icons::ARROW_UP_SEND, SEND_GLYPH)
    };
    let queue_send = options.then(|| {
        let mode = if follow {
            tr("补充")
        } else if s.supplement_task.is_some() {
            tr("排队")
        } else {
            tr("发送")
        };
        let button = row()
            .key(SEND_MODE)
            .role("button")
            .label(tr("发送选项"))
            .focusable(true)
            .focus_halo(k, crate::theme::radius::PILL)
            .h(if narrow { 36.0 } else { 28.0 })
            .px(8.0)
            .gap(3.0)
            .center()
            .radius(crate::theme::radius::PILL)
            .fill(crate::theme::face_fill(k))
            .border(0.5, k.c.border_base)
            .hover(crate::theme::key_hover(k))
            .press(k.c.pressed)
            .press_scale(0.96)
            .child(
                text(mode)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .max_lines(1),
            )
            .child(rune::icon(&icons::CHEVRON_DOWN, 13.0).color(k.c.text_muted))
            .on_press(|s: &mut State| {
                if s.running && composer_send_enabled(s) && s.composer.preedit().is_none() {
                    open_panel(s, SEND_MENU, None);
                    s.menu_at = None;
                }
            });
        s.motion.track_anchor(button, SEND_MODE)
    });
    // Inset the visible circle inside the existing pointer and touch target.
    let diameter = key - 4.0;
    let fill = crate::theme::primary_fill(k);
    let radius = crate::theme::radius::PILL;
    let face = row()
        .key("composer-primary-face")
        .size(diameter, diameter)
        .center()
        .radius(radius)
        .fill(if stopping || active {
            fill
        } else {
            k.c.text_base.alpha(0.09)
        })
        .children(allowed.then(|| {
            rune::el()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(radius)
                .fill(crate::theme::mix_oklab(fill, Color::WHITE, 0.08))
                .group_opacity(0.0, 1.0)
        }))
        .children(
            (!stopping && active)
                .then(|| crate::theme::flow_band(diameter, crate::theme::action_highlight(k))),
        )
        .child(rune::icon(glyph, glyph_size).color(if stopping || active {
            k.c.submit_icon
        } else {
            k.c.text_faint
        }))
        .a11y_hidden();
    let primary = row()
        .key(id)
        .role("button")
        .label(tr(label))
        .size(key, key)
        .center()
        .radius(crate::theme::radius::PILL)
        .focusable(allowed)
        .focus_halo(k, crate::theme::radius::PILL)
        .hover_group()
        .press_scale(0.96)
        .child(face)
        .disabled(!allowed)
        .on_press(move |s: &mut State| {
            if stopping {
                stop_reply(s);
            } else {
                s.queue_send();
            }
        });
    let primary = if s.running && s.ready {
        row()
            .key(SEND_MENU)
            .size(key, key)
            .on_secondary_press(|s: &mut State, at, _| open_send_menu(s, [at.x, at.y]))
            .child(primary)
    } else {
        primary
    };
    // An empty one-line box has nothing to send, but a run to stop; a word there does.
    let controls = controls
        .child(
            actions
                .children(queue_send)
                .children((!compact || !idle || stopping).then_some(primary)),
        )
        .children(settings);
    s.motion.mark_mounted_anchor("composer");
    let mut zone = col()
        .key("composer-zone")
        .w_full()
        .max_w(CHAT_COLUMN)
        .self_center()
        .pl(if narrow {
            2.0
        } else {
            desktop_chat_left(width, sidebar_width)
        })
        .pr(if narrow {
            2.0
        } else {
            20.0 + super::timeline::owner_gutter(s)
        })
        .pb(4.0);
    if execution_unavailable {
        zone = zone.child(
            text(tr("此预览暂不支持在本设备上运行模型。"))
                .key("local-execution-unavailable")
                .role("status")
                .px(16.0)
                .pb(6.0)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }
    if s.selected
        .as_deref()
        .is_some_and(|bot| s.send_waits_for_computer(bot))
    {
        zone = zone.child(
            text(format!("{} · {}", tr("工作电脑"), tr("正在处理")))
                .key("composer-computer-status")
                .role("status")
                .px(16.0)
                .pb(6.0)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    let picker_status = s
        .model_menu
        .target
        .as_deref()
        .filter(|_| s.panel.as_deref() == Some("composer-model") && s.model_menu.asked.is_none())
        .and_then(|bot| s.model_change_status(bot));
    if let Some(status) = model_status.filter(|status| Some(*status) != picker_status) {
        let failed = matches!(status, crate::model::ModelChangeStatus::Failed);
        zone = zone.child(
            text(tr(status.message()))
                .key("composer-model-status")
                .role(if failed { "alert" } else { "status" })
                .px(16.0)
                .pb(6.0)
                .font(font(k, 12.0, 400.0))
                .color(if failed {
                    crate::theme::danger(k)
                } else {
                    k.c.text_muted
                })
                .wrap_anywhere(),
        );
    }
    if let Some(notice) = &s.notice {
        zone = zone.child(
            super::parts::toast_plain(k, "notice-toast", notice, |s| s.notice = None)
                .self_center()
                .mb(6.0),
        );
    }
    // Keep the chat toast until a settings page renders the same error, or the offline bar /
    // attachment banner already says it once.
    let shown_in_attachment_banner = |error: &str| {
        s.attachment_errors
            .get(&s.draft_key())
            .is_some_and(|shown| shown == error)
    };
    if let Some(error) = &s.error
        && !super::bot_details::shows_page_error(s, bot, narrow)
        && offline_trouble(s).is_none()
        && !shown_in_attachment_banner(error)
    {
        zone = zone.child(
            super::parts::problem_toast(s, k, "error-toast", error, |s| s.error = None)
                .self_center()
                .mb(6.0),
        );
    }
    if let Some(menu) = mentions::menu(s, k).or_else(|| mentions::slash_menu(s, k)) {
        zone = zone.child(menu);
    } else if let Some(starters) = cat_starters(s, k, bot).or_else(|| main_bot_starters(s, k, bot))
    {
        zone = zone.child(starters);
    }
    let mut form = crate::theme::surface(
        col()
            .key("composer")
            .w_full()
            .min_w(0.0)
            .children(background_runs(s, k))
            .children(queued_messages(s, k, narrow))
            .children(plan_active.then(|| {
                row()
                    .key("composer-plan-banner")
                    .role("status")
                    .w_full()
                    .pl(16.0)
                    .pr(10.0)
                    .pt(8.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        rune::icon(&icons::MAP, 14.0)
                            .color(k.c.text_accent)
                            .a11y_hidden(),
                    )
                    .child(
                        text(tr(if s.developer {
                            "方案模式：只读分析，不修改文件"
                        } else {
                            "先出方案：只讨论和规划，暂不执行修改"
                        }))
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_accent)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                    )
                    .child(
                        link_capsule(
                            k,
                            "composer-plan-exit",
                            &tr(if s.developer {
                                "切回执行"
                            } else {
                                "开始执行"
                            }),
                            k.c.text_muted,
                            None,
                        )
                        .on_press(|s: &mut State| s.set_plan_mode(false)),
                    )
            }))
            .children(editing_this.then(|| {
                row()
                    .key("composer-editing-turn")
                    .w_full()
                    .pl(16.0)
                    .pr(10.0)
                    .pt(8.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(tr("编辑"))
                            .font(font(k, 12.0, 500.0))
                            .color(k.c.text_muted)
                            .grow(1.0),
                    )
                    .child(
                        link_capsule(k, "cancel-edit-turn", &tr("取消"), k.c.text_muted, None)
                            .on_press(|s: &mut State| s.cancel_edit_turn()),
                    )
            }))
            // What is being answered rides in the box with the answer.
            .children(references.reply.map(|reply| {
                super::timeline::message_quote(&reply, name, true, k)
                    .pl(16.0)
                    .pr(8.0)
                    .pt(8.0)
            }))
            .child(mentions::chips(s, k))
            .child(super::composer_attachments::chips(s, k))
            .child(controls)
            .children((!compact).then(|| resize_grip(s, k, lowest, highest))),
        s,
        k,
        4,
    )
    .radius(if compact {
        crate::theme::radius::PILL
    } else {
        crate::theme::radius::XL
    });
    if !narrow {
        form = form.max_w(super::timeline::REPLY_WIDTH);
    }
    if s.files_over || super::chat_drop::over(s) {
        form = form.border(1.5, k.c.text_accent);
    }
    // The message-options menu hangs from the whole form.
    zone = zone.child(form.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
        s.motion.record_anchor("composer", rect);
        if let (true, Some(room)) = (compact, &mut s.composer_room[shape]) {
            room[1] = rect[2];
        }
        // A new width may let the words back onto one line, so the view runs again.
        if s.composer_width == rect[2] {
            tx.live_only();
        }
        s.composer_width = rect[2];
    }));
    zone
}

fn cat_starters(s: &State, k: &Kit, bot: Option<&Value>) -> Option<El> {
    if !s.ready
        || s.running
        || s.chat_loading
        || !bot.is_some_and(|b| b["special"] == "cat")
        || s.messages.iter().any(|m| m["role"] == "user")
    {
        return None;
    }
    let third = if s.team().is_some() {
        (&icons::USERS, tr("团队版怎么协作"))
    } else if s.hooks.navigation().shows_account_entry() {
        (&super::action_card::MONITOR, tr("怎么用手机连电脑"))
    } else {
        (&super::panels::icons::BOXES, tr("怎么接入自定义模型"))
    };
    let prompts: [(&'static rune::Icon, String); 4] = [
        (&icons::LAYOUT_DASHBOARD, tr("教我做个实用挂件")),
        (&icons::CIRCLE_ALERT, tr("帮我看看哪里报错了")),
        third,
        (&icons::SPARKLES, tr("我还能怎么玩 Genmubot？")),
    ];
    let mut strip = row()
        .key("cat-starters")
        .w_full()
        .flex_wrap()
        .gap(6.0)
        .px(4.0)
        .pb(8.0);
    for (i, (glyph, prompt)) in prompts.into_iter().enumerate() {
        let send = prompt.clone();
        strip = strip.child(
            row()
                .key(format!("cat-starter-{i}"))
                .role("button")
                .label(prompt.clone())
                .focusable(true)
                .focus_halo(k, crate::theme::radius::PILL)
                .h(28.0)
                .shrink()
                .min_w(0.0)
                .px(10.0)
                .gap(5.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .fill(crate::theme::face_fill(k))
                .border(0.5, k.c.border_base)
                .hover(crate::theme::key_hover(k))
                .press(k.c.pressed)
                .press_scale(0.96)
                .child(rune::icon(glyph, 13.0).color(k.c.text_weak).a11y_hidden())
                .child(
                    text(prompt)
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_base)
                        .min_w(0.0)
                        .max_lines(1)
                        .truncate()
                        .shrink(),
                )
                .on_press(move |s: &mut State| {
                    if s.composer.text.trim().is_empty()
                        && s.selected_attachments().is_empty()
                        && s.selected_repositories().is_empty()
                    {
                        s.composer = rune::TextEdit::new(&send);
                        s.composer_edited();
                        s.queue_send();
                    } else {
                        s.ask_in_composer(&send);
                        s.composer.focused = true;
                    }
                }),
        );
    }
    Some(strip)
}

const BOT_STARTERS: [&str; 4] = [
    "梳理今天的待办和日程",
    "帮我分析资料空间里的文件",
    "帮我做一个实用小挂件",
    "总结最近的工作进展",
];

fn model_setup_link(s: &State, k: &Kit, bot: Option<&Value>) -> Option<El> {
    let bot = bot?;
    if s.team().is_some()
        || bot["members"].is_array()
        || bot["vendor"].as_str().is_some_and(|v| !v.is_empty())
    {
        return None;
    }
    let id = bot["provider"].as_str()?;
    let providers = s.catalogue(Some(bot["id"].as_str()?))["providers"].as_array()?;
    let provider = providers.iter().find(|p| p["id"] == id)?;
    if provider["installed"] == true && provider["signed_in"] == true {
        return None;
    }
    Some(
        text_link(
            k,
            "starter-open-providers",
            &tr("配置模型供应商"),
            |s| {
                super::notice::open_bot_providers(s, None);
            },
        )
        .help(tr("还没有配置可用的 AI 模型，配置后即可开始对话。")),
    )
}

fn main_bot_starters(s: &State, k: &Kit, bot: Option<&Value>) -> Option<El> {
    let bot_id = s.selected.as_deref().unwrap_or("");
    if !s.ready
        || s.running
        || s.chat_loading
        || s.messages.is_empty()
        || archived(s)
        || super::quota::sleeping(s, bot_id)
        || !bot
            .is_some_and(|b| b["main"] == true && b["special"] != "cat" && !b["members"].is_array())
        || s.messages.iter().any(|m| m["role"] == "user")
    {
        return None;
    }
    let mut strip = row()
        .key("main-bot-starters")
        .center_y()
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .px(4.0)
        .pb(8.0)
        .children(model_setup_link(s, k, bot));
    for (i, prompt) in BOT_STARTERS.into_iter().enumerate() {
        let label = tr(prompt);
        let fill_text = label.clone();
        strip = strip.child(
            row()
                .key(format!("main-bot-starter-{i}"))
                .role("button")
                .label(label.clone())
                .focusable(!s.busy)
                .disabled(s.busy)
                .focus_halo(k, crate::theme::radius::PILL)
                .h(28.0)
                .shrink()
                .min_w(0.0)
                .px(10.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .fill(crate::theme::face_fill(k))
                .border(0.5, k.c.border_base)
                .hover(crate::theme::key_hover(k))
                .press(k.c.pressed)
                .press_scale(0.96)
                .child(
                    text(label)
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_base)
                        .min_w(0.0)
                        .max_lines(1)
                        .truncate()
                        .shrink(),
                )
                .on_press(move |s: &mut State| {
                    if s.ready && !s.busy {
                        s.ask_in_composer(&fill_text);
                        s.composer.focused = true;
                    }
                }),
        );
    }
    Some(strip)
}

/// Who is working on a task: in a room the member, else the chat's Bot.
fn worker<'a>(s: &'a State, task: &str) -> Option<(&'a Value, &'a str)> {
    let (_, member, step) = s.thinking.iter().find(|(id, ..)| id == task)?;
    let bot = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == s.selected.as_deref())?;
    let who = if bot["members"].is_array() {
        s.bots
            .iter()
            .find(|b| b["id"].as_str() == Some(member.as_str()))
            .unwrap_or(bot)
    } else {
        bot
    };
    Some((who, step))
}

/// What a run says beside its dots: its place in the queue, else its Bot's playful line.
fn working_line(who: &Value, task: &str, raw_step: &str) -> String {
    // `queued:N` (controller/worker.rs): N runs wait ahead of this one for a sandbox.
    if let Some(ahead) = raw_step.strip_prefix("queued:") {
        genmubot_client_core::i18n::t("排队中（前面 {0} 个）", &[ahead])
    } else {
        super::progress::line(Some(who), task, raw_step)
    }
}

/// The dots and what a run is doing, for the head of its Bot's bubble; the cat dozes ("z z z")
/// instead of dots.
pub(super) fn working(s: &State, k: &Kit, task: &str) -> Option<El> {
    let (who, raw_step) = worker(s, task)?;
    let queued = raw_step.starts_with("queued:");
    let browsing = raw_step == "web" || raw_step.starts_with("web:");
    let step = working_line(who, task, raw_step);
    let reduced = s.motion.reduced_motion();
    let cat = who["avatar_shape"] == "shape_13";
    let narrow = super::island_dock::narrow(s);
    let open_browser = (browsing && s.virtual_browser_active()).then(|| {
        link_capsule(
            k,
            &format!("working-open-browser-{task}"),
            &tr("查看虚拟浏览器"),
            k.c.text_accent,
            Some(&icons::GLOBE),
        )
        .on_press(move |s: &mut State| {
            if narrow {
                if let Some(bot_id) = super::chat_side::virtual_browser_bot_id(s) {
                    super::panels::screen::open_virtual_browser_page(s, &bot_id);
                }
            } else {
                super::chat_side::open_tab(s, crate::model::ChatSideTab::Browser);
            }
        })
    });
    let in_reply = writing(s, task);
    let elapsed = (!queued && !in_reply)
        .then(|| thinking_elapsed(s, task))
        .flatten()
        .map(|secs| {
            text(genmubot_client_core::i18n::t(
                "用时 {0}",
                &[&duration(secs)],
            ))
            .key(format!("thinking-elapsed-{task}"))
            .font(crate::theme::tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_muted)
            .max_lines(1)
        });
    let line = row()
        .key("message-working")
        .role("status")
        .label(step.clone())
        .gap(9.0)
        .center_y()
        .min_w(0.0)
        .child(super::parts::thinking_dots(k, cat, reduced))
        .child(super::parts::shimmer(k, &step, reduced).shrink())
        .children(elapsed)
        .children(open_browser);
    // Nothing is stopped for being quiet (a long job can be); the owner is told, Stop at hand.
    // Known limit: the primary's clock against this one; a skew of minutes shifts the note.
    let Some(minutes) = s
        .task_heard
        .get(task)
        .map(|heard| (s.task_clock_ms - heard) / 60_000)
        .filter(|minutes| *minutes >= QUIET_MINUTES && !queued)
        .filter(|_| {
            // A run waiting on the owner's answer is quiet for them, not stuck.
            !s.messages.iter().any(|m| {
                (m["task_id"] == task || m["action"]["task_id"] == task)
                    && matches!(m["role"].as_str(), Some("approval" | "question"))
                    && m["action"]["status"] == "pending"
            })
        })
    else {
        // A running checklist already names the work. Preserve queue position,
        // the browser link and the stalled-task controls when applicable.
        if !queued
            && !browsing
            && in_reply
            && s.plans
                .get(task)
                .is_some_and(|steps| steps.iter().any(|step| step.1 != "completed"))
        {
            return None;
        }
        return Some(line);
    };
    let task = task.to_owned();
    let stop = (s.ready && s.may_stop()).then(|| {
        link_capsule(k, "message-quiet-stop", &tr("停止"), k.c.text_accent, None)
            .on_press(move |s: &mut State| s.dispatch(Action::Stop(task.clone())))
    });
    Some(
        col().gap(4.0).min_w(0.0).child(line).child(
            row()
                .key("message-quiet")
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(genmubot_client_core::i18n::t(
                        "已经 {0} 分钟没有新动静，可能卡住了",
                        &[&minutes.to_string()],
                    ))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap(),
                )
                .children(stop),
        ),
    )
}

/// How long a run may say nothing before the owner hears it may be stuck.
const QUIET_MINUTES: i64 = 10;

/// Whether the run already has a bubble for its live status and plan.
fn writing(s: &State, task: &str) -> bool {
    s.messages
        .iter()
        .rev()
        .any(|m| m["role"] == "assistant" && m["streaming"] == true && m["task_id"] == task)
}

fn thinking_rows(s: &State, k: &Kit) -> El {
    let mut rows = col().key("thinking").gap(16.0).min_w(0.0);
    for (task, ..) in &s.thinking {
        if writing(s, task) {
            continue;
        }
        let mut said = col().key(format!("thinking-{task}")).gap(8.0).min_w(0.0);
        if let Some((who, _)) = worker(s, task) {
            let face = s.avatars_bot.then(|| {
                crate::art::thinking_avatar(
                    s,
                    who,
                    task,
                    crate::theme::line(k, super::timeline::HEAD_FACE),
                    k.dark,
                )
                .key("thinking-avatar")
            });
            let narrow = super::island_dock::narrow(s);
            let mut status = working(s, k, task);
            let head = super::timeline::reply_head(
                s,
                (Some(who), who["name"].as_str().unwrap_or("Bot")),
                face,
                false,
                if narrow { None } else { status.take() },
                None,
                k,
            );
            said = said.child(head).children(status);
        }
        rows = rows.child(said);
    }
    rows
}

fn active_seconds(activity: &Value, now: i64) -> Option<u64> {
    let end = activity["waiting_since_ms"].as_i64().unwrap_or(now);
    let elapsed = end.checked_sub(activity["started_ms"].as_i64()?)?;
    let wait = activity["waited_ms"].as_i64().unwrap_or_default().max(0);
    (elapsed >= 0).then(|| (elapsed.saturating_sub(wait).max(0) / 1000) as u64)
}

fn thinking_elapsed(s: &State, task: &str) -> Option<u64> {
    let mut first = None;
    for m in s.messages.iter().filter(|m| m["task_id"] == task) {
        if m["activity"]["started_ms"].is_number() {
            return active_seconds(&m["activity"], s.task_clock_ms);
        }
        if let Some(at) = m["created_at"]
            .as_str()
            .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.timestamp_millis())
        {
            first = Some(first.map_or(at, |time: i64| time.min(at)));
        }
    }
    let start = first.or_else(|| s.task_heard.get(task).copied())?;
    let since = s.task_clock_ms.checked_sub(start)?;
    (since >= 0).then_some((since / 1000) as u64)
}

pub(super) fn poll_task_time(s: &mut State, tx: &mut rune::Tx) -> bool {
    if s.thinking.is_empty() {
        return false;
    }
    let now = chrono::Utc::now().timestamp_millis();
    let until_next_second = 1000 - now.rem_euclid(1000);
    tx.wake_after(std::time::Duration::from_millis(until_next_second as u64));
    if now / 1000 == s.task_clock_ms / 1000 {
        return false;
    }
    s.task_clock_ms = now;
    true
}

/// The steps down a thread: finished ones ticked and dimmed with the time they took, the one
/// the Bot is on turning, the rest waiting as empty rings. A step that used a connected app
/// wears that app's logo in the ring's place, the tick or the turning in its corner.
pub(super) fn trail(k: &Kit, key: &str, plan: &[crate::presentation::Step], live: bool) -> El {
    let done = plan.iter().filter(|step| step.1 == "completed").count();
    let mut list = col()
        .role("list")
        .label(format!("{} {done}/{}", tr("任务清单"), plan.len()))
        .w_full();
    for (i, (step, status, secs, tools)) in plan.iter().enumerate() {
        let (done, doing) = (status == "completed", live && status == "in_progress");
        let last = i + 1 == plan.len();
        let mark = match tools
            .iter()
            .find(|kind| !crate::presentation::BUILT_IN.contains(&kind.as_str()))
        {
            Some(app) => app_mark(k, app, done, doing),
            None if doing => super::parts::spinner(k, 14.0),
            None if done => rune::icon(&icons::CHECK, 16.0)
                .color(k.c.text_muted)
                .a11y_hidden(),
            None => super::check_mark(k, false),
        };
        let mut lead = col()
            .w(16.0)
            .items_center()
            .child(el().size(16.0, 18.0).center().child(mark));
        if !last {
            lead = lead.child(
                el().w(2.0)
                    .grow(1.0)
                    .min_h(6.0)
                    .my(1.0)
                    .radius(crate::theme::radius::PILL)
                    .fill(k.c.border_base)
                    .a11y_hidden(),
            );
        }
        let mut line = rune::row()
            .key(format!("{key}-{i}"))
            .role("listitem")
            .gap(8.0)
            .items_stretch()
            .child(lead)
            .child(
                text(step)
                    .font(font(k, 13.0, if doing { 500.0 } else { 400.0 }))
                    .color(if done { k.c.text_muted } else { k.c.text_base })
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere()
                    .pb(if last { 0.0 } else { 8.0 }),
            );
        if done && *secs > 0 {
            line = line.child(
                text(took(*secs))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .pt(1.0),
            );
        }
        list = list.child(line);
    }
    list
}

/// A connected app's logo in a step's ring's place: ticked in its corner once the step is
/// done, turning there while the Bot is on it.
fn app_mark(k: &Kit, app: &str, done: bool, doing: bool) -> El {
    let mut mark = el()
        .size(16.0, 16.0)
        .a11y_hidden()
        .child(super::panels::connections::brands::mark_sized(app, 16.0, k));
    // The corner sits on a disc of the card's face, so it reads over any logo.
    let corner = |inner: El| {
        el().size(10.0, 10.0)
            .absolute(9.0, 9.0)
            .radius(crate::theme::radius::PILL)
            .fill(crate::theme::face_fill(k))
            .center()
            .child(inner)
    };
    if done {
        // Smaller than any icon on the scale, so the tick is two strokes of its own.
        let (ink, cap) = (k.c.text_muted, rune::LineCap::Round);
        let tick = rune::Shape::new()
            .line([2.1, 4.2], [3.5, 5.6], 1.2, cap, ink)
            .line([3.5, 5.6], [6.0, 2.7], 1.2, cap, ink);
        mark = mark.child(corner(rune::canvas(tick).size(8.0, 8.0)));
    } else if doing {
        mark = mark.child(corner(super::parts::spinner(k, 8.0)));
    }
    mark
}

pub(super) fn took(secs: u64) -> String {
    use genmubot_client_core::i18n::t;
    if secs < 60 {
        t("{0} 秒", &[&secs.to_string()])
    } else {
        t("{0} 分", &[&(secs / 60).to_string()])
    }
}

fn duration(seconds: u64) -> String {
    use genmubot_client_core::i18n::t;
    let hours = seconds / 3600;
    let minutes = seconds / 60 % 60;
    let remainder = seconds % 60;
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(t("{0} 小时", &[&hours.to_string()]));
    }
    if minutes > 0 {
        parts.push(t("{0} 分", &[&minutes.to_string()]));
    }
    if remainder > 0 || parts.is_empty() {
        parts.push(t("{0} 秒", &[&remainder.to_string()]));
    }
    parts.join(" ")
}

/// One line under a reply: how long the run took and how many steps, the steps opening under it.
/// Open while the run goes, folded once it ends; what it changed or delivered shares the line.
pub(super) fn task_summary_indexed(
    s: &State,
    m: &Value,
    k: &Kit,
    index: Option<&super::timeline::TimelineIndex>,
) -> Option<El> {
    use genmubot_client_core::i18n::t;
    let task = m["task_id"].as_str().filter(|id| !id.is_empty())?;
    let live = m["streaming"] == true;
    let steps = m["run_steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let activity = &m["activity"];
    let running = live && activity["finished"] != true;
    let elapsed = activity["elapsed_secs"].as_u64().or_else(|| {
        running
            .then(|| active_seconds(activity, s.task_clock_ms))
            .flatten()
    });
    let waiting = activity["bots"]
        .as_array()
        .is_some_and(|bots| bots.iter().any(|bot| bot["status"] == "waiting"));
    // What the run changed, on this line when this is the row that carries it.
    let result_host = match index {
        Some(idx) => idx.host(s, &m["task_id"]),
        None => super::changes::host(s, &m["task_id"]),
    }
    .filter(|host| std::ptr::eq(*host, m))
    .is_some();
    let raw_changes = result_host
        .then(|| match index {
            Some(idx) => idx.changes(s, &m["task_id"]),
            None => s
                .messages
                .iter()
                .find(|row| row["role"] == "changes" && row["task_id"] == m["task_id"]),
        })
        .flatten();
    let hidden_file_count = (!s.developer)
        .then(|| {
            raw_changes
                .and_then(|row| row["files"].as_array())
                .map(Vec::len)
                .filter(|&n| n > 0)
        })
        .flatten();
    let changes = raw_changes.and_then(|row| super::changes::shown(s, row));
    let key = if live {
        format!("plan-{task}")
    } else {
        format!("plan-done-{task}")
    };
    let expandable = !steps.is_empty();
    // Developers see live steps expanded by default; non-developers keep them folded while
    // running so raw commands and file paths stay out of the way unless expanded on demand.
    let fold = format!("plan-fold-{task}");
    let flag = if running { fold } else { key.clone() };
    let default_open = running && s.developer;
    let open = expandable && default_open != s.edits.contains_key(&flag);
    let mut fields = Vec::new();
    if waiting || activity["waiting_since_ms"].is_number() {
        fields.push(tr("等待用户处理"));
    } else if running && (activity["started_ms"].is_number() || !steps.is_empty()) {
        fields.push(tr("正在处理"));
        if !open && let Some(activity) = super::run_steps::live_activity(steps) {
            fields.push(activity);
        }
    }
    if let Some(elapsed) = elapsed {
        fields.push(t("用时 {0}", &[&duration(elapsed)]));
        if !running && let Some(ms) = activity["waited_ms"].as_u64().filter(|n| *n >= 1000) {
            fields.push(t("等待审批 {0}", &[&duration(ms / 1000)]));
        }
    }
    if !steps.is_empty() {
        let completed = !live && !waiting && m["failed"] != true && m["end_note"].is_null();
        fields.push(super::run_steps::count(steps, completed));
    }
    if fields.is_empty() && changes.is_none() && hidden_file_count.is_none() {
        return None;
    }
    let title = fields.join(" · ");
    let mut header = row()
        .key(key.clone())
        .min_h(28.0)
        .gap(6.0)
        .center_y()
        .min_w(0.0)
        .radius(crate::theme::radius::SM)
        .child(
            text(title.clone())
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_weak)
                .max_lines(1)
                .min_w(0.0)
                .shrink(),
        );
    if expandable {
        header = header
            .role("button")
            .label(format!("{} · {title}", tr("任务过程")))
            .expanded(open)
            .focusable(true)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::SM)
            .child(super::disclosure_chevron(k, open))
            .on_press(move |s: &mut State| {
                if s.edits.remove(&flag).is_none() {
                    s.edits.insert(flag.clone(), rune::TextEdit::default());
                }
            });
    }
    let (changed, files) = match changes.map(|row| super::changes::line(s, &row, k)) {
        // No inset of its own: wrapped to a second line it starts under the time.
        Some((head, files)) => (Some(head.px(0.0)), files),
        None => (None, None),
    };
    let cards = open.then(|| {
        row()
            .key(format!("{key}-card"))
            .w_full()
            .min_w(0.0)
            .items_stretch()
            .gap(9.0)
            .child(el().w(1.0).fill(k.c.border_base).a11y_hidden())
            .child(super::run_steps::list_in(s, k, task, steps, running).py(4.0))
    });
    let narrow = super::island_dock::narrow(s);
    let summary_browser =
        (s.virtual_browser_active() && !open && steps.iter().any(|step| step["kind"] == "web"))
            .then(|| {
                link_capsule(
                    k,
                    &format!("{key}-open-browser"),
                    &tr("查看虚拟浏览器"),
                    k.c.text_accent,
                    Some(&icons::GLOBE),
                )
                .on_press(move |s: &mut State| {
                    if narrow {
                        if let Some(bot_id) = super::chat_side::virtual_browser_bot_id(s) {
                            super::panels::screen::open_virtual_browser_page(s, &bot_id);
                        }
                    } else {
                        super::chat_side::open_tab(s, crate::model::ChatSideTab::Browser);
                    }
                })
            });
    let dev_changes_nudge = hidden_file_count.map(|count| {
        let side_task = task.to_owned();
        let label = t(
            "修改了 {0} 个文件 · 开启开发者模式查看改动",
            &[&count.to_string()],
        );
        link_capsule(
            k,
            &format!("dev-nudge-changes-{task}"),
            &label,
            k.c.text_muted,
            Some(&icons::TERMINAL),
        )
        .on_press(move |s: &mut State| {
            s.developer = true;
            if !super::island_dock::narrow(s) && !side_task.is_empty() {
                super::chat_side::open_changes_turn(s, &side_task);
            }
        })
    });
    Some(
        col()
            .key(format!("{key}-summary"))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                row()
                    .flex_wrap()
                    .gap(10.0)
                    .center_y()
                    .min_w(0.0)
                    .children((!title.is_empty()).then_some(header))
                    .children(changed)
                    .children(dev_changes_nudge)
                    .children(summary_browser),
            )
            .children(cards)
            .children(files),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dev_context_path_formats_bot_and_optional_thread() {
        assert_eq!(dev_context_path("bot-1", None), "/bots/bot-1/dev-context");
        assert_eq!(
            dev_context_path("bot-1", Some("")),
            "/bots/bot-1/dev-context"
        );
        assert_eq!(
            dev_context_path("bot-1", Some("t-42")),
            "/bots/bot-1/dev-context?thread=t-42"
        );
        assert_eq!(
            dev_context_path("bot/a", Some(":shared")),
            "/bots/bot%2Fa/dev-context?thread=%3Ashared"
        );
        assert!(crate::model::dev_workbench_read(&dev_context_path(
            "bot-1",
            Some("t-42")
        )));
    }

    #[test]
    fn the_context_is_fetched_for_everyone_and_the_repository_chips_are_a_developer_s() {
        let mut s = State {
            ready: true,
            fixture: false,
            bots: vec![
                json!({"id": "b1", "name": "Dev"}),
                json!({"id": "cat", "name": "Cat", "special": "cat"}),
                json!({"id": "room", "name": "Room", "members": ["b1"]}),
            ],
            selected: Some("b1".into()),
            ..State::default()
        };

        // Everyone fetches it (the context ring is everyone's): a single ReadPanel and a Null
        // placeholder.
        assert!(sync_dev_context(&mut s));
        let path = dev_context_path("b1", None);
        assert_eq!(s.panel_cache.get(&path), Some(&Value::Null));
        assert!(
            s.actions
                .iter()
                .any(|action| matches!(action, Action::ReadPanel(p) if p == &path))
        );
        // Second call is a no-op while in-flight.
        assert!(!sync_dev_context(&mut s));
        assert!(!dev_capsule_visible(&s, s.bots.first(), false));

        // Once loaded, capsule is visible on wide layout for normal bots only.
        s.panel_cache.insert(
            path,
            json!({
                "repo": "acme/genmubot",
                "branch": "feat/dev-capsule",
                "worktree": true,
                "pull": {"repo": "acme/genmubot", "number": 42, "following": true},
                "node": {"kind": "local", "id": "local", "name": "本机", "online": true}
            }),
        );
        // The repository chips are a developer's only.
        assert!(!dev_capsule_visible(&s, Some(&s.bots[0]), false));
        s.developer = true;
        assert!(dev_capsule_visible(&s, Some(&s.bots[0]), false));
        assert!(!dev_capsule_visible(&s, Some(&s.bots[0]), true));
        assert!(!dev_capsule_visible(&s, Some(&s.bots[1]), false));
        assert!(!dev_capsule_visible(&s, Some(&s.bots[2]), false));
    }

    #[test]
    fn virtual_browser_pill_shows_outside_developer_mode_and_opens_docked_browser_tab() {
        use rune::{Env, Runtime};

        let bot = json!({"id": "b1", "name": "Helper"});
        let s = State {
            developer: false,
            ready: true,
            fixture: true,
            backend_session: Some(1),
            bots: vec![bot.clone()],
            selected: Some("b1".into()),
            virtual_browser: Some(json!({
                "active": true,
                "surface_id": "virtual:b1",
                "url": "https://www.github.com/login",
                "title": "Sign in",
                "held": true,
                "can_go_back": false,
                "can_go_forward": false,
            })),
            ..State::default()
        };

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                let bot = s.bots.first();
                let mut layout = col()
                    .w_full()
                    .h_full()
                    .child(navigation_header(s, &k, "b1", bot, false, 960.0));
                if s.chat_side {
                    layout = layout.child(super::chat_side::panel(s, &k, 720.0));
                }
                layout
            },
            (960.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("chat-virtual-browser-pill").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "github.com"));
        assert!(texts.iter().any(|t| t == &tr("已接管")));

        // Clicking the pill opens chat_side on ChatSideTab::Browser without dev-only tabs.
        let (x, y) = rt.find("chat-virtual-browser-pill").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0);

        assert!(rt.state.chat_side);
        assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Browser);
        assert!(super::panels::screen::browser_active(&rt.state));
        assert!(rt.find("chat-side-tab-overview").is_some());
        assert!(rt.find("chat-side-tab-browser").is_some());
        assert!(rt.find("chat-side-tab-changes").is_none());
        assert!(rt.find("chat-side-tab-terminal").is_none());
        assert!(rt.find("chat-side-browser-body").is_some());
    }

    #[test]
    fn a_wide_chat_reserves_no_title_row_and_fits_the_virtual_browser_control() {
        let bot = json!({"id": "b1", "name": "Helper"});
        let s = State {
            ready: true,
            fixture: true,
            bots: vec![bot],
            selected: Some("b1".into()),
            ..State::default()
        };
        let header_height = |s: State| {
            let mut rt = rune::Runtime::new(
                s,
                |s, _| {
                    col().w_full().h_full().child(navigation_header(
                        s,
                        &crate::theme::kit(false),
                        "b1",
                        s.bots.first(),
                        false,
                        960.0,
                    ))
                },
                (960.0, 720.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            (rt.presented("chat-header").unwrap().0[3], rt.state)
        };
        let (without_pill, mut s) = header_height(s);
        assert_eq!(without_pill, 8.0);

        s.virtual_browser = Some(json!({
            "active": true,
            "surface_id": "virtual:b1",
            "url": "https://example.com",
            "title": "Example",
            "held": false,
        }));
        let (with_pill, _) = header_height(s);
        assert_eq!(with_pill, without_pill + 24.0);
    }

    #[test]
    fn dev_context_meter_formats_tokens_thresholds_and_dispatches_handoff() {
        assert_eq!(format_context_tokens(950), "950");
        assert_eq!(format_context_tokens(1_200), "1.2k");
        assert_eq!(format_context_tokens(2_000), "2k");
        assert_eq!(format_context_tokens(128_400), "128k");
        assert_eq!(format_context_tokens(200_000), "200k");

        let normal = DevContextMeter::parse(&json!({
            "used_tokens": 128_400,
            "max_tokens": 200_000,
            "pct": 64,
            "turns": 18,
            "continuation": true
        }))
        .unwrap();
        assert_eq!(normal.label(), "128k / 200k · 64%");
        assert_eq!(normal.tone(), ContextTone::Normal);

        let warn = DevContextMeter::parse(&json!({
            "used_tokens": 160_000,
            "max_tokens": 200_000,
            "pct": 80,
            "turns": 22
        }))
        .unwrap();
        assert_eq!(warn.tone(), ContextTone::Warning);

        let danger = DevContextMeter::parse(&json!({
            "used_tokens": 184_000,
            "max_tokens": 200_000,
            "pct": 92,
            "turns": 30
        }))
        .unwrap();
        assert_eq!(danger.tone(), ContextTone::Danger);

        let turns_only = DevContextMeter::parse(&json!({
            "used_tokens": 0,
            "max_tokens": null,
            "turns": 8
        }))
        .unwrap();
        assert_eq!(turns_only.label(), "8 轮");
        assert_eq!(turns_only.tone(), ContextTone::Normal);

        assert!(DevContextMeter::parse(&json!({"used_tokens": 0, "turns": 0})).is_none());

        // The ring opens its menu, whose item dispatches Action::HandoffThread.
        let mut s = State {
            developer: true,
            ready: true,
            backend_session: Some(7),
            bots: vec![json!({"id": "b1", "name": "Dev"})],
            selected: Some("b1".into()),
            thread: Some("t-long".into()),
            ..State::default()
        };
        let path = dev_context_path("b1", Some("t-long"));
        s.panel_cache.insert(
            path,
            json!({
                "context": {
                    "used_tokens": 170_000,
                    "max_tokens": 200_000,
                    "pct": 85,
                    "turns": 24
                }
            }),
        );
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                let pills = dev_context_pills(s, &k, "b1", s.bots.first(), false, 1000.0, true);
                let menu = context_menu(s, &k).map(|m| m.build(&k));
                col()
                    .children(toolbar(pills, Vec::new(), &k))
                    .children(menu)
            },
            (720.0, 320.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("dev-capsule-handoff").is_some());
        let (cx, cy) = rt.find(CONTEXT_MENU).expect("context ring should render");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(rt.state.chat_side);
        assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Context);
        rt.state.panel = Some(CONTEXT_MENU.into());
        rt.frame(0.0);
        let (hx, hy) = rt
            .find("dev-capsule-handoff")
            .expect("handoff item should render");
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(0.0);
        assert!(rt.state.handoff_in_flight.is_some());
        assert!(rt.state.actions.iter().any(|action| match action {
            Action::Scoped { action, .. } => matches!(
                action.as_ref(),
                Action::HandoffThread { bot, source_thread, .. }
                    if bot == "b1" && source_thread.as_deref() == Some("t-long")
            ),
            Action::HandoffThread {
                bot, source_thread, ..
            } => bot == "b1" && source_thread.as_deref() == Some("t-long"),
            _ => false,
        }));
    }

    #[test]
    fn cat_starters_show_with_greeting_only_send_on_click_and_hide_after_user_message() {
        use rune::{Env, Runtime};

        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
            selected: Some("cat".into()),
            messages: vec![json!({"id": 1, "role": "assistant", "text": "喵……新来的？"})],
            ..State::default()
        };
        s.attachment_ready.insert(s.draft_key());
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                composer(s, &k, false, 960.0, 720.0, 260.0)
            },
            (960.0, 320.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("cat-starters").is_some());
        for i in 0..4 {
            assert!(rt.find(&format!("cat-starter-{i}")).is_some());
        }
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        // OSS local-only replaces phone-relay prompt with custom model guidance.
        assert!(texts.iter().any(|t| t == &tr("怎么接入自定义模型")));

        // Clicking a starter sends it immediately when the composer is empty.
        let (x, y) = rt.find("cat-starter-0").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|action| match action {
            Action::Scoped { action, .. } => matches!(
                action.as_ref(),
                Action::Send { sent, .. } if sent == &tr("教我做个实用挂件")
            ),
            Action::Send { sent, .. } => sent == &tr("教我做个实用挂件"),
            _ => false,
        }));

        // Once a user message exists, starter chips disappear.
        rt.update(|s, _| {
            s.messages
                .push(json!({"id": 2, "role": "user", "text": "教我做个实用挂件"}));
        });
        rt.frame(0.0);
        assert!(rt.find("cat-starters").is_none());

        // Team mode swaps the 3rd chip to team collaboration.
        let team_s = State {
            ready: true,
            boot: json!({"team": {"company": "acm12345678", "admin": false}}),
            bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
            selected: Some("cat".into()),
            messages: vec![json!({"id": 1, "role": "assistant", "text": "喵"})],
            ..State::default()
        };
        let mut team_rt = Runtime::new(
            team_s,
            |s, _| {
                let k = crate::theme::kit(false);
                composer(s, &k, false, 960.0, 720.0, 260.0)
            },
            (960.0, 320.0),
            Env::new(false, 1.0),
        );
        team_rt.frame(0.0);
        assert!(team_rt.find("cat-starters").is_some());
        let team_texts: Vec<String> = team_rt
            .elements()
            .into_iter()
            .filter_map(|e| e.text)
            .collect();
        assert!(team_texts.iter().any(|t| t == &tr("团队版怎么协作")));

        // Staged attachments or repositories must prefill instead of auto-sending.
        let mut staged = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
            selected: Some("cat".into()),
            messages: vec![json!({"id": 1, "role": "assistant", "text": "喵"})],
            ..State::default()
        };
        let draft_key = staged.draft_key();
        staged.attachment_ready.insert(draft_key.clone());
        staged
            .draft_attachments
            .insert(draft_key, vec![json!({"id": "att-1", "name": "doc.txt"})]);
        let mut staged_rt = Runtime::new(
            staged,
            |s, _| {
                let k = crate::theme::kit(false);
                composer(s, &k, false, 960.0, 720.0, 260.0)
            },
            (960.0, 320.0),
            Env::new(false, 1.0),
        );
        staged_rt.frame(0.0);
        let (sx, sy) = staged_rt.find("cat-starter-0").unwrap();
        staged_rt.pointer_down(sx, sy);
        staged_rt.pointer_up(sx, sy);
        staged_rt.frame(0.0);
        assert_eq!(staged_rt.state.composer.text, tr("教我做个实用挂件"));
        assert!(
            !staged_rt.state.actions.iter().any(|action| match action {
                Action::Scoped { action, .. } => matches!(action.as_ref(), Action::Send { .. }),
                Action::Send { .. } => true,
                _ => false,
            }),
            "starter chip must not auto-send when attachments are staged"
        );
    }

    mod conversation_properties {
        use super::*;
        use proptest::prelude::*;
        use rune::{Env, Runtime};

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(64))]

            #[test]
            fn offline_primary_server_never_duplicates_error_toast_beside_offline_bar(
                offline_ready in any::<bool>(),
                status_msg in "[a-zA-Z0-9_ -]{0,40}",
                poll_errors in prop::collection::vec("[a-zA-Z0-9_ .-]{1,40}", 1..=5),
                toast_error in "[a-zA-Z0-9_ .-]{1,40}",
                chat_err_present in any::<bool>(),
            ) {
                let is_offline = !offline_ready || chat_err_present;
                let mut s = State {
                    ready: offline_ready,
                    status: status_msg.clone(),
                    backend_session: Some(1),
                    bots: vec![json!({"id": "alpha", "name": "Alpha", "provider": "codex"})],
                    selected: Some("alpha".into()),
                    error: Some(toast_error.clone()),
                    ..State::default()
                };

                // Simulate a sequence of failed polls while offline: the offline bar stays
                // unified with retry and never spawns a duplicate error-toast beside it.
                if is_offline {
                    for err in &poll_errors {
                        if chat_err_present {
                            s.chat_read_error = Some(err.clone());
                        } else {
                            s.status = err.clone();
                        }
                        prop_assert!(offline_trouble(&s).is_some());
                    }
                } else {
                    prop_assert!(offline_trouble(&s).is_none());
                }

                let mut rt = Runtime::new(
                    s,
                    |s, _| {
                        let k = crate::theme::for_state(s);
                        chat(s, &k, false, 960.0, 720.0, 260.0)
                    },
                    (960.0, 720.0),
                    Env::new(false, 1.0),
                );
                rt.frame(0.0);

                if is_offline {
                    prop_assert!(rt.find("chat-read-error").is_some());
                    prop_assert!(rt.find("reconnect").is_some());
                    prop_assert!(
                        rt.find("error-toast").is_none(),
                        "duplicate error-toast rendered while offline bar is shown"
                    );
                    // Reconnecting restores the preserved toast error without the offline bar.
                    rt.update(|s, _| {
                        s.ready = true;
                        s.chat_read_error = None;
                    });
                    rt.frame(0.0);
                    prop_assert!(rt.find("chat-read-error").is_none());
                    prop_assert!(rt.find("error-toast").is_some());
                    prop_assert_eq!(rt.state.error.as_deref(), Some(toast_error.as_str()));
                } else {
                    prop_assert!(rt.find("chat-read-error").is_none());
                    prop_assert!(rt.find("error-toast").is_some());
                }
            }

            #[test]
            fn composer_minimum_height_never_clips_text_and_grows_monotonically_to_cap(
                font_size in 12.0f32..=22.0,
                ui_size in 85.0f32..=140.0,
                window_h in 420.0f32..=1000.0,
                width in 480.0f32..=1200.0,
                saved_h in prop::option::of(0.0f32..=50.0),
                lines_a in 1usize..=10,
                lines_b in 1usize..=10,
            ) {
                let (lo_lines, hi_lines) = if lines_a <= lines_b {
                    (lines_a, lines_b)
                } else {
                    (lines_b, lines_a)
                };
                let make_text = |n: usize| {
                    (0..n)
                        .map(|i| format!("第 {i} 行内容"))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let make_state = |draft: String| State {
                    ready: true,
                    backend_session: Some(1),
                    bots: vec![json!({"id": "alpha", "name": "Alpha", "provider": "codex"})],
                    selected: Some("alpha".into()),
                    font_size,
                    ui_size,
                    composer_height: saved_h,
                    composer: rune::TextEdit::new(draft),
                    ..State::default()
                };

                let s_lo = make_state(make_text(lo_lines));
                let k = crate::theme::for_state(&s_lo);
                let line_height = line(&k, 22.5);
                let (lowest, highest, tallest) = composer_height_bounds(line_height, window_h);

                // Algebraic bounds guarantee: even a tiny saved height never clips a single line.
                prop_assert!(lowest >= COMPOSER_MIN);
                prop_assert!(lowest - COMPOSER_PADDING >= line_height);
                prop_assert!(highest >= lowest);
                prop_assert!(tallest >= lowest - COMPOSER_PADDING);
                if let Some(h) = saved_h {
                    prop_assert!(h.clamp(lowest, highest) - COMPOSER_PADDING >= line_height);
                }

                // Real Rune layout check at lo_lines and hi_lines.
                thread_local! {
                    static COMPOSER_VP: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((960.0, 720.0)) };
                }
                fn composer_scene(s: &State, _: &mut rune::Cx<State>) -> El {
                    let (w, h) = COMPOSER_VP.with(std::cell::Cell::get);
                    let k = crate::theme::for_state(s);
                    composer(s, &k, false, w, h, 260.0)
                }
                let measure = |s: State| {
                    COMPOSER_VP.with(|vp| vp.set((width, window_h)));
                    let mut rt = Runtime::new(s, composer_scene, (width, window_h), Env::new(false, 1.0));
                    rt.frame(0.0);
                    let els = rt.elements();
                    let scroll = els
                        .iter()
                        .find(|el| el.path.ends_with("/composer-input/scroll"))
                        .expect("composer scroll");
                    let editor = els
                        .iter()
                        .find(|el| el.path.ends_with("/composer-input/scroll/input"))
                        .expect("composer editor");
                    (scroll.rect[3], editor.rect[3], editor.visible[3])
                };

                // Single line must never be clipped, even with a tiny saved height.
                // Rune snaps the scroll clip rect to integer pixels at scale=1 (up to 0.5pt),
                // and Parley quantizes text line height to 1/64pt (~0.016pt).
                let (one_scroll_h, one_text_h, one_vis_h) = measure(make_state(make_text(1)));
                prop_assert!(
                    one_scroll_h >= one_text_h
                        && one_scroll_h >= line_height
                        && one_vis_h + 0.5 >= one_text_h
                        && one_vis_h + 0.55 >= line_height,
                    "single line clipped: scroll={one_scroll_h}, visible={one_vis_h}, text={one_text_h}, line_height={line_height} (font_size={font_size}, ui_size={ui_size}, saved_h={saved_h:?})"
                );

                let (_, _, vis_lo) = measure(s_lo);
                let (_, _, vis_hi) = measure(make_state(make_text(hi_lines)));
                prop_assert!(
                    vis_lo + 0.55 >= line_height && vis_hi + 0.55 >= line_height,
                    "composer clipped below one line: vis_lo={vis_lo}, vis_hi={vis_hi}, line_height={line_height}"
                );
                prop_assert!(
                    vis_hi + 0.5 >= vis_lo,
                    "composer visible height decreased as lines grew: lo={lo_lines} ({vis_lo}) > hi={hi_lines} ({vis_hi})"
                );
                let min_cap = saved_h.map_or(line_height, |h| h.clamp(lowest, highest) - COMPOSER_PADDING);
                prop_assert!(
                    vis_hi <= tallest.max(min_cap) + 1.0,
                    "composer visible height exceeded cap: vis_hi={vis_hi} > cap={}",
                    tallest.max(min_cap)
                );
            }
        }
    }

    #[test]
    fn empty_chat_renders_starters_and_hint_for_bots_and_rooms_only() {
        use rune::{Env, Runtime};

        let render = |s: State| {
            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let k = crate::theme::kit(false);
                    chat(s, &k, false, 960.0, 720.0, 260.0).w_full().h_full()
                },
                (960.0, 720.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt
        };

        let mut fresh = unconfigured_main_bot();
        fresh.messages.clear();
        let mut rt = render(fresh);
        let (x, y) = rt.find("starter-open-providers").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.edits["providers-open"].text, "codex");

        // 1:1 Bot shows 4 starter chips + shortcut hint, clicking stages into composer.
        let mut bot_rt = render(State {
            ready: true,
            bots: vec![json!({"id": "b1", "name": "小助手"})],
            selected: Some("b1".into()),
            ..State::default()
        });
        assert!(bot_rt.find("chat-empty-starters").is_some());
        for i in 0..4 {
            assert!(bot_rt.find(&format!("empty-starter-{i}")).is_some());
        }
        assert!(bot_rt.find("chat-empty-hint").is_some());
        let (x, y) = bot_rt.find("empty-starter-0").unwrap();
        bot_rt.pointer_down(x, y);
        bot_rt.pointer_up(x, y);
        bot_rt.frame(0.0);
        assert_eq!(bot_rt.state.composer.text, tr("梳理今天的待办和日程"));

        // Room shows 3 room-specific starter chips.
        let room_rt = render(State {
            ready: true,
            bots: vec![json!({"id": "r1", "name": "项目群", "members": ["b1", "b2"]})],
            selected: Some("r1".into()),
            ..State::default()
        });
        for i in 0..3 {
            assert!(room_rt.find(&format!("empty-starter-{i}")).is_some());
        }
        assert!(room_rt.find("empty-starter-3").is_none());

        // Cat hides generic empty-chat starters.
        let cat_rt = render(State {
            ready: true,
            bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
            selected: Some("cat".into()),
            ..State::default()
        });
        assert!(cat_rt.find("chat-empty-starters").is_none());
        assert!(cat_rt.find("chat-empty-hint").is_none());

        // Archived read-only tab hides starters and shortcut hint.
        let archived_rt = render(State {
            ready: true,
            bots: vec![json!({"id": "b1", "name": "小助手"})],
            selected: Some("b1".into()),
            thread: Some("arch-1".into()),
            threads: vec![json!({"id": "arch-1", "archived": true, "title": "旧主对话"})],
            ..State::default()
        });
        assert!(archived_rt.find("chat-empty-starters").is_none());
        assert!(archived_rt.find("chat-empty-hint").is_none());

        // Narrow/mobile layout keeps starter chips but hides keyboard shortcut hint.
        let mut narrow_rt = Runtime::new(
            State {
                ready: true,
                bots: vec![json!({"id": "b1", "name": "小助手"})],
                selected: Some("b1".into()),
                ..State::default()
            },
            |s, _| {
                let k = crate::theme::kit(false);
                chat(s, &k, true, 390.0, 720.0, 0.0).w_full().h_full()
            },
            (390.0, 720.0),
            Env::new(false, 1.0),
        );
        narrow_rt.frame(0.0);
        assert!(narrow_rt.find("chat-empty-starters").is_some());
        assert!(narrow_rt.find("chat-empty-hint").is_none());

        // Desktop hint uses Cmd+K on macOS and Ctrl+K elsewhere.
        let hint_text = bot_rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("chat-empty-hint"))
            .and_then(|e| e.text)
            .unwrap();
        if cfg!(target_os = "macos") {
            assert!(hint_text.contains("Cmd+K"), "{hint_text}");
        } else {
            assert!(hint_text.contains("Ctrl+K"), "{hint_text}");
        }
    }

    fn unconfigured_main_bot() -> State {
        State {
            ready: true,
            bots: vec![
                json!({"id": "main", "name": "Genmubot", "main": true, "provider": "codex"}),
            ],
            selected: Some("main".into()),
            boot: json!({"providers": [{"id": "codex", "installed": false, "signed_in": false}]}),
            messages: vec![json!({"id": 1, "role": "assistant", "text": "你好！我是你的主 Bot"})],
            ..State::default()
        }
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn localization_tests_model_link_fits_beside_or_above_the_starters() {
        use genmubot_client_core::i18n::{LANGUAGES, set_language};
        for (language, _) in LANGUAGES {
            set_language(language);
            for width in [320.0, 960.0] {
                let mut rt = rune::Runtime::new(
                    unconfigured_main_bot(),
                    |s, _| {
                        col().child(
                            main_bot_starters(s, &crate::theme::kit(true), s.bots.first()).unwrap(),
                        )
                    },
                    (width, 280.0),
                    rune::Env::new(false, 1.0),
                );
                rt.frame(0.0);
                let nodes = rt.elements();
                let rect = |key: &str| {
                    nodes
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap()
                        .rect
                };
                let [x, y, w, h] = rect("starter-open-providers");
                let [sx, sy, _, sh] = rect("main-bot-starter-0");
                assert!(
                    x >= 0.0 && x + w <= width && h == 24.0 && w > 20.0,
                    "{language}: {x} {w} {h}"
                );
                assert!(
                    sy >= y + h || sx >= x + w + 7.5 && (y + h / 2.0 - sy - sh / 2.0).abs() < 0.5,
                    "{language}: {x} {y} {w} {h} vs {sx} {sy} {sh}"
                );
            }
        }
        set_language("zh");
    }

    #[test]
    fn main_bot_greeting_shows_starters_and_model_cta_until_first_user_message() {
        use rune::{Env, Runtime};

        let mut rt = Runtime::new(
            unconfigured_main_bot(),
            |s, _| {
                let k = crate::theme::kit(false);
                composer(s, &k, false, 960.0, 720.0, 260.0)
            },
            (960.0, 320.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("starter-open-providers").is_some());
        assert!(rt.find("main-bot-starters").is_some());
        let (x, y) = rt.find("main-bot-starter-0").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.composer.text, tr("梳理今天的待办和日程"));

        rt.update(|s, _| {
            s.messages
                .push(json!({"id": 2, "role": "user", "text": "帮我看看待办"}));
        });
        rt.frame(0.0);
        assert!(rt.find("main-bot-starters").is_none());
        assert!(rt.find("starter-open-providers").is_none());
    }

    fn open_thread_tools(rt: &mut rune::Runtime<State>, id: &str) {
        let (x, y) = rt
            .find(&format!("thread-actions-{id}"))
            .expect("thread actions");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("thread-actions-back").is_some());
    }

    #[test]
    fn thread_menu_renders_pending_approvals_pin_inline_rename_and_pin_toggle() {
        use rune::{Env, Key, KeyEvent, Mods, Runtime};

        fn unwrap_action(action: &Action) -> &Action {
            match action {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }
        let s = State {
            ready: true,
            backend_session: Some(3),
            bots: vec![json!({"id": "b1", "name": "助手"})],
            selected: Some("b1".into()),
            thread: None,
            main_pending_approvals: 1,
            threads: vec![
                json!({"id": "t1", "title": "调研", "custom_title": true, "pinned": true, "pending_approvals": 2}),
                json!({"id": "t2", "title": "发布", "custom_title": false, "pinned": false, "pending_approvals": 0}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                let menu = thread_menu(s, &k, false).map(|m| m.build(&k));
                col()
                    .w_full()
                    .gap(8.0)
                    .children(thread_picker(s, &k, &s.bots[0]))
                    .children(menu)
            },
            (480.0, 400.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Header button shows pending approvals from non-active threads (t1 has 2; active main's 1 is excluded).
        assert!(rt.find("thread-pending-badge").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "待批 2"));
        assert!(texts.iter().any(|t| t == "待批 1"));
        assert!(rt.find("thread-pending-main").is_some());
        assert!(rt.find("thread-pending-t1").is_some());
        // The list reserves room for names. Only the pin status and one actions key are shown.
        assert!(rt.find("thread-actions-t1").is_some());
        assert!(rt.find("thread-pin-t1").is_none());
        assert!(rt.find("thread-rename-t1").is_none());
        assert!(rt.find("thread-pinned-t1").is_some());
        assert!(rt.find("thread-pinned-t2").is_none());
        rt.update(|s, _| s.busy = true);
        rt.frame(0.0);
        assert!(rt.find("thread-pin-t1").is_none());
        assert!(rt.find("thread-pinned-t1").is_some());
        rt.update(|s, _| s.busy = false);
        rt.frame(0.0);

        // Pin toggle on t2 dispatches UpdateThreadMeta with pinned: Some(true).
        open_thread_tools(&mut rt, "t2");
        let (px, py) = rt.find("thread-pin-t2").expect("pin button on t2");
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::UpdateThreadMeta { bot, thread, title: None, pinned: Some(true) }
                if bot == "b1" && thread == "t2"
        )));

        // Pin toggle on pinned t1 dispatches pinned: Some(false).
        rt.state.actions.clear();
        open_thread_tools(&mut rt, "t1");
        let (ux, uy) = rt.find("thread-pin-t1").expect("unpin button on t1");
        rt.pointer_down(ux, uy);
        rt.pointer_up(ux, uy);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::UpdateThreadMeta { bot, thread, title: None, pinned: Some(false) }
                if bot == "b1" && thread == "t1"
        )));

        // Rename button opens inline TextInput; Escape cancels it.
        rt.state.actions.clear();
        open_thread_tools(&mut rt, "t2");
        let (rx, ry) = rt.find("thread-rename-t2").expect("rename button on t2");
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("thread-rename-input").is_some());
        assert_eq!(
            rt.state
                .thread_tools
                .as_ref()
                .map(|tools| tools.id.as_str()),
            Some("t2")
        );
        let (ix, iy) = rt
            .find("thread-rename-input/value/input")
            .expect("rename text input");
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.state.thread_tools.is_none(),
            "expected Escape to cancel rename; input_focused={:?}",
            rt.state
                .thread_tools
                .as_ref()
                .and_then(|t| t.rename.as_ref())
                .map(|e| e.focused),
        );
        assert!(rt.find("thread-rename-input").is_none());

        // Opening rename again, typing a new title, and pressing Enter dispatches UpdateThreadMeta.
        open_thread_tools(&mut rt, "t2");
        let (rx, ry) = rt.find("thread-rename-t2").unwrap();
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (ix, iy) = rt
            .find("thread-rename-input/value/input")
            .expect("rename text input");
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|s, _| {
            if let Some(edit) = s
                .thread_tools
                .as_mut()
                .and_then(|tools| tools.rename.as_mut())
            {
                edit.text = "  新名称  ".into();
            }
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.thread_tools.is_none());
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::UpdateThreadMeta {
                bot,
                thread,
                title: Some(Some(title)),
                pinned: None,
            } if bot == "b1" && thread == "t2" && title == "新名称"
        )));
    }

    #[test]
    fn more_menu_exposes_markdown_export_actions() {
        use rune::{Env, Runtime};

        fn unwrap_action(action: &Action) -> &Action {
            match action {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }
        let s = State {
            ready: true,
            backend_session: Some(4),
            bots: vec![json!({"id": "b1", "name": "助手"})],
            selected: Some("b1".into()),
            thread: Some("t1".into()),
            messages: vec![json!({"id": 1, "role": "assistant", "text": "你好"})],
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                col().children(more_menu(s, 1000.0, false).map(|m| m.build(&k)))
            },
            (360.0, 320.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == &tr("复制整段对话 (Markdown)")));
        assert!(texts.iter().any(|t| t == &tr("导出对话到资料空间")));

        let (cx, cy) = rt.find("chat-export-copy").expect("copy export item");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ExportThreadCopy { bot, thread }
                if bot == "b1" && thread.as_deref() == Some("t1")
        )));

        rt.state.actions.clear();
        let (sx, sy) = rt.find("chat-export-space").expect("space export item");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ExportThreadToSpace { bot, thread }
                if bot == "b1" && thread.as_deref() == Some("t1")
        )));

        // Empty conversations hide export options.
        rt.update(|s, _| s.messages.clear());
        rt.frame(0.0);
        assert!(rt.find("chat-export-copy").is_none());
        assert!(rt.find("chat-export-space").is_none());

        // Team Bots hide space export while keeping Markdown copy, and non-admin members with
        // only exportable messages still get a non-empty more_menu.
        let team_member = State {
            ready: true,
            backend_session: Some(4),
            bots: vec![json!({"id": "tb1", "name": "团队助手", "team": {"role": "member"}})],
            selected: Some("tb1".into()),
            messages: vec![json!({"id": 1, "role": "assistant", "text": "你好"})],
            ..State::default()
        };
        assert!(team_member.chat_only());
        let mut team_rt = Runtime::new(
            team_member,
            |s, _| {
                let k = crate::theme::kit(false);
                col().children(more_menu(s, 1000.0, false).map(|m| m.build(&k)))
            },
            (360.0, 320.0),
            Env::new(false, 1.0),
        );
        team_rt.frame(0.0);
        assert!(team_rt.find("chat-export-copy").is_some());
        assert!(team_rt.find("chat-export-space").is_none());
    }

    #[test]
    fn thread_rename_trailing_events_after_dismissal_do_not_panic() {
        use rune::{Env, Ime, Runtime};

        let s = State {
            ready: true,
            backend_session: Some(3),
            bots: vec![json!({"id": "b1", "name": "助手"})],
            selected: Some("b1".into()),
            threads: vec![
                json!({"id": "t2", "title": "发布", "custom_title": false, "pinned": false}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .children(thread_menu(s, &k, false).map(|m| m.build(&k)))
            },
            (480.0, 320.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        open_thread_tools(&mut rt, "t2");
        let (rx, ry) = rt.find("thread-rename-t2").expect("rename button on t2");
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (ix, iy) = rt
            .find("thread-rename-input/value/input")
            .expect("rename text input");
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        // Dismiss the editor without rebuilding the tree yet, then deliver trailing IME & blur.
        rt.state.thread_tools = None;
        rt.ime(Ime::Commit("trailing".into()));
        rt.pointer_down(0.0, 0.0);
        rt.pointer_up(0.0, 0.0);
        rt.frame(0.0);
        assert!(rt.state.thread_tools.is_none());
        assert!(rt.find("thread-rename-input").is_none());
    }

    #[test]
    fn team_bot_admin_cannot_edit_meta_on_private_member_threads_and_unnamed_private_counts_pending()
     {
        use rune::{Env, Runtime};

        let admin_state = State {
            ready: true,
            backend_session: Some(3),
            bots: vec![json!({"id": "tb1", "name": "团队助手", "team": {"role": "admin"}})],
            selected: Some("tb1".into()),
            threads: vec![
                json!({"id": "u-tanaka-tb1", "title": "私密问题", "owner": "田中", "pinned": false}),
                json!({"id": "t-team", "title": "团队任务", "pinned": false}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(
            admin_state,
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .children(thread_menu(s, &k, false).map(|m| m.build(&k)))
            },
            (480.0, 320.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("thread-pin-u-tanaka-tb1").is_none());
        assert!(rt.find("thread-rename-u-tanaka-tb1").is_none());
        assert!(rt.find("thread-actions-u-tanaka-tb1").is_none());
        open_thread_tools(&mut rt, "t-team");
        assert!(rt.find("thread-pin-t-team").is_some());
        assert!(rt.find("thread-rename-t-team").is_some());

        // Member viewing unnamed default private thread (`own` omitted from `s.threads`) still
        // counts pending approval/question cards shown in `s.messages`.
        let member_state = State {
            ready: true,
            backend_session: Some(3),
            bots: vec![json!({"id": "tb1", "name": "团队助手", "team": {"role": "member"}})],
            selected: Some("tb1".into()),
            thread: None,
            private_thread: Some("u-tanaka-tb1".into()),
            messages: vec![
                json!({"role": "approval", "action": {"status": "pending"}}),
                json!({"role": "question", "action": {"status": "pending"}}),
                json!({"role": "approval", "action": {"status": "executed"}}),
            ],
            ..State::default()
        };
        assert_eq!(
            choice_pending_approvals(&member_state, member_state.bots.first(), 1, None, None),
            2
        );
    }

    #[test]
    fn navigation_header_syncs_bookmarks_when_side_panel_is_closed_and_on_narrow() {
        use rune::{Env, Runtime};

        fn unwrap_action(action: &Action) -> &Action {
            match action {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }
        for narrow in [false, true] {
            let s = State {
                ready: true,
                backend_session: Some(5),
                bots: vec![json!({"id": "b1", "name": "助手"})],
                selected: Some("b1".into()),
                chat_side: false,
                ..State::default()
            };
            let view: fn(&State, &mut rune::Cx<State>) -> El = if narrow {
                |s, _| {
                    let k = crate::theme::kit(false);
                    let bot = s.bots.first();
                    navigation_header(s, &k, "b1", bot, true, 390.0)
                }
            } else {
                |s, _| {
                    let k = crate::theme::kit(false);
                    let bot = s.bots.first();
                    navigation_header(s, &k, "b1", bot, false, 390.0)
                }
            };
            let mut rt = Runtime::new(s, view, (390.0, 200.0), Env::new(false, 1.0));
            rt.frame(0.0);
            rt.frame(0.0);
            assert!(
                rt.state.actions.iter().any(|a| matches!(
                    unwrap_action(a),
                    Action::ReadPanel(path) if path == "/bots/b1/bookmarks"
                )),
                "expected bookmarks sync for narrow={narrow}"
            );
        }
    }

    #[test]
    fn window_key_global_shortcuts_cover_search_new_thread_cycle_and_bot_switch() {
        use rune::{Key, KeyEvent, Mods, Tx};

        let cmd = |c: char| KeyEvent {
            key: Key::Command(c),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        let mut tx = Tx::default();

        // 1. Cmd+K opens search even when sidebar is minimized, and toggles closed when open.
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "hidden-bot", "name": "Hidden", "hidden": true}),
                json!({"id": "deleted-bot", "name": "Deleted", "deleted": true}),
                json!({"id": "normal-bot", "name": "Normal"}),
                json!({"id": "main-bot", "name": "Main", "main": true}),
                json!({"id": "pinned-bot", "name": "Pinned", "pinned": true}),
                json!({"id": "cat", "name": "Cat", "special": "cat"}),
                json!({"id": "room", "name": "Room", "members": ["main-bot"]}),
            ],
            selected: Some("main-bot".into()),
            threads: vec![
                json!({"id": "t-1", "title": "First"}),
                json!({"id": "t-2", "title": "Second"}),
            ],
            ..State::default()
        };
        super::super::island_dock::minimize(&mut s, super::super::island_dock::BOT);

        // Shifted Cmd+K should not toggle search.
        assert!(!super::super::window_key(
            &mut s,
            &KeyEvent {
                key: Key::Command('k'),
                mods: Mods {
                    cmd: true,
                    shift: true,
                    ..Mods::default()
                },
            },
            &mut tx,
        ));
        assert_eq!(s.panel.as_deref(), None);

        // Cmd+K opens unified search.
        assert!(super::super::window_key(&mut s, &cmd('k'), &mut tx));
        assert_eq!(s.panel.as_deref(), Some("search"));
        // Cmd+K again toggles search closed.
        assert!(super::super::window_key(&mut s, &cmd('k'), &mut tx));
        assert_eq!(s.panel.as_deref(), None);

        // Platform-gated Key::Text modifier: macOS requires Cmd (!Ctrl), non-macOS requires Ctrl (!Cmd).
        #[cfg(target_os = "macos")]
        {
            assert!(!super::super::window_key(
                &mut s,
                &KeyEvent {
                    key: Key::Text("k".into()),
                    mods: Mods {
                        ctrl: true,
                        ..Mods::default()
                    },
                },
                &mut tx,
            ));
            assert_eq!(s.panel.as_deref(), None);
            assert!(super::super::window_key(
                &mut s,
                &KeyEvent {
                    key: Key::Text("k".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
                &mut tx,
            ));
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(!super::super::window_key(
                &mut s,
                &KeyEvent {
                    key: Key::Text("k".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
                &mut tx,
            ));
            assert_eq!(s.panel.as_deref(), None);
            assert!(super::super::window_key(
                &mut s,
                &KeyEvent {
                    key: Key::Text("k".into()),
                    mods: Mods {
                        ctrl: true,
                        ..Mods::default()
                    },
                },
                &mut tx,
            ));
        }
        assert_eq!(s.panel.as_deref(), Some("search"));
        assert!(super::super::window_key(&mut s, &cmd('k'), &mut tx));
        assert_eq!(s.panel.as_deref(), None);

        // Cmd+K must NOT close non-search panels (Remote Screen, quota keep, new-bot, providers, vault).
        for protected_panel in [
            super::super::panels::screen::PAGE,
            super::super::quota::KEEP,
            "new-bot",
            "providers",
            "vault",
        ] {
            s.panel = Some(protected_panel.into());
            assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
            assert_eq!(s.panel.as_deref(), Some(protected_panel));
        }
        s.panel = None;

        // Active IME preedit in any editor immediately blocks all global shortcuts.
        s.composer
            .ime(&rune::Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
        assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
        assert!(!super::super::window_key(&mut s, &cmd('1'), &mut tx));
        s.composer.cancel_composition();

        let mut draft_edit = rune::TextEdit::new("");
        draft_edit.ime(&rune::Ime::Preedit("hao".into(), Some((0, 3)), Vec::new()));
        s.edits.insert("draft-field".into(), draft_edit);
        assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
        s.edits.clear();

        let mut page_editor = super::super::space::page::Editor::default();
        page_editor
            .block
            .ime(&rune::Ime::Preedit("wen".into(), Some((0, 3)), Vec::new()));
        s.pages.insert("mine/doc.md".into(), page_editor);
        assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
        s.pages.clear();

        // Overlays (stage card, release notes, context menu, pick_kind) block n/[ / ] / 1..9.
        s.stage.open = Some(super::super::stage::COMPANY);
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
        assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
        assert!(!super::super::window_key(&mut s, &cmd('1'), &mut tx));
        s.stage.open = None;

        s.release_notes = Some(("0.7.18".into(), vec![]));
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
        assert!(!super::super::window_key(&mut s, &cmd('1'), &mut tx));
        s.release_notes = None;

        s.context_menu = Some(super::super::context_menu::Target::Link(
            "https://example.com".into(),
            None,
        ));
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
        assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
        s.context_menu = None;

        s.pick_kind = Some(Box::new(|_, _| {}));
        assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
        assert!(!super::super::window_key(&mut s, &cmd('k'), &mut tx));
        s.pick_kind = None;

        // 2. Cmd+N starts a new thread on a normal active bot when no modal panel is open.
        assert!(super::super::window_key(&mut s, &cmd('n'), &mut tx));
        assert!(s.actions.iter().any(|action| match action {
            Action::Scoped { action, .. } => matches!(action.as_ref(), Action::NewThread),
            Action::NewThread => true,
            _ => false,
        }));
        s.actions.clear();

        // Cmd+N does not fire when panel is open, on a room, on a special bot, or when !ready.
        s.panel = Some("settings".into());
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
        s.panel = None;

        s.selected = Some("room".into());
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));

        s.selected = Some("cat".into());
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));

        s.selected = Some("main-bot".into());
        s.ready = false;
        assert!(!super::super::window_key(&mut s, &cmd('n'), &mut tx));
        s.ready = true;
        assert!(s.actions.is_empty());

        // 3. Cmd+[ / Cmd+] cycles threads with wrap-around when panel is None.
        assert_eq!(s.thread, None);
        assert!(super::super::window_key(&mut s, &cmd(']'), &mut tx));
        assert_eq!(s.thread.as_deref(), Some("t-1"));
        assert!(super::super::window_key(&mut s, &cmd(']'), &mut tx));
        assert_eq!(s.thread.as_deref(), Some("t-2"));
        assert!(super::super::window_key(&mut s, &cmd(']'), &mut tx));
        assert_eq!(s.thread, None);
        assert!(super::super::window_key(&mut s, &cmd('['), &mut tx));
        assert_eq!(s.thread.as_deref(), Some("t-2"));

        // Blocked while a modal panel is open.
        s.panel = Some("settings".into());
        assert!(!super::super::window_key(&mut s, &cmd(']'), &mut tx));
        assert_eq!(s.thread.as_deref(), Some("t-2"));
        s.panel = None;

        // 4. Cmd+1..9 switches bots in sidebar order: pinned first, then main, then normal,
        //    skipping hidden and deleted bots.
        assert_eq!(
            visible_bot_ids(&s),
            vec!["pinned-bot", "main-bot", "normal-bot", "cat", "room"]
        );
        assert!(super::super::window_key(&mut s, &cmd('1'), &mut tx));
        assert_eq!(s.selected.as_deref(), Some("pinned-bot"));
        assert!(super::super::window_key(&mut s, &cmd('3'), &mut tx));
        assert_eq!(s.selected.as_deref(), Some("normal-bot"));
        assert!(!super::super::window_key(&mut s, &cmd('9'), &mut tx));
    }

    #[test]
    fn composer_queue_button_alt_enter_inline_editor_keys_attachments_and_promote() {
        use crate::model::{QueuedMessage, SendOrigin};
        use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};

        let mut s = State {
            ready: true,
            running: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "Dev"})],
            selected: Some("b1".into()),
            supplement_task: Some("running".into()),
            follow_up: Some(true),
            composer: TextEdit::new("正在写的草稿"),
            messages: vec![
                json!({
                    "id": 10,
                    "role": "user",
                    "task_id": "q-files",
                    "text": "",
                    "attachments": [
                        {"id": "f1", "filename": "design.pdf"},
                        {"id": "f2", "filename": "notes.md"}
                    ]
                }),
                json!({
                    "id": 11,
                    "role": "user",
                    "task_id": "q-count",
                    "text": "",
                    "attachments": [{"id": "f3"}, {"id": "f4"}]
                }),
            ],
            queued_messages: Some(vec![
                QueuedMessage {
                    receiving: false,
                    task: "q-text".into(),
                    text: "稍后执行这条".into(),
                    follow_up: None,
                    has_attachments: false,
                    held: false,
                },
                QueuedMessage {
                    receiving: false,
                    task: "q-files".into(),
                    text: String::new(),
                    follow_up: None,
                    has_attachments: true,
                    held: false,
                },
                QueuedMessage {
                    receiving: false,
                    task: "q-count".into(),
                    text: String::new(),
                    follow_up: None,
                    has_attachments: true,
                    held: false,
                },
            ]),
            ..State::default()
        };
        s.attachment_ready.insert(s.draft_key());

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                composer(s, &k, false, 960.0, 720.0, 260.0)
            },
            (960.0, 480.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("composer-queue-send").is_some());
        let send_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("send"))
            .expect("send button should render");
        assert_eq!(send_el.label.as_deref(), Some(tr("补充当前任务").as_str()));

        // Attachment filenames and fallback count render on queued rows.
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "design.pdf, notes.md"));
        assert!(
            texts
                .iter()
                .any(|t| t == &genmubot_client_core::i18n::t("附件 ({0})", &["2"]))
        );

        let (qx, qy) = rt.find("composer-queue-send").unwrap();
        rt.pointer_down(qx, qy);
        rt.pointer_up(qx, qy);
        rt.frame(0.0);
        assert_eq!(rt.state.panel.as_deref(), Some(SEND_MENU));
        assert!(rt.state.actions.is_empty());
        super::super::panels::close(&mut rt.state);
        rt.frame(0.0);

        // Alt+Enter in composer also queues immediately when running.
        let (ix, iy) = rt.find("input").unwrap();
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::Send {
                origin: SendOrigin::QueuedComposer,
                ..
            })
        ));

        // Inline queue editor supports Escape to cancel and Enter / Cmd+Enter to save.
        let (ex, ey) = rt.find("queue-edit-q-text").unwrap();
        rt.pointer_down(ex, ey);
        rt.pointer_up(ex, ey);
        rt.frame(0.0);
        assert!(rt.state.queue_editor.is_some());
        rt.key(KeyEvent::from(Key::Escape));
        rt.frame(0.0);
        assert!(rt.state.queue_editor.is_none());

        let (ex, ey) = rt.find("queue-edit-q-text").unwrap();
        rt.pointer_down(ex, ey);
        rt.pointer_up(ex, ey);
        rt.frame(0.0);
        rt.update(|s, _| {
            s.queue_editor.as_mut().unwrap().text = TextEdit::new("改好的排队消息");
            s.queue_editor.as_mut().unwrap().text.focused = true;
        });
        rt.frame(0.0);
        rt.key(KeyEvent::from(Key::Enter));
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::Scoped { action, .. })
                if matches!(action.as_ref(), Action::EditQueued { task, content, .. } if task == "q-text" && content == "改好的排队消息")
        ));

        // In "mod" send_key mode, plain Enter inserts a newline instead of saving; Cmd+Enter saves.
        rt.update(|s, _| {
            s.send_key = "mod".into();
            s.queue_editor.as_mut().unwrap().text = TextEdit::new("mod 模式修改");
            s.queue_editor.as_mut().unwrap().text.focused = true;
        });
        rt.frame(0.0);
        rt.key(KeyEvent::from(Key::Enter));
        rt.frame(0.0);
        assert!(rt.state.actions.is_empty());
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::Scoped { action, .. })
                if matches!(action.as_ref(), Action::EditQueued { task, content, .. } if task == "q-text" && content == "mod 模式修改")
        ));
        rt.update(|s, _| {
            s.send_key = "enter".into();
            s.queue_editor = None;
        });
        rt.frame(0.0);

        assert!(rt.find("queue-promote-q-text").is_some());
        assert!(rt.find("queue-promote-q-files").is_some());
        let (px, py) = rt.find("queue-promote-q-text").unwrap();
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        // Rapid double-click before controller::poll sets s.busy must NOT enqueue a duplicate promote.
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert_eq!(rt.state.actions.len(), 1);
        assert!(matches!(
            rt.state.actions.pop(),
            Some(Action::Scoped { action, .. })
                if matches!(
                    action.as_ref(),
                    Action::PromoteQueued { task, expected, .. }
                        if task == "q-text" && expected == "稍后执行这条"
                )
        ));
        // Composer draft and s.edits stay completely untouched.
        assert_eq!(rt.state.composer.text, "正在写的草稿");
        assert!(rt.state.edits.is_empty());

        // Calling promote while busy is a no-op.
        rt.state.busy = true;
        promote_queued_message(&mut rt.state, "q-text", "稍后执行这条");
        assert!(rt.state.actions.is_empty());
        rt.state.busy = false;
    }

    #[test]
    fn up_arrow_in_empty_composer_edits_latest_editable_user_message() {
        use rune::{Env, Key, KeyEvent, Runtime, TextEdit};

        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "Dev"})],
            selected: Some("b1".into()),
            messages: vec![
                json!({"id": 1, "role": "user", "text": "上一条问题", "task_id": "t1", "task_status": "completed"}),
                json!({"id": 2, "role": "assistant", "text": "回答", "task_id": "t1", "task_status": "completed"}),
            ],
            ..State::default()
        };
        s.attachment_ready.insert(s.draft_key());
        let snapshot = crate::composition::SendSnapshot::retry(
            crate::composition::Scope::new(1, "b1", None),
            &json!({"id": 1, "kind": "user_message", "content": "上一条问题"}),
        )
        .unwrap();
        s.retry_sources.insert("t1".into(), snapshot);

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                composer(s, &k, false, 960.0, 720.0, 260.0)
            },
            (960.0, 320.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let (ix, iy) = rt.find("input").unwrap();
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(0.0);

        // Pressing Up in an empty composer starts editing the latest turn.
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(0.0);
        assert!(rt.state.editing_current_turn());
        assert_eq!(rt.state.composer.text, "上一条问题");
        assert!(rt.state.composer.focused);

        // Cancel edit, type text, and verify Up does not hijack a non-empty composer.
        rt.update(|s, _| {
            s.cancel_edit_turn();
            s.composer = TextEdit::new("已有草稿");
            s.composer.focused = true;
        });
        rt.frame(0.0);
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(0.0);
        assert!(!rt.state.editing_current_turn());
        assert_eq!(rt.state.composer.text, "已有草稿");

        // Staged attachments, staged repositories, or chat_loading must block Up-arrow edit mode.
        rt.update(|s, _| {
            s.composer = TextEdit::new("");
            s.composer.focused = true;
            let key = s.draft_key();
            s.draft_attachments
                .insert(key, vec![json!({"id": "att-1", "filename": "a.png"})]);
        });
        rt.frame(0.0);
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(0.0);
        assert!(!rt.state.editing_current_turn());

        rt.update(|s, _| {
            s.draft_attachments.clear();
            let key = s.draft_key();
            s.draft_repositories.insert(key, vec!["org/repo".into()]);
            s.composer.focused = true;
        });
        rt.frame(0.0);
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(0.0);
        assert!(!rt.state.editing_current_turn());

        rt.update(|s, _| {
            s.draft_repositories.clear();
            s.chat_loading = true;
            s.composer.focused = true;
        });
        rt.frame(0.0);
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(0.0);
        assert!(!rt.state.editing_current_turn());
    }

    #[test]
    fn active_clock_freezes_and_resumes_without_charging_for_approval() {
        let mut run = json!({"started_ms":1000,"waiting_since_ms":2000});
        for now in [2000, 10000, 90000] {
            assert_eq!(active_seconds(&run, now), Some(1));
        }
        run["waiting_since_ms"] = Value::Null;
        run["waited_ms"] = json!(88000);
        assert_eq!(active_seconds(&run, 91000), Some(2));
        assert_eq!(active_seconds(&Value::Null, 91000), None);
    }

    #[test]
    fn pre_token_thinking_rows_display_live_elapsed_timer_and_hide_once_streaming() {
        use rune::{Env, Runtime, Tx};

        let started_rfc = "2026-12-08T00:00:00Z";
        let started_ms = chrono::DateTime::parse_from_rfc3339(started_rfc)
            .unwrap()
            .timestamp_millis();
        let s = State {
            ready: true,
            running: true,
            bots: vec![json!({"id": "b1", "name": "Dev"})],
            selected: Some("b1".into()),
            thinking: vec![("t-live".into(), "b1".into(), String::new())],
            task_clock_ms: started_ms + 12_000,
            messages: vec![json!({
                "id": 1,
                "role": "user",
                "task_id": "t-live",
                "text": "开始干活",
                "created_at": started_rfc,
            })],
            ..State::default()
        };

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                thinking_rows(s, &k)
            },
            (720.0, 240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("thinking-elapsed-t-live").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        let expected_12s = genmubot_client_core::i18n::t("用时 {0}", &[&duration(12)]);
        assert!(texts.iter().any(|t| t == &expected_12s));

        // Advancing task_clock_ms updates the elapsed display.
        rt.update(|s, _| s.task_clock_ms = started_ms + 65_000);
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        let expected_65s = genmubot_client_core::i18n::t("用时 {0}", &[&duration(65)]);
        assert!(texts.iter().any(|t| t == &expected_65s));

        // Once a streaming assistant bubble exists, working() suppresses the duplicate timer.
        rt.update(|s, _| {
            s.messages.push(json!({
                "id": 2,
                "role": "assistant",
                "task_id": "t-live",
                "streaming": true,
                "text": "开始了",
            }));
        });
        let mut working_rt = Runtime::new(
            rt.state,
            |s, _| {
                let k = crate::theme::kit(false);
                working(s, &k, "t-live").unwrap_or_else(el)
            },
            (720.0, 120.0),
            Env::new(false, 1.0),
        );
        working_rt.frame(0.0);
        assert!(working_rt.find("thinking-elapsed-t-live").is_none());

        // poll_task_time returns false when not thinking.
        let mut idle = State::default();
        let mut tx = Tx::default();
        assert!(!poll_task_time(&mut idle, &mut tx));
    }
}
