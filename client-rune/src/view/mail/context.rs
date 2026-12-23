//! Each rendered pane captures its mailbox before any input callback runs.
use super::*;
use std::{collections::HashMap, ops::Deref};

#[derive(Clone)]
struct Owner {
    island: Option<String>,
    settings: bool,
}

impl Owner {
    fn bind(&self, state: &mut State) {
        if state.mail.current != self.island {
            state.mail.cancel_assistant();
        }
        state.mail.activate(self.island.clone());
        state.mail.ui.settings_page = self.settings;
    }
}

pub(super) struct View<'a> {
    state: &'a State,
    owner: Owner,
    pub mail: MailView<'a>,
    pub docked: bool,
}

pub(super) struct MailView<'a> {
    ui: &'a MailUi,
    pub current: Option<String>,
    pub busy: bool,
    pub draft_leaving: bool,
    pub session: Option<u32>,
    pub boxes: &'a HashMap<String, Mailbox>,
    pub drafts: &'a HashMap<String, Compose>,
}

impl Deref for View<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.state
    }
}

impl Deref for MailView<'_> {
    type Target = MailUi;
    fn deref(&self) -> &MailUi {
        self.ui
    }
}

impl MailView<'_> {
    pub fn mailbox(&self) -> Option<&Mailbox> {
        self.current.as_ref().and_then(|id| self.boxes.get(id))
    }
    pub fn compose(&self) -> Option<&Compose> {
        self.current.as_ref().and_then(|id| self.drafts.get(id))
    }
    pub fn scope(&self) -> Option<Scope> {
        let b = self.mailbox()?;
        Some(Scope {
            session: self.session?,
            island: self.current.clone()?,
            address: b.status.as_ref().and_then(|status| status.address.clone()),
            folder: b.folder.clone(),
            revision: b.revision,
        })
    }
    pub fn can_reconcile_transfer(&self, target: &ChatTarget) -> bool {
        self.scope().is_some_and(|scope| {
            self.transfer_retry
                .as_ref()
                .is_some_and(|transfer| transfer.matches(&scope, target))
        })
    }
}

impl<'a> View<'a> {
    pub fn new(state: &'a State, id: Option<String>, settings: bool, fallback: &'a MailUi) -> Self {
        let ui = match id.as_deref() {
            Some(id) => state.mail.ui_for(id).unwrap_or(fallback),
            None => &state.mail.ui,
        };
        let busy = if settings {
            state.mail.busy
        } else {
            id.as_deref().is_some_and(|id| state.mail.busy_for(id))
        };
        Self {
            state,
            docked: false,
            owner: Owner {
                island: id.clone(),
                settings,
            },
            mail: MailView {
                ui,
                draft_leaving: id.as_deref().is_some_and(|id| state.mail.draft_leaving(id)),
                current: id,
                busy,
                session: state.mail.session,
                boxes: &state.mail.boxes,
                drafts: &state.mail.drafts,
            },
        }
    }
    pub fn action(&self, f: impl Fn(&mut State) + 'static) -> impl Fn(&mut State) + 'static {
        let owner = self.owner.clone();
        move |state| {
            owner.bind(state);
            f(state);
        }
    }
    pub fn edit<F>(
        &self,
        f: F,
    ) -> impl for<'s> Fn(&'s mut State) -> &'s mut rune::TextEdit + 'static
    where
        F: for<'s> Fn(&'s mut State) -> &'s mut rune::TextEdit + 'static,
    {
        let owner = self.owner.clone();
        move |state| {
            owner.bind(state);
            f(state)
        }
    }
    pub fn tx(
        &self,
        f: impl Fn(&mut State, &mut rune::Tx) + 'static,
    ) -> impl Fn(&mut State, &mut rune::Tx) + 'static {
        let owner = self.owner.clone();
        move |state, tx| {
            owner.bind(state);
            f(state, tx);
        }
    }
    pub fn layout(
        &self,
        f: impl Fn(&mut State, [f32; 4], &mut rune::Tx) + 'static,
    ) -> impl Fn(&mut State, [f32; 4], &mut rune::Tx) + 'static {
        let owner = self.owner.clone();
        move |state, rect, tx| {
            let previous = state.mail.current.clone();
            state.mail.activate(owner.island.clone());
            f(state, rect, tx);
            state.mail.activate(previous);
        }
    }
    /// Hover is not a choice of mailbox: it reaches this pane's own state and leaves the
    /// active one as it was.
    pub fn hover(
        &self,
        f: impl Fn(&mut State, bool) + 'static,
    ) -> impl Fn(&mut State, bool, &mut rune::Tx) + 'static {
        let owner = self.owner.clone();
        move |state, inside, _| {
            let previous = state.mail.current.clone();
            state.mail.activate(owner.island.clone());
            f(state, inside);
            state.mail.activate(previous);
        }
    }
    pub fn secondary(
        &self,
        f: impl Fn(&mut State, rune::PointerPress, &mut rune::Tx) + 'static,
    ) -> impl Fn(&mut State, rune::PointerPress, &mut rune::Tx) + 'static {
        let owner = self.owner.clone();
        move |state, press, tx| {
            owner.bind(state);
            f(state, press, tx);
        }
    }
    pub fn drag(
        &self,
        f: impl Fn(&mut State, &mut rune::Drag, &mut rune::Tx) + 'static,
    ) -> impl Fn(&mut State, &mut rune::Drag, &mut rune::Tx) + 'static {
        let owner = self.owner.clone();
        move |state, drag, tx| {
            owner.bind(state);
            f(state, drag, tx);
        }
    }
}
