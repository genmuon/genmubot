//! Complete button requests use the same transport as widgets. A draft (including
//! any files, edit target and quotes) is never used as a staging area.
use crate::composition::{MessageReply, References, Scope, SendSnapshot, encode, vault_command};
use crate::model::{Action, SendOrigin, State};
use crate::theme::tr;
use genmubot_client_core::i18n::{t, t_server};
use serde_json::Value;
use std::time::{Duration, Instant};

// "action:" is reserved for server-created approvals.
pub(crate) const REQUEST_PREFIX: &str = "quick-";

#[derive(PartialEq)]
enum Trigger {
    Starter(String),
    Question,
    Repair(String),
    /// Typed into a system notification. No page shows the words, so a send that fails puts them
    /// into the conversation's draft ([`kept`]).
    Notice {
        id: String,
        question: Option<String>,
        text: String,
    },
}

const RESTARTED: &str = "后台已经重启，请检查当前状态后手动重试。";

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
    // The spinner overlays the original caption so even a wrapped key keeps its size.
    let key = crate::theme::Button::new(title)
        .compact()
        .loading(loading)
        .disabled(disabled)
        .on_press(press)
        .build_wrapped(k);
    if loading {
        key.label(tr("正在处理"))
    } else {
        key
    }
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

/// Sends words typed into notification `id`. One notification is one request: the system
/// reporting it again finds the same message, on the server too.
pub(crate) fn reply(s: &mut State, id: &str, scope: Scope, question: Option<String>, text: &str) {
    if text.trim().is_empty() || sending(s, &format!("{REQUEST_PREFIX}{id}")) {
        return;
    }
    let at = scope.conversation.clone();
    if s.backend_session != Some(scope.session) || bot_name(s, &at.bot).is_none() {
        return kept(s, &at, text, RESTARTED);
    }
    let trigger = Trigger::Notice {
        id: id.to_owned(),
        question,
        text: text.to_owned(),
    };
    if !send(s, scope, trigger, text, None) {
        let why = s.error.take().unwrap_or_default();
        kept(s, &at, text, &why);
    }
}

/// The question these words are for, if they answer one.
pub(crate) fn question(s: &State, key: &str) -> Option<String> {
    s.quick_actions.iter().find_map(|p| match &p.trigger {
        Trigger::Notice { question, .. } if p.key == key => question.clone(),
        _ => None,
    })
}

fn bot_name(s: &State, bot: &str) -> Option<String> {
    s.bots
        .iter()
        .find(|b| b["id"] == bot && b["deleted"] != true)
        .map(|b| b["name"].as_str().unwrap_or("Bot").to_owned())
}

/// Words that were not sent wait in their conversation's draft, after anything already there.
/// Without the Bot no draft can show them, so the message itself does.
fn kept(s: &mut State, at: &crate::composition::Conversation, text: &str, why: &str) {
    s.error = Some(match bot_name(s, &at.bot) {
        Some(name) => {
            // A closed tab shows no draft either; the main conversation is always there.
            let gone = "找不到这段对话";
            let mut at = at.clone();
            if why == gone || why == t_server(gone) {
                at.thread.clear();
            }
            s.append_draft(&at, text);
            let told = t(
                "给「{0}」的回复没有发出，已放进草稿：{1}",
                &[&name, &t_server(why)],
            );
            unsent(&at, name, &told);
            told
        }
        None => t("回复没有发出，原来的对话已经不在这里：{0}", &[text]),
    });
}

fn unsent_target(at: &crate::composition::Conversation) -> crate::desktop::notifications::Target {
    let tab = if at.thread == crate::composition::SHARED_CHAT_THREAD {
        String::new()
    } else {
        at.thread.clone()
    };
    crate::desktop::notifications::Target {
        bot: at.bot.clone(),
        tab: Some(tab),
    }
}

