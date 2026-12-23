//! A mail card's letter: its mailbox reuses the content manager with its own host. (Widgets themselves are native; see view/widget.rs.)
use super::{Api, Manager, State, Tx, WindowHandle};
use crate::view::island_dock;
use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};

thread_local! {
    static SLOTS: RefCell<HashMap<String, Manager>> = RefCell::new(HashMap::new());
}

pub(super) fn new_window() {
    SLOTS.with(|slots| {
        slots.borrow_mut().retain(|_, slot| {
            slot.window = None;
            slot.rect = None;
            slot.close_page()
        });
    });
}

pub(super) fn reset() {
    SLOTS.with(|slots| {
        for slot in slots.borrow_mut().values_mut() {
            slot.dispose();
        }
    });
}

#[cfg(test)]
pub(super) fn has_slot(id: &str) -> bool {
    SLOTS.with(|slots| slots.borrow().contains_key(id))
}

pub(super) fn has_active() -> bool {
    SLOTS.with(|slots| {
        slots.borrow().values().any(|slot| {
            slot.active.is_some()
                || slot.worker.is_some()
                || slot.waiting.is_some()
                || slot.look_dirty
        })
    })
}

pub(crate) fn place(id: &str, rect: [f32; 4], dark: bool, font_size: f32, covered: bool) -> bool {
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        let slot = slots.entry(id.into()).or_default();
        slot.covered = covered;
        slot.update_rect(rect, dark, font_size);
        slot.active.is_none() || slot.look_dirty
    })
}

pub(super) fn poll(
    state: &mut State,
    tx: &mut Tx,
    window: Option<WindowHandle>,
    api: Option<Api>,
) -> bool {
    let requests = island_dock::requests(state);
    let window_on_screen = window
        .as_ref()
        .is_some_and(crate::desktop::window_on_screen);
    let window_hidden = !window
        .as_ref()
        .is_some_and(crate::desktop::window_not_minimized);
    let window_occluded = !window_on_screen && !window_hidden;
    let covered = !window_on_screen || crate::view::content::mail_covered(state);
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        for slot in slots.values_mut() {
            if slot.active.is_some()
                && (!state.ready || slot.api.is_some() && !slot.same_owner(api.as_ref()))
            {
                slot.dispose();
            }
        }
        slots.retain(|id, slot| requests.iter().any(|(shown, _)| shown == id) || slot.close_page());
        state.island_dock.feedback.retain(|id, _| {
            slots.contains_key(id) && requests.iter().any(|(shown, _)| shown == id)
        });
        if !state.ready {
            for slot in slots.values_mut().filter(|slot| slot.active.is_some()) {
                slot.dispose();
            }
            return false;
        }
        if requests.is_empty()
            || window
                .as_ref()
                .is_none_or(|win| win.with_raw_handle(|_| ()).is_err())
        {
            if !slots.is_empty() || (!requests.is_empty() && window.is_some()) {
                tx.wake_after(Duration::from_millis(100));
            }
            return false;
        }
        let mut next_wake: Option<Duration> = None;
        let now = Instant::now();
        let mut changed = false;
        for (id, request) in requests {
            let slot = slots.entry(id.clone()).or_default();
            slot.window = window.clone();
            slot.api = api.clone();
            let mut feedback = state.island_dock.feedback.remove(&id).unwrap_or_default();
            slot.window_hidden = window_hidden;
            slot.window_occluded = window_occluded;
            slot.covered = covered;
            changed |= slot.poll_request(state, request.clone(), &mut feedback);
            if slot.covered {
                changed |= feedback.mail_selection.take().is_some();
                feedback.mail_context = None;
            }
            if let Some((at, text)) = feedback.mail_context.take()
                && feedback.link.is_none()
            {
                menu(tx, state.backend_session, id.clone(), request, at, text);
            }
            if feedback.link.is_some() {
                slot.covered = true;
                let _ = slot.place_active();
            }
            if let Some(wait) = slot.idle_wake(now) {
                next_wake = Some(next_wake.map_or(wait, |prev| prev.min(wait)));
            }
            state.island_dock.feedback.insert(id, feedback);
        }
        if let Some(wait) = next_wake {
            tx.wake_after(wait);
        }
        changed
    })
}

