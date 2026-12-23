use super::*;

pub(super) fn composer_send_enabled(s: &State) -> bool {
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

pub(super) fn stop_reply(s: &mut State) {
    if s.ready
        && s.running
        && s.may_stop()
        && let Some((task, _, _)) = s.thinking.first()
    {
        s.dispatch(Action::Stop(task.clone()));
    }
}

pub(in crate::view) fn send_menu(s: &State) -> menu::Menu {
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
        format!("{}\u{2003}Alt+Enter", tr("当前任务完成后再发送"))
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

pub(super) fn open_send_menu(s: &mut State, at: [f32; 2]) {
    if s.ready && s.running && (!s.is_room_selected() || s.collaborating()) {
        open_panel(s, SEND_MENU, None);
        s.menu_at = Some(at);
    }
}

/// Work the Bot does in the background for this conversation, each with its own Stop: a message
/// sent here leaves it going.
pub(super) fn background_runs(s: &State, k: &Kit) -> Option<El> {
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
                .child(super::icon_key::keeps_typing(
                    crate::theme::Button::new(tr("停止"))
                        .variant(rune_kit::ButtonVariant::Ghost)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(disabled)
                        .on_press(move |s| s.dispatch(Action::Stop(task.clone())))
                        .build(k)
                        .key(format!("background-stop-{}", run.task_id)),
                    super::quota::PHONE,
                )),
        );
    }
    Some(list)
}

fn queued_row_label(text: &str, attachments: &[Value], has_attachments: bool) -> String {
    let names: Vec<String> = attachments
        .iter()
        .filter_map(|file| {
            let name = file["filename"]
                .as_str()
                .or_else(|| file["name"].as_str())
                .filter(|name| !name.is_empty())?;
            Some(
                if crate::attachments::attachment_kind(name) == Some("mail") {
                    super::source_card::mail_title(file)
                } else {
                    name.to_owned()
                },
            )
        })
        .collect();
    let attachment_label = if !names.is_empty() {
        Some(names.join(", "))
    } else if !attachments.is_empty() {
        Some(genmubot_client_core::i18n::t(
            "附件 ({0})",
            &[&attachments.len().to_string()],
        ))
    } else if has_attachments {
        Some(tr("附件"))
    } else {
        None
    };
    let text_empty = text.trim().is_empty();
    match (text_empty, attachment_label) {
        (true, Some(label)) => label,
        (true, None) => tr("附件"),
        (false, Some(label)) => format!("{text}\u{2003}{label}"),
        (false, None) => text.to_owned(),
    }
}

