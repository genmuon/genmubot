//! An opt-in walk through the existing decision cards. The list stores no
//! answer or approval payload. Only the source card can make a decision.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    id: String,
    hash: String,
    home: String,
    thread: Option<String>,
}

impl Item {
    fn matches(&self, a: &Value) -> bool {
        a["id"] == self.id
            && a["payload_hash"] == self.hash
            && waiting_home(a) == self.home
            && a.str_nonempty("thread") == self.thread.as_deref()
    }
    fn shown(&self, s: &State) -> bool {
        s.selected.as_deref() == Some(&self.home)
            && s.thread.as_deref() == s.normalize_bot_thread(&self.home, self.thread.as_deref())
    }
}

#[derive(Debug)]
pub(crate) struct Review {
    session: u32,
    rooms: bool,
    items: Vec<Item>,
    done: usize,
    landing: bool,
    open: bool,
}

fn eligible(s: &State, a: &Value, rooms: bool) -> bool {
    action_pending(a)
        && a.str_nonempty("payload_hash").is_some()
        && !approval_outside_chat(s, a)
        && s.bots.iter().any(|bot| {
            bot["id"] == waiting_home(a)
                && bot["hidden"] != true
                && bot["deleted"] != true
                && if rooms {
                    listed_room(bot)
                } else {
                    !bot["members"].is_array()
                }
        })
}

pub(crate) fn start(s: &mut State, tx: &mut rune::Tx, rooms: bool) {
    if !s.ready || s.busy || s.waiting_retry.is_some() {
        return;
    }
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return;
    };
    let mut seen = std::collections::HashSet::new();
    let items: Vec<_> = s
        .waiting
        .iter()
        .filter(|a| eligible(s, a, rooms))
        .filter_map(|a| {
            let id = a.str_nonempty("id")?;
            if !seen.insert(id) {
                return None;
            }
            Some(Item {
                id: id.into(),
                hash: a.str_nonempty("payload_hash")?.into(),
                home: waiting_home(a).into(),
                thread: a.str_nonempty("thread").map(str::to_owned),
            })
        })
        .collect();
    if items.len() < 2 {
        return;
    }
    s.waiting_batch_confirm = None;
    s.review_done_until = None;
    reveal_from(s, if rooms { COLLAB } else { BOT });
    show(
        s,
        tx,
        Review {
            session,
            rooms,
            items,
            done: 0,
            landing: true,
            open: false,
        },
    );
}

fn show(s: &mut State, tx: &mut rune::Tx, mut review: Review) {
    if s.backend_session.or(s.fixture.then_some(0)) != Some(review.session) {
        return;
    }
    review.items.retain(|item| {
        s.waiting
            .iter()
            .any(|a| item.matches(a) && eligible(s, a, review.rooms))
    });
    let Some(item) = review.items.first() else {
        return;
    };
    tx.blur();
    if !item.shown(s) {
        s.select_bot_and_thread(&item.home, item.thread.as_deref());
    }
    s.composer.focused = false;
    if review.rooms {
        crate::view::coordination::open_records(s);
    }
    review.open = false;
    review.landing = true;
    s.review = Some(review);
    land(s, tx);
}

pub(crate) fn land(s: &mut State, tx: &mut rune::Tx) {
    let Some(review) = s.review.as_ref().filter(|r| r.landing) else {
        return;
    };
    let current = &review.items[0];
    if !current.shown(s) {
        return;
    }
    let Some(i) = s.messages.iter().position(|m| {
        m["action"]["id"] == current.id && m["action"]["payload_hash"] == current.hash
    }) else {
        return;
    };
    s.review.as_mut().unwrap().landing = false;
    let key = s.message_key_at(i).into_owned();
    if let Some(id) = crate::model::message_entry_id(&s.messages[i]) {
        s.flash_search_card(i, id, None, tx);
    }
    tx.scroll_center_in_instant("chat-scroll", key);
}

