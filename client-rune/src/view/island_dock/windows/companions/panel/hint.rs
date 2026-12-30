//! A passive speech bubble. It can invite an action, but opening it never
//! reads pixels, navigates, changes focus, marks a message read or sends it.
use super::*;

const LEAVE: Duration = Duration::from_millis(460);
const STAY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Reason {
    Compose,
    Waiting,
    Reply { cursor: u64, failed: bool },
}

pub(super) struct Hint {
    reason: Reason,
    over: bool,
    until: Option<Instant>,
}

impl Hint {
    pub(super) fn reminder(&self) -> bool {
        !matches!(self.reason, Reason::Compose)
    }

    pub(super) fn size(&self, s: &State, b: &Value) -> (f32, f32) {
        let (label, _) = self.details(b);
        let kit = theme::with_system_unscaled(s, s.dark);
        let width = rune::text::measure(&label, &[], font(&kit, 13.0, 500.0), None)
            .0
            .ceil();
        // Padding, leading icon and trailing action stay fixed at either end.
        ((width + 86.0).clamp(138.0, 292.0), 48.0)
    }

    fn details(&self, b: &Value) -> (String, &'static rune::Icon) {
        let name = b.str_nonempty("name").unwrap_or("Bot");
        match self.reason {
            Reason::Compose => (
                t("给 {0} 发消息", &[name]),
                &crate::view::panels::icons::PENCIL,
            ),
            Reason::Waiting => (
                tr("需要你看一下"),
                &crate::view::panels::icons::SHIELD_CHECK,
            ),
            Reason::Reply { failed: true, .. } => (tr("这次没完成"), &icons::CIRCLE_ALERT),
            Reason::Reply { .. } => (tr("我回复了"), &icons::CHECK),
        }
    }

    pub(super) fn valid(&self, s: &State, id: &str) -> bool {
        let Some(b) = bot(s, id) else { return false };
        match self.reason {
            Reason::Compose => true,
            Reason::Waiting => face::status(s, b) == face::Status::Waiting,
            Reason::Reply { cursor, .. } => b["unread"] == true && b["unread_cursor"] == cursor,
        }
    }

    fn contact(&mut self, face: bool, tx: &mut Tx) {
        self.until = if face || self.over {
            None
        } else {
            tx.wake_after(LEAVE);
            Some(Instant::now() + LEAVE)
        };
    }

    pub(super) fn expired(&self, tx: &mut Tx) -> bool {
        let Some(until) = self.until else {
            return false;
        };
        let Some(delay) = until.checked_duration_since(Instant::now()) else {
            return true;
        };
        tx.wake_after(delay);
        false
    }
}

pub(crate) fn hover(s: &mut State, inside: bool, tx: &mut Tx) {
    let Some(id) = s
        .island_dock
        .companions
        .key(tx.window_key())
        .map(str::to_owned)
    else {
        return;
    };
    if let Some(p) = &mut s.island_dock.companions.panel
        && p.id == id
        && let Page::Hint(h) = &mut p.page
    {
        h.contact(inside, tx);
    } else if inside && !tx.pressing() {
        present(s, &id, false, tx);
    }
}

pub(crate) fn announce(s: &mut State, id: &str, tx: &mut Tx) -> bool {
    present(s, id, true, tx)
}

fn present(s: &mut State, id: &str, automatic: bool, tx: &mut Tx) -> bool {
    let desk = &s.island_dock.companions;
    if desk.capture.is_some()
        || desk.drag.is_some()
        || desk.over.is_some()
        || s.island_dock.carry.is_some()
        || tx.pressing()
        || desk.panel.as_ref().is_some_and(
            |p| !matches!(&p.page, Page::Hint(h) if !h.over && (!automatic || p.id == id)),
        )
    {
        return false;
    }
    let Some(b) = bot(s, id) else { return false };
    let reason = if face::status(s, b) == face::Status::Waiting {
        Reason::Waiting
    } else if automatic {
        Reason::Reply {
            cursor: b["unread_cursor"].as_u64().unwrap_or(0),
            failed: b["unread_failed"] == true,
        }
    } else {
        Reason::Compose
    };
    let until = (automatic && !desk.faces[id].hovered).then(|| {
        tx.wake_after(STAY);
        Instant::now() + STAY
    });
    open(
        s,
        id,
        Page::Hint(Hint {
            reason,
            over: false,
            until,
        }),
        tx,
    );
    true
}

fn respond(s: &mut State, tx: &mut Tx) {
    let Some(p) = current(s, tx) else { return };
    let Page::Hint(h) = &p.page else { return };
    let id = p.id.clone();
    match h.reason {
        Reason::Compose => {
            ask(s, &id, tx);
        }
        Reason::Waiting => review(s, &id, tx),
        Reason::Reply { .. } => {
            let tab = bot(s, &id)
                .and_then(|b| b["unread_tab"].as_str())
                .map(str::to_owned);
            close(s, tx);
            crate::desktop::go_to(s, crate::desktop::notifications::Target { bot: id, tab });
            crate::desktop::return_to_window();
        }
    }
}

pub(super) fn body(b: &Value, h: &Hint, k: &Kit) -> El {
    let (label, icon) = h.details(b);
    let ink = if matches!(h.reason, Reason::Reply { failed: true, .. }) {
        k.c.danger.fg
    } else {
        k.c.text_accent
    };
    let button = list_row::pressable(k, false)
        .key("desktop-hint-action")
        .label(label.clone())
        .min_w(0.0)
        .grow(1.0)
        .min_h(36.0)
        .child(rune::icon(icon, 16.0).color(ink))
        .child(
            text(label)
                .min_w(0.0)
                .grow(1.0)
                .truncate()
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base),
        )
        .on_press(respond);
    let mut body = row().w_full().h_full().px(6.0).center_y().child(button);
    if !h.reminder() {
        let id = b["id"].as_str().unwrap_or_default().to_owned();
        body = body.child(icon_key_tx(
            "desktop-hint-open",
            tr("打开对话"),
            &icons::MAXIMIZE2,
            28.0,
            k,
            Look::default(),
            move |s, _| full(s, &id),
        ));
    } else {
        body = body.child(icon_key_tx(
            "desktop-hint-close",
            tr("关闭"),
            &icons::X,
            28.0,
            k,
            Look::default(),
            close,
        ));
    }
    body.on_hover_change(|s: &mut State, inside, tx| {
        let desk = &mut s.island_dock.companions;
        if let Some(p) = &mut desk.panel
            && Some(p.window.0.key()) == tx.window_key()
            && let Page::Hint(h) = &mut p.page
        {
            h.over = inside;
            h.contact(desk.faces.get(&p.id).is_some_and(|f| f.hovered), tx);
        }
    })
    .on_secondary_press(|s: &mut State, _, tx| {
        if let Some(id) = current(s, tx).map(|p| p.id.clone()) {
            menu(s, &id, tx);
        }
    })
}
