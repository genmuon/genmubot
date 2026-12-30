//! Confirmation modal overlay and chat attachment transfer reconciliation.
use super::*;

pub(super) fn confirming_mailbox(state: &State) -> Option<&str> {
    state
        .mail
        .current
        .as_deref()
        .filter(|id| {
            state
                .mail
                .ui_for(id)
                .is_some_and(|ui| ui.confirmation.is_some())
        })
        .or_else(|| {
            state
                .mail
                .uis
                .iter()
                .find(|(_, ui)| ui.confirmation.is_some())
                .map(|(id, _)| id.as_str())
        })
}

pub(super) fn confirmation<'a>(state: &'a State, fallback: &'a MailUi) -> Option<View<'a>> {
    let id = confirming_mailbox(state)?.to_owned();
    let settings = state.mail.ui_for(&id)?.settings_page;
    Some(View::new(state, Some(id), settings, fallback))
}

/// Nobody has read this mailbox yet, so a question about it waits for nothing but that read. It
/// can take long behind another mailbox, and holds back only the key that acts, not the way out.
pub(super) fn first_read(s: &View<'_>) -> bool {
    s.mail.busy && s.mail.mailbox().is_none_or(|b| b.status.is_none())
}

pub(in crate::view) fn dismiss_confirm(state: &mut State) {
    if let Some(view) = confirmation(state, &MailUi::default())
        && (!view.mail.busy || first_read(&view))
    {
        view.action(|s| s.mail.confirmation = None)(state);
    }
}

/// Whether the open question is to delete a mailbox. It is asked in the workbench, as the dialogs
/// of the rail are.
/// These two questions come from the widget, even when a letter is open elsewhere.
pub(in crate::view) fn widget_question(s: &State) -> Option<(&str, bool)> {
    let id = confirming_mailbox(s)?;
    let ui = s.mail.ui_for(id)?;
    match ui.confirmation {
        Some(Confirmation::DeleteMailbox(_)) => Some((id, ui.question_from_header)),
        Some(Confirmation::MakeBot(_)) if ui.question_from_header => Some((id, true)),
        _ => None,
    }
}

/// The confirmation a mailbox is waiting on, as ConfirmDialog over the whole window.
pub(in crate::view) fn confirm_layer(
    state: &State,
    k: &Kit,
    view: [f32; 2],
    reduced: bool,
) -> Vec<El> {
    let fallback = MailUi::default();
    let Some(s) = confirmation(state, &fallback) else {
        return Vec::new();
    };
    let Some(confirm) = s.mail.confirmation.as_ref() else {
        return Vec::new();
    };
    let (title, mut details, action, danger) = match confirm {
        Confirmation::Delete(intent) if intent.ids.len() == 1 => (
            t(
                "彻底删除「{0}」？",
                &[intent
                    .subjects
                    .first()
                    .filter(|subject| !subject.is_empty())
                    .cloned()
                    .unwrap_or_else(|| tr("（无主题）"))
                    .as_str()],
            ),
            tr("删除后无法恢复。"),
            "彻底删除",
            true,
        ),
        Confirmation::Delete(intent) => (
            t("彻底删除这 {0} 封邮件？", &[&intent.ids.len().to_string()]),
            tr("删除后无法恢复。"),
            "彻底删除",
            true,
        ),
        Confirmation::Logout(scope) => (
            t(
                "退出 {0}？",
                &[&scope.address.clone().unwrap_or_else(|| tr("邮箱"))],
            ),
            tr("签名、显示设置和邮件缓存一起清除。未发草稿保留在本设备上。"),
            "退出登录",
            true,
        ),
        Confirmation::DeleteMailbox(scope) => {
            let mut details = match &scope.address {
                Some(address) => t(
                    "将退出 {0}，并从侧栏移除该邮箱挂件，不会删除邮箱服务器上的邮件。",
                    &[address],
                ),
                None => tr("将从侧栏移除该邮箱挂件，不会删除邮箱服务器上的邮件。"),
            };
            if s.mail.compose().is_some_and(|draft| !draft.untouched()) {
                details = format!(
                    "{details}\n{}",
                    tr("尚未发送的内容会丢失。取消后可以继续编辑。")
                );
            }
            (
                t("删除「{0}」挂件？", &[&island_name(&s, &scope.island)]),
                details,
                "删除",
                true,
            )
        }
        Confirmation::MakeBot(scope) => (
            t(
                "给 {0} 做一个邮件助手？",
                &[&scope.address.clone().unwrap_or_else(|| tr("邮箱"))],
            ),
            tr("将创建一个连接此邮箱的专属助手，可帮你总结、检索和起草邮件。"),
            "创建",
            false,
        ),
        Confirmation::DiscardDraft(_) => (
            tr("放弃这封邮件的草稿？"),
            tr("尚未发送的内容会丢失。取消后可以继续编辑。"),
            "放弃草稿",
            true,
        ),
    };
    let cancel = s.action(|s: &mut State| s.mail.confirmation = None);
    let close = std::rc::Rc::new(dismiss_confirm);
    let mut body = col()
        .w_full()
        .child(crate::view::confirm_dialog::consequence(k, details.clone()));
    if let (Confirmation::DeleteMailbox(_), Some(error)) = (confirm, &s.mail.error) {
        let error = genmubot_client_core::i18n::t_server(error);
        details = format!("{details}\n{error}");
        body = body.child(
            crate::view::confirm_dialog::consequence(k, error)
                .color(crate::theme::danger(k))
                .role("alert"),
        );
    }
    let first_read = first_read(&s);
    let mut layers = crate::view::confirm_dialog::Confirm::body(
        (&title, body, &tr(action)),
        ("mail-confirm-cancel", "mail-confirm-accept"),
        (
            danger,
            s.mail.busy && !first_read,
            first_read || !s.ready || s.mail.session.is_none(),
        ),
    )
    .layer(
        (state, k, &details),
        ("mail-confirm-shade", "mail-confirmation", "mail-confirm"),
        (view, reduced),
        cancel,
        s.action(|s: &mut State| {
            let result = s.mail.confirm();
            action_result(s, result);
        }),
        move |s: &mut State| close(s),
    );
    // Deleting the mailbox removes the trigger itself. The add key survives it.
    if let Confirmation::DeleteMailbox(scope) = confirm
        && crate::view::popout::card_apart(state)
        && let Some(sheet) = layers.pop()
    {
        let target = if s.mail.question_from_header
            && crate::view::island_dock::detached(state, &scope.island)
        {
            crate::view::island_dock::more_anchor(&scope.island)
        } else {
            "island-add".into()
        };
        layers.push(sheet.focus_return(target));
    }
    layers
}