pub(crate) fn reconcile(s: &mut State) {
    if s.review_done_until.is_some() {
        let rooms = s.is_room_selected();
        if s.waiting.iter().any(|a| eligible(s, a, rooms)) {
            s.review_done_until = None;
        }
    }
    let Some(mut review) = s.review.take() else {
        return;
    };
    let active = review.items[0].clone();
    review.items.retain(|item| {
        s.waiting
            .iter()
            .any(|a| item.matches(a) && eligible(s, a, review.rooms))
    });
    // A different device can settle or replace the active request. A list
    // refresh alone never moves the reader into another conversation.
    if review.items.first() == Some(&active) && active.shown(s) {
        s.review = Some(review)
    }
}

pub(crate) fn decision(action: &Action) -> Option<(&str, &str)> {
    match action {
        Action::Approve {
            id, payload_hash, ..
        }
        | Action::ApproveEdited {
            id, payload_hash, ..
        }
        | Action::ApproveAlways {
            id, payload_hash, ..
        }
        | Action::ApproveSshImport {
            id, payload_hash, ..
        }
        | Action::Answer {
            id, payload_hash, ..
        } => Some((id, payload_hash)),
        _ => None,
    }
}

pub(crate) fn deciding(s: &State, action: &Action) -> bool {
    let Some(r) = &s.review else { return false };
    let item = &r.items[0];
    item.shown(s) && decision(action) == Some((&item.id, &item.hash))
}

pub(crate) fn ack(
    s: &mut State,
    tx: &mut rune::Tx,
    session: u32,
    id: &str,
    hash: &str,
    receipt: &Value,
) -> bool {
    let Some(r) = s.review.as_ref() else {
        return false;
    };
    let item = &r.items[0];
    if r.session != session
        || s.backend_session.or(s.fixture.then_some(0)) != Some(session)
        || !item.shown(s)
        || item.id != id
        || item.hash != hash
        || receipt["id"] != id
        || !matches!(
            receipt["status"].as_str(),
            Some("approved" | "executed" | "answered" | "rejected")
        )
    {
        return false;
    }
    let mut review = s.review.take().unwrap();
    let done = review.items.remove(0);
    review.done += 1;
    s.waiting.retain(|a| !done.matches(a));
    if review.items.is_empty() {
        if !s.waiting.iter().any(|a| eligible(s, a, review.rooms)) {
            let duration = std::time::Duration::from_secs(3);
            s.review_done_until = Some(std::time::Instant::now() + duration);
            tx.wake_after(duration);
        }
        tx.blur();
    } else if s.panel.is_none() {
        show(s, tx, review);
    }
    true
}

fn choose(s: &mut State, tx: &mut rune::Tx, index: usize) {
    if !s.ready || s.busy || s.waiting_retry.is_some() {
        return;
    }
    let Some(mut r) = s.review.take() else { return };
    if index >= r.items.len() || !r.items[0].shown(s) {
        return;
    }
    let item = &r.items[0];
    s.edits.remove(&crate::view::timeline::skip_question_key(
        &item.id, &item.hash,
    ));
    r.items.rotate_left(index);
    show(s, tx, r);
}

pub(super) fn start_key(s: &State, k: &Kit, rooms: bool) -> Option<El> {
    if s.review.is_some()
        || s.waiting
            .iter()
            .filter(|a| eligible(s, a, rooms))
            .nth(1)
            .is_none()
    {
        return None;
    }
    Some(
        link_capsule(
            k,
            if rooms {
                "review-rooms"
            } else {
                "review-start"
            },
            &tr("连续处理"),
            k.c.text_accent,
            None,
        )
        .disabled(s.busy || !s.ready || s.waiting_retry.is_some())
        .on_press(move |s: &mut State, tx: &mut rune::Tx| start(s, tx, rooms)),
    )
}

