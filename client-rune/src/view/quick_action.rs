//! Complete button requests use the same transport as widgets. A draft (including
//! any files, edit target and quotes) is never used as a staging area.
use crate::composition::{MessageReply, References, Scope, SendSnapshot, encode, vault_command};
use crate::model::{Action, SendOrigin, State};
use crate::theme::tr;
use serde_json::Value;
use std::time::{Duration, Instant};

// "action:" is reserved for server-created approvals.
pub(crate) const REQUEST_PREFIX: &str = "quick-";

#[derive(PartialEq)]
enum Trigger {
    Starter(String),
    Question,
    Repair(String),
}

pub(crate) struct Pending {
    key: String,
    scope: Scope,
    trigger: Trigger,
    receipt: Option<Receipt>,
}

struct Receipt {
    path: String,
    task: String,
    next: Option<Instant>,
}

/// Keep adjacent actions still when a task starts or finishes, including in longer locales.
pub(super) fn button(
    k: &rune_kit::Kit,
    title: String,
    loading: bool,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> rune::El {
    let working = tr("正在处理");
    // Small button: two 12pt insets, plus a 16pt spinner and 6pt gap while running.
    let style = crate::theme::font(k, 12.0, 600.0);
    let measure = |label: &str| rune::text::measure(label, &[], style, None).0;
    let width = measure(&title).max(measure(&working) + 22.0).ceil() + 24.0;
    crate::theme::Button::new(if loading { working } else { title })
        .control_size(rune_kit::ControlSize::Small)
        .loading(loading)
        .disabled(disabled)
        .on_press(press)
        .build(k)
        .min_w(width)
}

pub(super) fn repairing(s: &State, bot: &str, routine: &str) -> bool {
    s.quick_actions.iter().any(|p| {
        p.scope.conversation.bot == bot
            && matches!(&p.trigger, Trigger::Repair(id) if id == routine)
    })
}

pub(super) fn starting(s: &State, button: &str) -> bool {
    s.quick_actions.iter().any(|p| {
        matches!(&p.trigger, Trigger::Starter(key) if key == button)
            && s.composition_scope().as_ref() == Some(&p.scope)
    })
}

pub(super) fn asking(s: &State) -> bool {
    s.quick_actions
        .iter()
        .any(|p| p.trigger == Trigger::Question && s.composition_scope().as_ref() == Some(&p.scope))
}

pub(crate) fn ask(s: &mut State, text: &str, reply: Option<MessageReply>) -> bool {
    let Some(scope) = s.composition_scope() else {
        return false;
    };
    send(s, scope, Trigger::Question, text, reply)
}

pub(super) fn start(s: &mut State, key: &str, text: &str) {
    let Some(scope) = s.composition_scope() else {
        return;
    };
    send(s, scope, Trigger::Starter(key.to_owned()), text, None);
}

pub(super) fn repair(s: &mut State, bot: &str, routine: &str, text: &str, details: &str) {
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return;
    };
    let details = MessageReply::from_value(&serde_json::json!({
        "entry": 0, "from": crate::composition::ReplyFrom::Selection,
        "name": tr("定时任务"),
        "text": crate::presentation::redact_text(details, &[]),
    }));
    let reply = match details {
        Ok(reply) => reply,
        Err(error) => {
            s.error = Some(error);
            return;
        }
    };
    send(
        s,
        Scope::new(session, bot, None),
        Trigger::Repair(routine.into()),
        &crate::presentation::redact_text(text, &[]),
        Some(reply),
    );
}

fn send(
    s: &mut State,
    scope: Scope,
    trigger: Trigger,
    text: &str,
    reply: Option<MessageReply>,
) -> bool {
    let target = &scope.conversation;
    // The controller gates the actual dispatch on its current blocking operations.
    // A just-completed cat claim can still have the previous frame's busy bit here.
    if !s.ready
        || s.onboarding.active()
        || s.local_execution_unavailable()
        || s.node_model_unavailable(&target.bot)
        || s.send_waits_for_computer(&target.bot)
        || s.actions.iter().any(|a| matches!(a, Action::Send { .. }))
        || s.quick_actions
            .iter()
            .any(|p| p.scope == scope && p.trigger == trigger)
    {
        s.error = Some(tr("现在发不出去，稍后再试"));
        return false;
    }
    if super::quota::sleeping(s, &target.bot) {
        super::quota::open_upgrade(s);
        return false;
    }
    if vault_command(text).is_some()
        || reply
            .as_ref()
            .is_some_and(|r| vault_command(&r.text).is_some())
    {
        s.error = Some(tr("此对话无法存入保险箱"));
        return false;
    }
    let refs = References {
        reply,
        ..Default::default()
    };
    let mut snapshot =
        match SendSnapshot::capture(scope.clone(), text, &[], refs, Default::default()) {
            Ok(value) => value,
            Err(error) => {
                s.error = Some(error);
                return false;
            }
        };
    if s.plan_mode.get(&target.key()).copied().unwrap_or(false) {
        snapshot.mode = Some("plan".into());
    }
    let key = format!(
        "{REQUEST_PREFIX}{}",
        genmubot_client_core::Api::request_id()
    );
    s.error = None;
    s.actions.push(Action::Send {
        origin: SendOrigin::Widget,
        session: scope.session,
        bot: target.bot.clone(),
        thread: (!target.thread.is_empty()).then(|| target.thread.clone()),
        key: key.clone(),
        sent: text.to_owned(),
        attachment_ids: vec![],
        snapshot,
    });
    s.quick_actions.push(Pending {
        key,
        scope,
        trigger,
        receipt: None,
    });
    true
}

