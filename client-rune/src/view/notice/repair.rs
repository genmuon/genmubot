//! A short-lived route back to the exact failed turn. Never carry the
//! message or its credentials in the settings page.
use super::*;
use crate::composition::{Scope, models};
use crate::model::{Action, JsonExt};
use crate::view::{panels, stage};
use rune::{col, el};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view) enum Page {
    Provider,
    Connector,
    Access,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Provider {
        computer: Option<String>,
        source: String,
    },
    Connector {
        team: bool,
        app: Option<&'static str>,
    },
    Access,
}

impl Target {
    fn page(&self) -> Page {
        match self {
            Self::Provider { .. } => Page::Provider,
            Self::Connector { .. } => Page::Connector,
            Self::Access => Page::Access,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Return {
    scope: Scope,
    task: String,
    target: Target,
}

pub(crate) fn capture(s: &State, task: &str, target: Target) -> Option<Return> {
    if task.is_empty() || task == "toast" {
        return None;
    }
    let back = Return {
        scope: s.composition_scope()?,
        task: task.into(),
        target,
    };
    back.index(s)?;
    Some(back)
}

pub(in crate::view) fn clear(s: &mut State, page: Page) {
    if s.repair.as_ref().is_some_and(|r| r.target.page() == page) {
        s.repair = None
    }
}

fn provider_ready(s: &State, bot: &Value, selected: &Value, source: &str) -> bool {
    if !manages_providers(s)
        || !crate::view::bot_details::can_manage_chat(bot)
        || source.is_empty()
        || panels::providers::opened(s) != source
        || super::source(selected) != Some(source)
    {
        return false;
    }
    let vendor = selected.str_nonempty("vendor").is_some();
    if panels::providers::repair_pending(s, source, vendor) {
        return false;
    }
    let data = s.providers_data();
    if vendor {
        data.list("vendors").iter().any(|v| {
            v["id"] == source
                && v["enabled"] != false
                && (v["has_key"] == true || models::is_key_optional_vendor(v))
                && v["stale"] != true
                && v.str_nonempty("error").is_none()
                && models::vendor_has_visible_models(v)
        })
    } else {
        data.list("providers").iter().any(|p| {
            p["id"] == source
                && p["installed"] == true
                && p["enabled"] == true
                && p["signed_in"] == true
                && p["login_unconfirmed"] != true
                && p.str_nonempty("unavailable_reason").is_none()
                && p.str_nonempty("error").is_none()
        })
    }
}

impl Return {
    fn index(&self, s: &State) -> Option<usize> {
        if s.composition_scope().as_ref() != Some(&self.scope) {
            return None;
        }
        s.messages
            .iter()
            .rposition(|m| m["task_id"] == self.task && m["failed"] == true)
    }

    fn retryable(&self, s: &State, i: usize) -> bool {
        let turn = &s.messages[i];
        if !s.ready
            || s.busy
            || s.running
            || s.handoff_in_flight.is_some()
            || !crate::view::timeline::retryable(s, turn)
            || s.is_room_selected()
            || s.messages[i + 1..].iter().any(|m| m["role"] == "user")
            || s.retry_sources
                .get(&self.task)
                .is_none_or(|snapshot| snapshot.scope != self.scope)
        {
            return false;
        }
        let Some(bot) = s
            .bots
            .iter()
            .find(|b| b["id"] == self.scope.conversation.bot && b["deleted"] != true)
        else {
            return false;
        };
        let run = &turn["run"];
        let Some((model, selected)) = panels::extras::portrait_model(s, bot) else {
            return false;
        };
        let node = bot.str_nonempty("computer").filter(|id| *id != "server");
        if run
            .str_nonempty("execution_node")
            .is_some_and(|v| v != node.unwrap_or("server"))
            || run
                .str_nonempty("model")
                .is_some_and(|v| model.str_nonempty("model") != Some(v))
            || super::source(run).is_some_and(|v| super::source(selected) != Some(v))
        {
            return false;
        }
        match &self.target {
            Target::Provider { computer, source } => {
                node == computer.as_deref()
                    && s.providers_computer == *computer
                    && provider_ready(s, bot, selected, source)
            }
            Target::Connector {
                team,
                app: Some(id),
            } => panels::connections::reconnected(s, *team, id),
            // Changing permissions, moving a Bot or connecting a different app
            // is not evidence that the operation can run on this device.
            _ => false,
        }
    }
    fn finish(&self, s: &mut State, tx: &mut rune::Tx, retry: bool) {
        if s.repair.as_ref() != Some(self) {
            return;
        }
        let Some(i) = self.index(s) else { return };
        if retry && !self.retryable(s, i) {
            return;
        }
        s.repair = None;
        if s.panel.is_some() {
            panels::close(s);
        }
        if s.stage.open.is_some() {
            stage::close(s);
        }
        tx.blur();
        let key = s.message_key_at(i).into_owned();
        if let Some(id) = crate::model::message_entry_id(&s.messages[i]) {
            s.flash_search_card(i, id, None, tx);
        }
        tx.scroll_center_in_instant("chat-scroll", key);
        if retry {
            s.dispatch(Action::Retry(self.task.clone()));
        }
    }
}

pub(in crate::view) fn with_bar(s: &State, k: &Kit, page: Page, content: El) -> El {
    match bar(s, k, page) {
        Some(bar) => col()
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(bar)
            .child(content),
        None => content,
    }
}
pub(in crate::view) fn bar(s: &State, k: &Kit, page: Page) -> Option<El> {
    let back = s.repair.as_ref().filter(|r| r.target.page() == page)?;
    let i = back.index(s)?;
    let retry = back.retryable(s, i).then(|| {
        let r = back.clone();
        crate::view::link_capsule(k, "repair-retry", &tr("重试"), k.c.text_accent, None)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| r.finish(s, tx, true))
    });
    let r = back.clone();
    let leave =
        crate::view::link_capsule(k, "repair-return", &tr("返回对话"), k.c.text_accent, None)
            .disabled(s.busy)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| r.finish(s, tx, false));
    let bot = s
        .bots
        .iter()
        .find(|b| b["id"] == back.scope.conversation.bot)?;
    let name = bot.str_nonempty("name").unwrap_or("Bot");
    Some(
        crate::theme::card(k)
            .key("repair-turn")
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(6.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(6.0)
                    .child(
                        text(name)
                            .font(font(k, 13.0, 600.0))
                            .color(k.c.text_base)
                            .max_lines(1)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    )
                    .child(el().grow(1.0))
                    .child(leave)
                    .children(retry),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn failed() -> State {
        let mut s = State {
            fixture: true,
            ready: true,
            backend_session: Some(11),
            selected: Some("bot".into()),
            thread: Some("work".into()),
            panel: Some("providers".into()),
            providers_computer: Some("desk".into()),
            bots: vec![
                json!({"id":"bot","name":"Assistant","computer":"desk","provider":"codex","model":"a"}),
            ],
            messages: vec![
                json!({"role":"user","task_id":"turn","task_status":"failed","text":"original"}),
                json!({"role":"assistant","task_id":"turn","failed":true,"retryable":true,"run":{"execution_node":"desk","provider":"codex","model":"a"}}),
            ],
            composer: rune::TextEdit::new("another draft"),
            ..State::default()
        };
        s.edits
            .insert("providers-open".into(), rune::TextEdit::new("codex"));
        let snapshot = crate::composition::SendSnapshot::capture(
            s.composition_scope().unwrap(),
            "original",
            &[],
            Default::default(),
            Default::default(),
        )
        .unwrap();
        s.retry_sources.insert("turn".into(), snapshot);
        s.repair = capture(
            &s,
            "turn",
            Target::Provider {
                computer: Some("desk".into()),
                source: "codex".into(),
            },
        );
        s
    }
    #[test]
    fn repair_only_retries_the_original_failed_turn_on_explicit_press() {
        let mut s = failed();
        let tx = &mut rune::Tx::default();
        let back = s.repair.clone().unwrap();
        back.finish(&mut s, tx, true);
        assert!(s.actions.is_empty());
        let data =
            json!({"providers":[{"id":"codex","enabled":true,"installed":true,"signed_in":true}]});
        s.panel_cache.insert("/providers".into(), data.clone());
        assert!(!back.retryable(&s, 1));
        s.panel_cache.insert(s.providers_page(), data);
        assert!(back.retryable(&s, 1));
        s.threads = vec![json!({"id":"work","model":{"model":"different"}})];
        assert!(!back.retryable(&s, 1));
        s.threads.clear();
        assert!(s.actions.is_empty());
        s.bots[0]["computer"] = json!("elsewhere");
        assert!(!back.retryable(&s, 1));
        s.bots[0]["computer"] = json!("desk");
        s.bots[0]["provider"] = json!("claude");
        assert!(!back.retryable(&s, 1));
        s.bots[0]["provider"] = json!("codex");
        back.finish(&mut s, tx, true);
        back.finish(&mut s, tx, true);
        assert_eq!(s.composer.text, "another draft");
        assert!(s.panel.is_none() && s.repair.is_none());
        assert!(
            matches!(s.actions.as_slice(),[Action::RetrySnapshot(snapshot)] if snapshot.retry_of.as_deref()==Some("turn") && snapshot.original_text=="original")
        );
    }
    #[test]
    fn a_turn_somebody_else_asked_for_is_not_sent_again_from_here() {
        let mut s = failed();
        s.panel = None;
        s.boot["team"] = json!({"me":"alice"});
        s.boot["connectors"] = json!([
            {"id":"github","name":"GitHub","auth":"github","status":"connected","fields":[]}
        ]);
        s.messages[0]["author"] = json!({"user":"alice","name":"Alice"});
        let app = Target::Connector {
            team: false,
            app: Some("github"),
        };
        let back = capture(&s, "turn", app).unwrap();
        panels::connections::reconnect(&mut s, false, Some("github"));
        assert!(back.retryable(&s, 1));
        s.messages[0]["author"] = json!({"user":"brian","name":"Brian"});
        assert!(!back.retryable(&s, 1));
    }

    #[test]
    fn a_reconnected_app_offers_to_retry_the_failed_turn() {
        let mut s = failed();
        s.panel = None;
        s.boot["connectors"] = json!([
            {"id":"github","name":"GitHub","auth":"github","status":"disconnected","fields":[]}
        ]);
        let app = Target::Connector {
            team: false,
            app: Some("github"),
        };
        let back = capture(&s, "turn", app).unwrap();
        panels::connections::reconnect(&mut s, false, Some("github"));
        s.repair = Some(back.clone());
        assert!(!back.retryable(&s, 1));
        s.boot["connectors"][0]["status"] = "connected".into();
        assert!(back.retryable(&s, 1));
        s.actions.clear();
        back.finish(&mut s, &mut rune::Tx::default(), true);
        assert!(s.stage.open.is_none() && s.repair.is_none());
        assert!(matches!(
            s.actions.as_slice(),
            [Action::RetrySnapshot(snapshot)] if snapshot.retry_of.as_deref() == Some("turn")
        ));
    }
    #[test]
    fn repair_return_does_not_replay_and_stale_routes_are_inert() {
        let mut s = failed();
        let tx = &mut rune::Tx::default();
        let back = s.repair.clone().unwrap();
        s.backend_session = Some(12);
        back.finish(&mut s, tx, false);
        assert!(s.panel.is_some());
        s.backend_session = Some(11);
        back.finish(&mut s, tx, false);
        assert!(s.panel.is_none());
        assert!(s.actions.iter().all(|a| !a.is_mutation()));
        assert_eq!(s.composer.text, "another draft");
        assert_eq!(s.thread.as_deref(), Some("work"));
    }
}