/// Says so where the words were typed, when the window is not in front to show it. A click opens
/// the conversation with the draft.
fn unsent(at: &crate::composition::Conversation, name: String, told: &str) {
    use crate::desktop::notifications::{Notice, native};
    if crate::desktop::chat_focused() {
        return;
    }
    // The window has the message as well, so nothing more is said when this cannot be shown.
    let _ = native::post(&Notice {
        id: format!("unsent-{}", genmubot_client_core::Api::request_id()),
        title: name,
        body: told.to_owned(),
        target: unsent_target(at),
        asks: false,
        reply: None,
    });
}

/// Ends a request nobody waits for any more, without losing typed words.
fn end(s: &mut State, i: usize, why: &str) {
    let p = s.quick_actions.swap_remove(i);
    if let Trigger::Notice { text, .. } = &p.trigger {
        kept(s, &p.scope.conversation, text, why);
    }
}

/// The session is over. Whatever was on its way is not sent again.
pub(crate) fn reset(s: &mut State) {
    while !s.quick_actions.is_empty() {
        end(s, 0, RESTARTED);
    }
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
    let key = match &trigger {
        Trigger::Notice { id, .. } => format!("{REQUEST_PREFIX}{id}"),
        _ => format!(
            "{REQUEST_PREFIX}{}",
            genmubot_client_core::Api::request_id()
        ),
    };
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
    if sending(s, key)
        && let Some(i) = s.quick_actions.iter().position(|p| p.key == key)
    {
        s.error = Some(message.into());
        end(s, i, message);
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
    while let Some(i) = s
        .quick_actions
        .iter()
        .position(|p| Some(p.scope.session) != s.backend_session)
    {
        end(s, i, RESTARTED);
    }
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
    fn quick_action_wraps_without_moving_on_load() {
        let bounds = |width, loading| {
            let mut rt = rune::Runtime::new(
                State {
                    busy: loading,
                    ..State::default()
                },
                |s: &State, _| {
                    let k = rune_kit::Kit::neutral(false);
                    let title = "AI ile düzenle ve sadeleştir".into();
                    let compact = button(&k, title, s.busy, false, |_| {});
                    rune::row()
                        .w_full()
                        .center_y()
                        .child(compact.key("compact"))
                },
                (width, 160.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt.elements()
                .iter()
                .find(|e| e.key.as_deref() == Some("compact"))
                .unwrap()
                .rect
        };
        let wide = bounds(300.0, false);
        let narrow = bounds(96.0, false);
        assert!(narrow[0] + narrow[2] <= 96.5 && narrow[3] > wide[3]);
        assert_eq!(narrow, bounds(96.0, true));
        assert_eq!(wide, bounds(300.0, true));
    }

    fn away() -> State {
        State {
            ready: true,
            backend_session: Some(1),
            selected: Some("open".into()),
            composer: rune::TextEdit::new("half a thought"),
            bots: vec![
                json!({"id":"open","name":"Open"}),
                json!({"id":"other","name":"Other"}),
            ],
            drafts: [("other#tab".to_owned(), "earlier".to_owned())].into(),
            ..State::default()
        }
    }

    fn typed(s: &mut State, bot: &str, tab: Option<&str>, session: u32) {
        reply(s, "notice-1", Scope::new(session, bot, tab), None, "yes");
    }

    /// The open conversation, its draft and the selection are as they were.
    fn untouched(s: &State) -> bool {
        s.selected.as_deref() == Some("open")
            && s.thread.is_none()
            && s.composer.text == "half a thought"
    }

    #[test]
    fn a_notification_reply_is_one_request_to_the_conversation_it_names() {
        let mut s = away();
        let scope = Scope::new(1, "other", Some("tab"));
        reply(&mut s, "notice-1", scope, Some("ask-1".into()), "yes");
        // The system may report the same reply again while the first is on its way.
        typed(&mut s, "other", Some("tab"), 1);
        assert_eq!(s.actions.len(), 1);
        let Some(Action::Send {
            origin: SendOrigin::Widget,
            session: 1,
            bot,
            thread,
            key,
            sent,
            ..
        }) = s.actions.pop()
        else {
            panic!("missing request")
        };
        assert_eq!((bot.as_str(), thread.as_deref()), ("other", Some("tab")));
        assert_eq!((key.as_str(), sent.as_str()), ("quick-notice-1", "yes"));
        assert_eq!(question(&s, &key).as_deref(), Some("ask-1"));
        assert!(accepted(&mut s, &key, Some("task".into())));
        assert!(untouched(&s) && s.error.is_none());
        assert_eq!(s.drafts["other#tab"], "earlier");
        typed(&mut s, "other", None, 1);
        assert_eq!(question(&s, "quick-notice-1"), None);
        reply(&mut s, "notice-2", Scope::new(1, "other", None), None, " ");
        assert_eq!(s.actions.len(), 1);
    }

    #[test]
    fn notification_words_that_were_not_sent_join_their_own_draft() {
        type Case = (&'static str, fn(&mut State));
        let cases: [Case; 6] = [
            ("another session", |s| typed(s, "other", Some("tab"), 2)),
            ("not connected", |s| {
                s.ready = false;
                typed(s, "other", Some("tab"), 1);
            }),
            ("refused", |s| {
                typed(s, "other", Some("tab"), 1);
                failed(s, "quick-notice-1", "refused");
                // A late second failure adds nothing.
                failed(s, "quick-notice-1", "refused");
            }),
            ("the session ends", |s| {
                typed(s, "other", Some("tab"), 1);
                reset(s);
            }),
            ("a new session", |s| {
                typed(s, "other", Some("tab"), 1);
                s.backend_session = Some(2);
                poll(s, &mut rune::Tx::default());
            }),
            ("a closed tab", |s| {
                s.drafts.insert("other".into(), "earlier".into());
                typed(s, "other", Some("tab"), 1);
                failed(s, "quick-notice-1", "找不到这段对话");
            }),
        ];
        for (case, run) in cases {
            let mut s = away();
            run(&mut s);
            let key = if case == "a closed tab" {
                "other"
            } else {
                "other#tab"
            };
            assert_eq!(s.drafts[key], "earlier\n\nyes", "{case}");
            assert!(s.quick_actions.is_empty() && untouched(&s), "{case}");
            assert!(s.error.as_deref().unwrap().contains("Other"), "{case}");
        }
        // The open conversation's draft is the composer itself.
        let mut s = away();
        typed(&mut s, "open", None, 2);
        assert_eq!(s.composer.text, "half a thought\n\nyes");
        // Without the Bot there is no draft to find the words in, so the message carries them.
        let mut s = away();
        for (bot, session) in [("gone", 1), ("", 0)] {
            typed(&mut s, bot, None, session);
            assert!(s.actions.is_empty() && untouched(&s));
            assert!(s.error.take().unwrap().contains("yes"));
        }
        assert_eq!(s.drafts.len(), 1);
    }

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

    #[test]
    fn unsent_notification_target_maps_shared_thread_to_valid_main_tab() {
        let shared = crate::composition::Conversation::new(
            "team-bot",
            Some(crate::composition::SHARED_CHAT_THREAD),
        );
        let target = unsent_target(&shared);
        assert_eq!(target.bot, "team-bot");
        assert_eq!(target.tab.as_deref(), Some(""));
        assert!(
            target.is_valid(),
            "shared main thread failure alert must have a valid notification target"
        );

        let named = crate::composition::Conversation::new("team-bot", Some("tab-1"));
        let named_target = unsent_target(&named);
        assert_eq!(named_target.tab.as_deref(), Some("tab-1"));
        assert!(named_target.is_valid());

        let main = crate::composition::Conversation::new("team-bot", None);
        let main_target = unsent_target(&main);
        assert_eq!(main_target.tab.as_deref(), Some(""));
        assert!(main_target.is_valid());
    }
}