pub(super) fn chat_target_for(s: &State, scope: &crate::model::AttachmentScope) -> ChatTarget {
    let used = s.attachments_for(&scope.key).len() + s.pending_uploads_for(&scope.key).len();
    ChatTarget {
        session: scope.session,
        bot: scope.bot.clone(),
        thread: scope.thread.clone(),
        key: scope.key.clone(),
        room: 10usize.saturating_sub(used),
    }
}

pub(super) fn chat_target(s: &State) -> Option<ChatTarget> {
    let scope = s.attachment_scope()?;
    Some(chat_target_for(s, &scope))
}

pub(super) fn can_reconcile_transfer(s: &State) -> bool {
    chat_target(s).is_some_and(|target| s.mail.can_reconcile_transfer(&target))
}

pub(super) fn reconcile_transfer(s: &View<'_>, k: &Kit, blocked: bool) -> El {
    let available =
        !blocked && chat_target(s).is_some_and(|target| s.mail.can_reconcile_transfer(&target));
    group(k)
        .child(note(
            tr("邮件附件上传结果待确认。请在原邮箱和聊天中重新读取附件草稿。"),
            k,
        ))
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .child(compact_btn(
                    s,
                    "mail-transfer-reconcile",
                    "重新读取聊天附件",
                    !available,
                    k,
                    |s| {
                        if can_reconcile_transfer(s) {
                            s.queue_reload_attachments();
                            s.mail.transfer_reconcile_requested = true;
                        }
                    },
                ))
                .child(compact_btn(
                    s,
                    "mail-transfer-retry",
                    "重试未确认上传",
                    !available
                        || !s.mail.transfer_reconcile_requested
                        || !s.attachments_ready()
                        || s.attachment_busy(),
                    k,
                    |s| {
                        if s.attachments_ready()
                            && !s.attachment_busy()
                            && let Some(target) = chat_target(s)
                        {
                            let result = s.mail.retry_transfer(&target);
                            action_result(s, result);
                        }
                    },
                ))
                .child(
                    crate::theme::Button::new(tr("结束核对"))
                        .compact()
                        .variant(ButtonVariant::Ghost)
                        .disabled(blocked)
                        .on_press(s.action(|s| {
                            s.mail.transfer_retry = None;
                            s.mail.transfer_needs_retry = false;
                            s.mail.transfer_reconcile_requested = false;
                            s.mail.error = None;
                            s.mail.notice = Some(tr("已保留成功上传的附件。"));
                        }))
                        .build_beside_chat(s, k)
                        .key("mail-transfer-dismiss"),
                ),
        )
}

pub(in crate::view) fn to_scope(
    s: &mut State,
    scope: &crate::model::AttachmentScope,
    reference: MailRef,
) {
    if !s.attachments_ready_for(&scope.key) {
        s.mail.error = Some(tr("请先恢复当前聊天的附件草稿。"));
        return;
    }
    let target = chat_target_for(s, scope);
    s.mail.transfer(reference, target);
}

pub(in crate::view) fn to_chat(s: &mut State, reference: MailRef) {
    let Some(scope) = s.attachment_scope() else {
        s.mail.error = Some(tr("请先选择聊天。"));
        return;
    };
    to_scope(s, &scope, reference);
}