pub(in crate::view) fn bar(s: &State, k: &Kit) -> Option<El> {
    if s.review_done_until
        .is_some_and(|until| until > std::time::Instant::now())
    {
        return Some(
            super::super::notice::success(k, tr("已全部处理"))
                .key("review-done")
                .self_center(),
        );
    }
    let r = s.review.as_ref()?;
    if !r.items[0].shown(s) {
        return None;
    }
    let title = format!(
        "{}  {}/{}",
        tr("需要你"),
        r.done + 1,
        r.items.len() + r.done
    );
    let disabled = !s.ready || s.busy || s.waiting_retry.is_some();
    let count = r.items.len();
    let first = if count > 1 {
        quiet_disclosure(k, "review-queue", title, r.open).on_press(|s: &mut State| {
            if let Some(r) = &mut s.review {
                r.open = !r.open
            }
        })
    } else {
        muted(title, k).px(6.0)
    };
    let header = row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(6.0)
        .child(first)
        .child(el().grow(1.0))
        .children((count > 1).then(|| {
            link_capsule(k, "review-later", &tr("稍后处理"), k.c.text_accent, None)
                .disabled(disabled)
                .on_press(|s: &mut State, tx: &mut rune::Tx| choose(s, tx, 1))
        }))
        .child(icon_button(
            "review-close",
            tr("退出连续处理"),
            &icons::X,
            28.0,
            k,
            |s| {
                if let Some(r) = s.review.take() {
                    let item = &r.items[0];
                    s.edits.remove(&crate::view::timeline::skip_question_key(
                        &item.id, &item.hash,
                    ));
                }
            },
        ));
    let mut card = crate::theme::card(k)
        .min_w(0.0)
        .w_full()
        .px(8.0)
        .py(4.0)
        .child(header);
    if r.open && count > 1 {
        let rows = r
            .items
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(index, item)| {
                let a = s.waiting.iter().find(|a| item.matches(a))?;
                let bot = s.bots.iter().find(|b| b["id"] == item.home)?;
                let name = bot["name"].as_str().unwrap_or("Bot");
                let summary = tray_action_summary(s, a);
                let id = item.id.clone();
                Some(list_row::boxed(
                    k,
                    row()
                        .key(format!("review-jump-{id}"))
                        .w_full()
                        .min_h(36.0)
                        .px(6.0)
                        .gap(8.0)
                        .center_y()
                        .focusable(true)
                        .role("button")
                        .label(format!("{name} {summary}"))
                        .disabled(disabled)
                        .child(copy(name, k).max_lines(1).truncate().shrink())
                        .child(
                            muted(summary, k)
                                .min_w(0.0)
                                .grow(1.0)
                                .max_lines(1)
                                .truncate(),
                        )
                        .child(rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(k.c.icon_base))
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            if s.review
                                .as_ref()
                                .and_then(|r| r.items.get(index))
                                .is_some_and(|item| item.id == id)
                            {
                                choose(s, tx, index)
                            }
                        }),
                ))
            })
            .collect();
        card = card.child(crate::theme::hairline(k)).child(
            col()
                .key("review-items")
                .max_h(160.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(divided(k, rows)),
        );
    }
    Some(card)
}