pub(super) fn can_promote_queued(s: &State, message: &crate::model::QueuedMessage) -> bool {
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

pub(super) fn promote_queued_message(s: &mut State, task: &str, expected: &str) {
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

pub(super) fn edit_queued(s: &mut State, task: &str, expected: &str) {
    let mut text = rune::TextEdit::new(expected);
    s.composer.focused = false;
    text.focused = true;
    s.queue_editor = Some(crate::model::QueueEditor {
        task: task.to_owned(),
        expected: expected.to_owned(),
        text,
    });
}

/// Escape first closes what a press opened over the chat without taking the keyboard.
pub(in crate::view) fn close_over_chat(s: &mut State) -> bool {
    !super::quota::PHONE
        && !super::popout::covers_main(s)
        && (super::island_dock::glance::escape(s)
            || !super::island_dock::narrow(s)
                && !super::coordination::workspace_visible(s)
                && super::chat_side::escape_overlay(s))
}

/// Whoever typed in the editor of a queued message goes on in the message box, not on the key that
/// withdraws the message.
pub(crate) fn close_queue_editor(s: &mut State) -> Option<crate::model::QueueEditor> {
    let edit = s.queue_editor.take()?;
    s.composer.focused |= edit.text.focused && !super::quota::PHONE;
    Some(edit)
}

pub(super) fn save_queue_editor(s: &mut State) -> bool {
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

/// Whether the message box has the keyboard, or the queued message being edited above it. A phone
/// folds its keyboard for a press, and nothing but the message box brings it up again. An archived
/// chat has no message box, nor has a group chat without a commander.
pub(crate) fn typing(s: &State, phone: bool) -> bool {
    let queued = s.queue_editor.as_ref().is_some_and(|q| q.text.focused);
    !phone
        && s.popouts.width.get().is_none()
        && (s.composer.focused || queued)
        && !archived(s)
        && (!s.is_room_selected() || s.collaborating())
}

/// Pressing this leaves the keyboard in a message being typed, and in no other field.
pub(crate) fn goes_on_typing(s: &State, key: El) -> El {
    if typing(s, super::quota::PHONE) {
        super::icon_key::keeps_typing(key, super::quota::PHONE)
    } else {
        key
    }
}

/// A chat chosen from a list with a pointer takes the keyboard, so the next key goes into its
/// draft.
pub(in crate::view) fn type_next(s: &mut State, tx: &rune::Tx) {
    s.composer.focused |= by_pointer(tx, super::quota::PHONE);
}

/// A chat chosen with a key leaves the focus in its list, and a phone keeps its keyboard folded.
pub(super) fn by_pointer(tx: &rune::Tx, phone: bool) -> bool {
    !phone && tx.press_point().is_some()
}

pub(in crate::view) fn start_new_thread_shortcut(s: &mut State) -> bool {
    if !s.ready {
        return false;
    }
    let Some(id) = s.selected.as_deref() else {
        return false;
    };
    let bot = s.bots.iter().find(|b| b["id"].as_str() == Some(id));
    if !can_start_thread(s, bot) {
        return false;
    }
    s.dispatch(Action::NewThread);
    true
}

pub(crate) fn can_start_thread(s: &State, bot: Option<&Value>) -> bool {
    let Some(bot) = bot else {
        return false;
    };
    let is_room = bot["members"].is_array();
    let is_special = bot["special"].as_str().is_some_and(|v| !v.is_empty());
    let allowed = !s.chat_only() || can_start_private_thread(s);
    !is_room && !is_special && allowed
}

pub(in crate::view) fn cycle_thread(s: &mut State, delta: isize) -> bool {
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

pub(super) fn visible_bot_ids(s: &State) -> Vec<String> {
    super::sidebar::ordered_visible_bot_ids(s)
}

pub(in crate::view) fn switch_visible_bot(s: &mut State, index: usize) -> bool {
    let ids = visible_bot_ids(s);
    let Some(id) = ids.get(index) else {
        return false;
    };
    s.select_bot(id.clone());
    true
}

pub(super) fn latest_editable_turn(s: &State) -> Option<String> {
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
    let task = message.str_nonempty("task_id")?;
    if matches!(status, Some("queued" | "running")) || message["streaming"] == true {
        return None;
    }
    s.retry_sources
        .get(task)
        .is_some_and(|sent| sent.attachment_ids.is_empty())
        .then(|| task.to_owned())
}

pub(super) fn queued_messages(s: &State, k: &Kit, narrow: bool) -> Option<El> {
    let messages = s.queued_messages.as_deref().unwrap_or_default();
    let pending = s.pending_send.as_ref().filter(|p| {
        p.origin.defers()
            && p.key == s.draft_key()
            && Some(p.snapshot.scope.session) == s.backend_session.or(s.fixture.then_some(0))
    });
    let rows = messages.len() + usize::from(pending.is_some());
    if rows == 0 && s.queue_editor.is_none() {
        return None;
    }
    let disabled = !s.ready || s.busy || s.chat_loading;
    let look = super::icon_key::Look::default().disabled(disabled);
    let size = if narrow { 36.0 } else { 28.0 };
    let row_height = if narrow { 40.0 } else { 32.0 };
    let list_height = row_height * rows.min(3) as f32;
    let queue_row = |task: &str, label: String| {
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
            .gap(8.0)
            .center_y()
            .child(
                text(label)
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_base)
                    .max_lines(1)
                    .grow(1.0)
                    .min_w(0.0),
            )
            // The last rule separates the queue from the draft. Each rule moves with its row.
            .child(
                crate::theme::hairline(k)
                    .key(format!("queue-rule-{task}"))
                    .pin(Some(0.0), None, Some(0.0), Some(0.0))
                    .a11y_hidden(),
            )
    };
    let mut list = col().w_full();
    for message in messages {
        let task = &message.task;
        let expected = &message.text;
        let attachments = s
            .messages
            .iter()
            .find(|m| m["role"] == "user" && m["task_id"] == message.task)
            .map(|m| m.list("attachments"))
            .unwrap_or_default();
        let label = queued_row_label(expected, attachments, message.has_attachments);
        let look = look.disabled(disabled || message.receiving);
        let label = if message.receiving {
            format!("{}\u{2003}{label}", tr("正在发送"))
        } else if message.held {
            format!("{}\u{2003}{label}", tr("已暂停"))
        } else if s.follow_up == Some(true)
            && message.follow_up.is_some()
            && message.follow_up == s.supplement_task
        {
            format!("{}\u{2003}{label}", tr("待补充"))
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
            queue_row(task, label)
                .children(promote.map(|button| {
                    super::icon_key::keeps_typing(button.h(size), super::quota::PHONE)
                }))
                .child(edit)
                .child(cancel),
        );
    }
    if let Some(pending) = pending {
        let content = pending
            .snapshot
            .display_content
            .as_deref()
            .unwrap_or_else(|| crate::composition::trim_js(&pending.snapshot.original_text));
        let label = queued_row_label(
            content,
            &pending.attachments,
            !pending.attachment_ids.is_empty(),
        );
        list = list.child(
            queue_row("pending-send", format!("{}\u{2003}{label}", tr("正在发送"))).on_mount(
                |_: &mut State, tx| {
                    tx.scroll_to_bottom_instant("composer-queue-scroll");
                    tx.live_only();
                },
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
        .children((rows > 0).then(|| {
            col()
                .key("composer-queue-scroll")
                .w_full()
                .h(list_height)
                .scroll(ScrollSpec {
                    stick_bottom: rows > 3,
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
                    close_queue_editor(s);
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
        // The list above it comes and goes.
        let mut editor = col().key("queue-editor");
        if !super::quota::PHONE {
            // Its keys go away with it, and the next one withdraws the message.
            editor = editor.focus_return("composer-input");
        }
        queue = queue.child(
            editor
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
                        .gap(8.0)
                        .child(el().grow(1.0))
                        .child(super::icon_key::keeps_typing(
                            crate::theme::Button::new(tr("取消"))
                                .variant(rune_kit::ButtonVariant::Ghost)
                                .control_size(rune_kit::ControlSize::Small)
                                .on_press(|s| {
                                    close_queue_editor(s);
                                })
                                .build(k)
                                .key("queue-edit-dismiss"),
                            super::quota::PHONE,
                        ))
                        .child(super::icon_key::keeps_typing(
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
                                    if let Some(edit) = close_queue_editor(s) {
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
                            super::quota::PHONE,
                        )),
                ),
        );
    }
    Some(queue)
}

pub(super) const COMPOSER_MIN: f32 = 34.0;
pub(super) const SEND_GLYPH: f32 = 16.0;
pub(super) const STOP_MARK: f32 = 10.0;
pub(super) const COMPOSER_PADDING: f32 = 16.0;
const INLINE_PAD: f32 = 5.0;

/// Minimum, drag-maximum, and auto-grow-maximum heights for the composer at `line_height`.
pub(super) fn composer_height_bounds(line_height: f32, window_height: f32) -> (f32, f32, f32) {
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
pub(super) fn offline_trouble(s: &State) -> Option<String> {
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

/// The column the composer stands in, with its margins.
pub(super) fn composer_column(s: &State, narrow: bool, pad_left: f32) -> El {
    col()
        .w_full()
        .max_w(chat_column(s))
        .self_center()
        .pl(if narrow { 2.0 } else { pad_left })
        .pr(if narrow {
            2.0
        } else {
            20.0 + super::timeline::owner_gutter(s)
        })
}

/// A line in that column exactly as wide as the composer: what pops up above it stays over it.
pub(super) fn over_composer(narrow: bool) -> El {
    let line = row().w_full().min_w(0.0);
    if narrow {
        line
    } else {
        line.max_w(super::timeline::REPLY_WIDTH)
    }
}

pub(super) fn resize_grip(s: &State, k: &Kit, lowest: f32, highest: f32) -> El {
    let rendered = rune::memo::layout_size("composer-input").map_or(lowest, |size| size[1]);
    let zoom = crate::theme::zoom(s);
    let size = move |height: f32| height.clamp(lowest, highest).round();
    el().key("composer-height-grip")
        .local_only(true)
        .role("separator")
        .label(tr("调整输入框高度"))
        .focusable(true)
        .preserve_focus_on_press(typing(s, super::quota::PHONE))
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
                let next = size(drag.data - drag.dy / zoom);
                if s.composer_drag_height == Some(next) {
                    tx.live_only();
                } else {
                    s.composer_drag_height = Some(next);
                    tx.instant();
                }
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
            s.composer_hold_height = false;
        })
}

pub(super) fn composer(
    s: &State,
    k: &Kit,
    narrow: bool,
    width: f32,
    height: f32,
    pad_left: f32,
) -> El {
    if archived(s) {
        return row()
            .key("chat-archived")
            .w_full()
            .justify_center()
            .padding(12.0)
            .child(text(format!("{}\u{2003}{}", tr("归档"), tr("只读"))).color(k.c.text_muted));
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
    let lead = bot.and_then(|b| super::room::commander(s, b));
    let name = lead
        .or(bot)
        .and_then(|b| b["name"].as_str())
        .unwrap_or("Bot");
    let references = s.selected_references();
    let draft = !s.composer.text.trim().is_empty()
        || !s.selected_attachments().is_empty()
        || !s.selected_repositories().is_empty()
        || s.attachment_busy();
    let disclose = narrow || width < 620.0;
    let composer_panel = disclose
        && (matches!(s.panel.as_deref(), Some("composer-model"))
            || s.panel.as_deref() == Some(super::bot_details::APPROVAL_MENU));
    // The one-line layout leaves room for plain text and the toolbar.
    let only_words = !super::composer_attachments::has_content(s)
        && !s.attachment_busy()
        && s.background.is_empty()
        && !editing_this
        && !plan_active
        && references.reply.is_none()
        && references.mentions.is_none()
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
    // Both the text measurement and the saved room are in unscaled layout points.
    let zoom = crate::theme::zoom(s);
    let line_room = s.composer_room[shape]
        .or(s.composer_room[shape ^ 1])
        .map(|[room, then]| room + s.composer_width - then);
    let fits_width = |text: &str, width: f32| {
        // A huge single-line paste never fits. Skip shaping it on every frame.
        text.len() <= 512 && rune::text::measure(text, &[], font(k, 15.0, 400.0), None).0 <= width
    };
    let fits = empty
        || !s.composer.text.contains('\n')
            && line_room.is_none_or(|width| match s.composer.preedit() {
                None => fits_width(&s.composer.text, width),
                Some((ime, ..)) => {
                    s.composer.text.len().saturating_add(ime.len()) <= 512
                        && fits_width(&format!("{}{ime}", s.composer.text), width)
                }
            });
    let fixed_height = s.composer_hold_height && s.composer_height.is_some();
    let compact = only_words
        && fits
        && !fixed_height
        && s.composer_drag_height.is_none()
        && !options_open
        && !dictating;
    // At high zoom a docked widget can leave less room than a phone. Keep
    // the same Input options key when the draft wraps, so Send stays in its row.
    let tight = !room && (1.0..320.0).contains(&s.composer_width);
    let show_controls = !disclose || options_open || composer_panel || (!compact && !tight);

    let line_height = line(k, 22.5);
    let label = genmubot_client_core::i18n::t("给 {0} 发消息", &[name]);
    let placeholder =
        if empty && compact && line_room.is_some_and(|width| !fits_width(&label, width)) {
            tr("发送消息")
        } else {
            label.clone()
        };
    let editor = rune::text_input(&s.composer, font(k, 15.0, 400.0).lh(line_height))
        .key("input")
        .w_full()
        .label(label)
        .color(k.c.text_base)
        .placeholder(placeholder, k.c.text_faint)
        .caret(k.c.text_base, k.selection())
        // Without a connection the words stay here: only sending waits for it.
        .disabled(s.selected.is_none() || s.snapshot_preview || s.long_send_active())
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
            if event.key == rune::Key::Escape && close_over_chat(s) {
                return true;
            }
            // Escape lets go of the message being answered, or cancels editing the latest turn.
            if event.key == rune::Key::Escape {
                if s.selected_references().reply.is_some() {
                    s.clear_reply();
                    return true;
                }
                if s.editing_current_turn() {
                    s.cancel_edit_turn();
                    s.composer.focused = true;
                    return true;
                }
            }
            // Keep the controls mounted as Tab moves from the editor to its toolbar.
            if event.key == rune::Key::Tab && !show_controls {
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
    let one_line = (line_height + 1.0).ceil();
    let viewport = if compact {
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
        let minimum = s.composer_height.map_or(one_line, |height| {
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
            let next = Some([rect[2] / zoom - 6.0, s.composer_width]);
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
    let tools_ink = if tools_open {
        k.c.text_accent
    } else {
        k.c.icon_base
    };
    s.motion.mark_mounted_anchor("composer-plus");
    let controls = row()
        .key("composer-controls")
        .px(8.0)
        .pt(if compact { INLINE_PAD } else { 2.0 })
        .pb(if compact { INLINE_PAD } else { 8.0 })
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
                    if crate::view::island_dock::narrow(s)
                        || super::repositories::github(s).is_some()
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
                        && !crate::view::island_dock::narrow(s)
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
        .children(lead.map(|who| {
            row()
                .key("commander-recipient")
                .center_y()
                .gap(4.)
                .child(crate::art::avatar(s, who, 24., k.dark))
                .children((width > 460.).then(|| {
                    text(tr("指挥官"))
                        .font(font(k, 13., 500.))
                        .color(k.c.text_muted)
                }))
        }))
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
        .children((!show_controls && !compact).then(|| el().grow(1.0)))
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
                k.c.icon_base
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
                let line = crate::theme::control_line(k, k.c.bg_accent.alpha(0.38));
                pill = pill.border(0.5, line);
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
    let actions = actions.children((!show_controls || options_open || fold_settings).then(|| {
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
        k.c.icon_base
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
    let asking = !stopping && super::quick_action::asking(s);
    let allowed = if stopping { s.ready } else { active && !asking };
    let defer = options && s.queue_during_run();
    let follow = defer && s.follow_up_target().is_some();
    let (id, label, glyph, glyph_size) = if stopping {
        ("stop", "停止", &icons::SQUARE_BOLD, STOP_MARK)
    } else if follow {
        ("send", "补充当前任务", &icons::ARROW_UP_SEND, SEND_GLYPH)
    } else if defer {
        ("send", "排队发送", &icons::ARROW_UP_SEND, SEND_GLYPH)
    } else {
        ("send", "发送", &icons::ARROW_UP_SEND, SEND_GLYPH)
    };
    let queue_send = options.then(|| {
        let mode = if follow {
            tr("补充")
        } else if defer {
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
            .child(
                crate::view::menu_chevron(s.panel.as_deref() == Some(SEND_MENU), 13.0)
                    .color(k.c.icon_base),
            )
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
    let lit = stopping || active;
    let face = row()
        .key("composer-primary-face")
        .size(diameter, diameter)
        .center()
        .radius(radius)
        .fill(if lit { fill } else { k.c.text_base.alpha(0.09) });
    let face = if lit {
        crate::theme::key_relief(face)
    } else {
        face
    }
    .children(allowed.then(|| {
        rune::el()
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(radius)
            .fill(crate::theme::mix_oklab(fill, Color::WHITE, 0.08))
            .group_opacity(0.0, 1.0)
    }))
    .children(
        (!stopping && active).then(|| crate::theme::flow_band(crate::theme::action_highlight(k))),
    )
    .children(lit.then(|| crate::theme::key_sunk(fill, radius)))
    .child(if asking {
        super::parts::spinner(k, 16.0).key("quick-action-sending")
    } else {
        rune::icon(glyph, glyph_size).color(if lit { k.c.submit_icon } else { k.c.icon_base })
    })
    .a11y_hidden();
    let primary = row()
        .key(id)
        .role("button")
        .label(tr(if asking { "正在发送" } else { label }))
        .size(key, key)
        .center()
        .radius(crate::theme::radius::PILL)
        .focusable(allowed)
        .focus_halo(k, crate::theme::radius::PILL)
        .hover_group()
        .press_group()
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
    let mut zone = composer_column(s, narrow, pad_left)
        .key("composer-zone")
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
            text(format!("{}\u{2003}{}", tr("工作电脑"), tr("正在处理")))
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
            over_composer(narrow).justify_center().mb(6.0).child(
                super::parts::toast_plain(k, "notice-toast", notice, |s| s.notice = None)
                    .shrink()
                    .min_w(0.0),
            ),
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
        && !super::bot_details::shows_page_error(s, narrow)
        && offline_trouble(s).is_none()
        && !shown_in_attachment_banner(error)
    {
        zone = zone.child(
            over_composer(narrow).justify_center().mb(6.0).child(
                super::parts::problem_toast(s, k, "error-toast", error, |s| s.error = None)
                    .shrink()
                    .min_w(0.0),
            ),
        );
    }
    if let Some(menu) = mentions::menu(s, k).or_else(|| mentions::slash_menu(s, k)) {
        zone = zone.child(menu);
    } else if let Some(starters) = cat_starters(s, k, bot).or_else(|| main_bot_starters(s, k, bot))
    {
        zone = zone.child(starters);
    }
    // Queue rows sit above the editor. They change the surface shape, not the line layout.
    let queue = queued_messages(s, k, narrow);
    let single_row = compact && queue.is_none();
    let mut form = crate::theme::surface(
        col()
            .key("composer")
            .w_full()
            .min_w(0.0)
            .children(background_runs(s, k))
            .children(queue)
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
            .children(
                references
                    .reply
                    .as_ref()
                    .filter(|reply| reply.card.is_none())
                    .map(|reply| {
                        super::timeline::message_quote(s, reply, name, true, k)
                            .pl(16.0)
                            .pr(8.0)
                            .pt(8.0)
                    }),
            )
            .child(mentions::chips(s, k))
            .child(super::composer_attachments::chips(
                s,
                k,
                references.reply.as_ref().filter(|r| r.card.is_some()),
            ))
            .child(controls)
            .children((!compact).then(|| resize_grip(s, k, lowest, highest))),
        s,
        k,
        4,
    )
    .radius(if single_row {
        // Interpolate from the actual pill radius. The renderer clamps PILL
        // only after interpolation, which would round the entire expanded box.
        key.max(one_line) / 2.0 + INLINE_PAD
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
        let width = rect[2] / zoom;
        if let (true, Some(room)) = (compact, &mut s.composer_room[shape]) {
            room[1] = width;
        }
        // A new width may let the words back onto one line, so the view runs again.
        if s.composer_width == width {
            tx.live_only();
        }
        s.composer_width = width;
    }));
    zone
}