fn menu(
    tx: &mut Tx,
    session: Option<u32>,
    id: String,
    request: super::Request,
    at: [f32; 2],
    text: Option<String>,
) {
    let copy = rune::PopupItem::new("copy", crate::theme::tr("复制")).enabled(text.is_some());
    tx.popup_menu(
        rune::PopupMenu::new().item(copy),
        rune::PopupAnchor::Point(at[0], at[1]),
        move |state: &mut State, picked, tx: &mut Tx| {
            if picked == Some("copy")
                && state.backend_session == session
                && island_dock::requests(state)
                    .iter()
                    .any(|(shown, current)| shown == &id && current == &request)
                && let Some(text) = text.clone()
            {
                tx.copy(text);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::Ordering;

    #[test]
    fn mail_confirmation_retires_the_inline_native_slot() {
        use crate::mail_operations::{Confirmation, Letter, MailStatus, Mailbox};
        new_window();
        let mut state = State {
            ready: true,
            islands: vec![json!({"id":"mail-1","kind":"mail","name":"Inbox"})],
            ..State::default()
        };
        state.mail.session = Some(7);
        state.mail.activate(Some("mail-1".into()));
        state.mail.boxes.insert(
            "mail-1".into(),
            Mailbox {
                status: Some(MailStatus {
                    address: Some("owner@example.invalid".into()),
                    ..Default::default()
                }),
                letter: Some(Letter {
                    id: "1".into(),
                    html: true,
                    ..Default::default()
                }),
                ..Mailbox::default()
            },
        );
        state.island_dock.layout.columns = vec![vec!["mail-1".into()]];
        place("mail-1", [10.0, 60.0, 300.0, 180.0], false, 14.0, false);
        let generation = SLOTS.with(|slots| {
            slots
                .borrow_mut()
                .get_mut("mail-1")
                .unwrap()
                .worker()
                .unwrap()
                .generation
                .clone()
        });
        let scope = state.mail.scope().unwrap();
        state.mail.confirmation = Some(Confirmation::Logout(scope));
        poll(&mut state, &mut Tx::default(), None, None);
        assert_eq!(generation.load(Ordering::Acquire), 1);
        assert!(SLOTS.with(|slots| slots.borrow().is_empty()));
        new_window();
    }

    #[test]
    fn place_signals_poll_needed_until_surface_is_active_and_poll_wakes_for_pending_window() {
        use crate::mail_operations::{Letter, MailStatus, Mailbox};
        new_window();
        assert!(place(
            "mail-1",
            [10.0, 60.0, 300.0, 180.0],
            false,
            14.0,
            false
        ));

        new_window();
        let mut state = State {
            ready: true,
            panel: Some(crate::view::mail::CARD.into()),
            islands: vec![json!({"id":"mail-1","kind":"mail","name":"Inbox"})],
            ..State::default()
        };
        state.mail.session = Some(7);
        state.backend_session = Some(7);
        state.mail.activate(Some("mail-1".into()));
        state.mail.card = Some("mail-1".into());
        state.mail.boxes.insert(
            "mail-1".into(),
            Mailbox {
                status: Some(MailStatus {
                    address: Some("owner@example.invalid".into()),
                    ..Default::default()
                }),
                letter: Some(Letter {
                    id: "1".into(),
                    html: true,
                    ..Default::default()
                }),
                ..Mailbox::default()
            },
        );
        state.island_dock.layout.columns = vec![vec!["mail-1".into()]];
        // Even before `place` runs, a pending HTML mail request with an incoming window
        // must schedule a follow-up wake instead of silently dropping the tick.
        let mut tx = Tx::default();
        poll(&mut state, &mut tx, Some(WindowHandle::new("card-1")), None);
        assert!(!tx.wakes.is_empty());
        new_window();
    }
}