pub(in crate::view) fn includes(s: &State, id: &str, hash: &str) -> bool {
    // A conversation can show several cards at once. Picking an option on
    // any queued card is reversible. Only the active receipt advances the queue.
    s.review.as_ref().is_some_and(|r| {
        r.items
            .iter()
            .any(|item| item.id == id && item.hash == hash && item.shown(s))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn state() -> State {
        let mut s = State {
            ready: true,
            fixture: true,
            backend_session: Some(7),
            selected: Some("a".into()),
            bots: vec![
                json!({"id":"a","name":"Finances"}),
                json!({"id":"b","name":"Mail"}),
            ],
            waiting: vec![
                json!({"id":"q","bot_id":"a","status":"pending","connector":"question","payload_hash":"first"}),
                json!({"id":"r","bot_id":"b","status":"pending","thread":"new","connector":"gmail","payload_hash":"second"}),
                json!({"id":"x","bot_id":"b","can_decide":false,"payload_hash":"none"}),
                json!({"id":"expired","bot_id":"a","expires_at":1,"payload_hash":"old"}),
                json!({"id":"gone","bot_id":"c","payload_hash":"none"}),
            ],
            ..State::default()
        };
        s.composer = rune::TextEdit::new("my draft");
        s
    }
    #[test]
    fn review_defers_without_sending_and_requires_each_exact_receipt() {
        let mut s = state();
        let tx = &mut rune::Tx::default();
        start(&mut s, tx, false);
        assert_eq!(s.review.as_ref().unwrap().items.len(), 2);
        choose(&mut s, tx, 1);
        assert_eq!(s.selected.as_deref(), Some("b"));
        assert_eq!(s.thread.as_deref(), Some("new"));
        assert_eq!(s.review.as_ref().unwrap().done, 0);
        let action = Action::Approve {
            bot: "b".into(),
            id: "r".into(),
            payload_hash: "second".into(),
            allow: false,
        };
        assert!(deciding(&s, &action));
        for (session, id, hash, status) in [
            (6, "r", "second", "executed"),
            (7, "q", "first", "answered"),
            (7, "r", "changed", "rejected"),
            (7, "r", "second", "failed"),
            (7, "r", "second", "pending"),
        ] {
            assert!(!ack(
                &mut s,
                tx,
                session,
                id,
                hash,
                &json!({"id":id,"status":status})
            ));
        }
        assert!(ack(
            &mut s,
            tx,
            7,
            "r",
            "second",
            &json!({"id":"r","status":"rejected"})
        ));
        assert_eq!(s.selected.as_deref(), Some("a"));
        assert_eq!(s.composer.text, "my draft");
        assert_eq!(s.review.as_ref().unwrap().done, 1);
        assert!(!deciding(&s, &action));
        assert!(ack(
            &mut s,
            tx,
            7,
            "q",
            "first",
            &json!({"id":"q","status":"answered"})
        ));
        assert!(s.review.is_none());
        assert!(s.review_done_until.is_some());
        assert!(s.notice.is_none());
        s.review_done_until = Some(std::time::Instant::now());
        assert!(bar(&s, &crate::theme::kit(false)).is_none());
        assert!(!s.actions.iter().any(Action::is_mutation));
    }
    #[test]
    fn review_done_new_request() {
        let mut s = state();
        let k = crate::theme::kit(false);
        let new_request = s.waiting.remove(0);
        s.bots[1]["members"] = json!(["a"]);
        s.review_done_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(30));
        reconcile(&mut s);
        assert!(bar(&s, &k).is_some());
        s.waiting.push(new_request);
        reconcile(&mut s);
        assert!(bar(&s, &k).is_none());
    }

    #[test]
    fn a_previous_account_cannot_finish_a_review() {
        let mut s = state();
        let tx = &mut rune::Tx::default();
        start(&mut s, tx, false);
        s.backend_session = Some(8);
        assert!(!ack(
            &mut s,
            tx,
            7,
            "q",
            "first",
            &json!({"id":"q","status":"answered"})
        ));
        assert_eq!(s.selected.as_deref(), Some("a"));
        assert!(s.waiting.iter().any(|item| item["id"] == "q"));
        assert!(s.actions.iter().all(|a| !a.is_mutation()));
    }

    #[test]
    fn review_never_follows_a_changed_request_or_manual_navigation() {
        let mut s = state();
        let tx = &mut rune::Tx::default();
        start(&mut s, tx, false);
        s.waiting[0]["payload_hash"] = json!("replaced");
        reconcile(&mut s);
        assert!(s.review.is_none());
        start(&mut s, tx, false);
        assert!(s.review.is_some());
        s.select_thread(Some("elsewhere".into()));
        assert!(s.review.is_none());
        s.waiting[1]["expires_at"] = json!(1);
        start(&mut s, tx, false);
        assert!(s.review.is_none());
        assert!(!s.actions.iter().any(Action::is_mutation));
    }
}