pub(crate) fn sending(s: &State, key: &str) -> bool {
    s.quick_actions
        .iter()
        .any(|p| p.key == key && p.receipt.is_none())
}

pub(crate) fn failed(s: &mut State, key: &str, message: &str) {
    if sending(s, key) {
        s.quick_actions.retain(|p| p.key != key);
        s.error = Some(message.into());
    }
}

/// A receipt for a chat starter hands off to the conversation's own progress UI.
/// Repairs keep their buttons busy until that exact task ends, also off-chat.
pub(crate) fn accepted(s: &mut State, key: &str, task: Option<String>) -> bool {
    let Some(i) = s.quick_actions.iter().position(|p| p.key == key) else {
        return false;
    };
    let p = &mut s.quick_actions[i];
    if matches!(p.trigger, Trigger::Repair(_)) {
        let Some(task) = task.filter(|id| !id.is_empty()) else {
            failed(s, key, &tr("未收到有效回执，请先检查对话再重试。"));
            return true;
        };
        let path = format!(
            "/bots/{}/messages?request_id={}&status=true&thread=",
            encode(&p.scope.conversation.bot),
            encode(key)
        );
        p.receipt = Some(Receipt {
            path,
            task,
            next: Some(Instant::now()),
        });
    } else {
        s.quick_actions.swap_remove(i);
    }
    true
}

pub(crate) fn poll(s: &mut State, tx: &mut rune::Tx) {
    let now = Instant::now();
    s.quick_actions
        .retain(|p| Some(p.scope.session) == s.backend_session);
    for p in &mut s.quick_actions {
        if let Some(r) = &mut p.receipt
            && let Some(next) = r.next
        {
            if next <= now {
                r.next = None;
                s.actions.push(Action::ReadPanel(r.path.clone()));
            } else {
                tx.wake_after(next - now);
            }
        }
    }
}

pub(crate) fn reads(path: &str) -> bool {
    path.starts_with("/bots/")
        && path.contains("/messages?request_id=")
        && path.ends_with("&status=true&thread=")
}

pub(crate) fn received(s: &mut State, path: &str, result: Result<Value, String>) -> bool {
    let Some(i) = s
        .quick_actions
        .iter()
        .position(|p| p.receipt.as_ref().is_some_and(|r| r.path == path))
    else {
        return false;
    };
    let p = &mut s.quick_actions[i];
    let r = p.receipt.as_mut().unwrap();
    match result {
        Ok(v) if v["request_id"] == p.key && v["task_id"] == r.task => match v["status"].as_str() {
            Some("running" | "queued") => {
                r.next = Some(Instant::now() + Duration::from_secs(2));
                return false;
            }
            Some("completed") => {}
            None => s.error = Some(tr("未收到有效回执，请先检查对话再重试。")),
            _ => s.error = Some(tr("修复未完成，请查看对应 Bot 的对话")),
        },
        Err(message) => s.error = Some(message),
        _ => s.error = Some(tr("未收到有效回执，请先检查对话再重试。")),
    }
    let bot = s.quick_actions.swap_remove(i).scope.conversation.bot;
    s.dispatch(Action::ReadPanel(super::panels::routines::PATH.into()));
    s.dispatch(Action::ReadPanel(
        crate::bot_operations::Resource::Routines(bot).path(),
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repair_uses_the_matching_receipt_and_refreshes_only_after_completion() {
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            selected: Some("chat".into()),
            ..State::default()
        };
        repair(&mut s, "other", "routine", "fix", "report");
        let Some(Action::Send {
            key,
            bot,
            thread: None,
            ..
        }) = s.actions.pop()
        else {
            panic!("missing request")
        };
        assert_eq!(bot, "other");
        assert!(repairing(&s, "other", "routine"));
        assert!(!repairing(&s, "chat", "routine"));
        assert!(accepted(&mut s, &key, Some("task".into())));
        poll(&mut s, &mut rune::Tx::default());
        let Some(Action::ReadPanel(path)) = s.actions.pop() else {
            panic!("no receipt")
        };
        assert!(reads(&path));
        assert!(path.starts_with("/bots/other/messages?request_id="));
        let reply = |status: &str| Ok(json!({"request_id":key,"task_id":"task","status":status}));
        assert!(!received(&mut s, "/different", reply("completed")));
        for status in ["queued", "running"] {
            assert!(!received(&mut s, &path, reply(status)));
            poll(&mut s, &mut rune::Tx::default());
            assert!(s.actions.is_empty());
            assert!(repairing(&s, "other", "routine"));
        }
        assert!(received(&mut s, &path, reply("completed")));
        assert!(!repairing(&s, "other", "routine"));
        assert_eq!(s.actions.len(), 2);
        assert_eq!(s.selected.as_deref(), Some("chat"));
        assert!(s.error.is_none());
        s.actions.clear();
        repair(&mut s, "other", "routine", "fix", "report");
        let Some(Action::Send { key, .. }) = s.actions.pop() else {
            panic!("retry")
        };
        failed(&mut s, &key, "failed");
        assert!(!repairing(&s, "other", "routine"));
        assert_eq!(s.error.as_deref(), Some("failed"));
        repair(&mut s, "other", "routine", "fix", "report");
        s.backend_session = Some(2);
        poll(&mut s, &mut rune::Tx::default());
        assert!(!repairing(&s, "other", "routine"));
    }
}
