//! A drag targets the conversation visible when it began. On a phone the pane
//! replaces chat, so name the main Bot explicitly before allowing a drop.
use super::{island_dock as dock, *};
use crate::mail_operations::{MailRef, Scope};
use rune::{Curve, Drag, Easing, Transition, Tx};

#[derive(Clone)]
pub(crate) enum Item {
    Letter(MailRef, Scope),
    File {
        path: String,
        name: String,
        folder: bool,
    },
    Card {
        island: String,
        name: String,
        quote: String,
        card: crate::composition::WidgetCard,
    },
}

impl Item {
    pub(crate) fn included_in(&self, s: &State, scope: &crate::model::AttachmentScope) -> bool {
        match self {
            Self::Letter(letter, source_scope) => {
                s.mail.ui_for(&source_scope.island).is_some_and(|ui| {
                    ui.recent_exports.iter().any(|(source, account, file)| {
                        source == letter
                            && account == &source_scope.address
                            && s.attachments_for(&scope.key)
                                .iter()
                                .any(|entry| entry["id"] == *file)
                    })
                })
            }
            Self::Card {
                card, name, quote, ..
            } => {
                let conv =
                    crate::composition::Conversation::new(&scope.bot, scope.thread.as_deref());
                s.composition
                    .reply(&conv)
                    .is_some_and(|q| q.includes(card, quote, name))
            }
            Self::File { .. } => false,
        }
    }

    pub(super) fn included(&self, s: &State) -> bool {
        s.attachment_scope()
            .is_some_and(|scope| self.included_in(s, &scope))
    }

    pub(super) fn available(&self, s: &State) -> bool {
        match self {
            Self::Letter(letter, source) => {
                s.mail.folder_scope(&source.island, &source.folder).as_ref() == Some(source)
                    && letter.island == source.island
                    && letter.folder == source.folder
                    && s.backend_session.or(s.fixture.then_some(0)) == Some(source.session)
                    && !s.mail.busy_for(&source.island)
                    && !s
                        .mail
                        .ui_for(&source.island)
                        .is_some_and(|ui| ui.transfer_needs_retry)
            }
            Self::File { .. } => s.space.session.is_some() && s.space.session == s.backend_session,
            Self::Card {
                island,
                quote,
                card,
                ..
            } => {
                !crate::composition::trim_js(quote).is_empty()
                    && widget::island(s, island)
                        .or_else(|| s.replies.pin(island))
                        .is_some_and(|item| {
                            !connector_widget::read_only(item)
                                && connector_widget::kind(item).unwrap_or("widget") == card.kind
                        })
            }
        }
    }

    pub(crate) fn add_to(self, s: &mut State, scope: &crate::model::AttachmentScope) {
        if !s.ready || !self.available(s) || self.included_in(s, scope) {
            return;
        }
        match self {
            Self::Letter(reference, _) => {
                let previous = s.mail.current.clone();
                s.mail.activate(Some(reference.island.clone()));
                mail::to_scope(s, scope, reference);
                s.mail.activate(previous);
            }
            Self::File { path, name, folder } => {
                space::to_scope(s, scope.clone(), &path, &name, folder)
            }
            Self::Card {
                name, quote, card, ..
            } => {
                let conv =
                    crate::composition::Conversation::new(&scope.bot, scope.thread.as_deref());
                widget::stage_card_for(s, conv, &name, &quote, Some(card));
            }
        }
    }

    pub(crate) fn add(self, s: &mut State) {
        let Some(scope) = s.attachment_scope() else {
            return;
        };
        self.add_to(s, &scope);
    }
}

pub(crate) struct Carry {
    from: [f32; 2],
    point: [f32; 2],
    session: Option<u32>,
    view: u64,
    bot: String,
    item: Item,
}

fn target(s: &State) -> Option<&Value> {
    s.bots.iter().find(|bot| {
        bot["deleted"] != true
            && bot["hidden"] != true
            && bot["id"].as_str().is_some_and(|id| !id.is_empty())
            && match &s.selected {
                Some(id) => bot["id"] == *id,
                None => bot["main"] == true,
            }
    })
}

impl Carry {
    fn valid(&self, s: &State) -> bool {
        self.session == s.backend_session
            && self.view == s.chat_view
            && s.ready
            && !super::conversation::archived(s)
            && target(s).is_some_and(|bot| {
                bot["id"] == self.bot && !super::conversation::is_legacy_room(bot)
            })
            && self.item.available(s)
            && !self.item.included(s)
            && (matches!(self.item, Item::Card { .. })
                || s.selected.is_none()
                || (s.attachments_ready()
                    && s.selected_attachments().len() + s.pending_uploads().len()
                        < crate::attachments::MAX_DRAFT_FILES))
    }
}

// The workbench is zoomed inside the safe area. A row's old frame can move as
// the list scrolls or the mobile tab bar gives way to the drop target.
fn canvas_point([x, y]: [f32; 2], [top, _, _, left]: [f32; 4], zoom: f32) -> [f32; 2] {
    [(x - left) / zoom, (y - top) / zoom]
}

pub(super) fn pointer(s: &State, drag: &Drag) -> [f32; 2] {
    canvas_point(
        drag.window_point(),
        s.hooks.mobile().insets(),
        crate::theme::zoom(s),
    )
}

/// A rect that was read in the window, as one in the workbench.
pub(super) fn canvas_rect(s: &State, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let zoom = crate::theme::zoom(s);
    let [x, y] = canvas_point([x, y], s.hooks.mobile().insets(), zoom);
    [x, y, w / zoom, h / zoom]
}

pub(super) struct Located {
    pub workbench: Option<[f32; 2]>,
    pub chip: [f32; 2],
    pub owner: String,
}

pub(super) fn locate(s: &State, drag: &Drag, tx: &Tx) -> Located {
    if let Some(wb) = dock::workbench_point(s, drag, tx) {
        Located {
            workbench: Some(wb),
            chip: wb,
            owner: "main".to_owned(),
        }
    } else {
        Located {
            workbench: None,
            chip: pointer(s, drag),
            owner: tx.window_key().unwrap_or("main").to_owned(),
        }
    }
}

const OUTSIDE_WORKBENCH: [f32; 2] = [-10_000.0, -10_000.0];

pub(super) fn track(
    s: &mut State,
    point: [f32; 2],
    drag: &Drag,
    tx: &Tx,
    item: impl FnOnce(&State) -> Option<Item>,
) {
    track_cross(s, Some(point), drag, tx, item);
}

pub(super) fn track_cross(
    s: &mut State,
    workbench: Option<[f32; 2]>,
    drag: &Drag,
    tx: &Tx,
    item: impl FnOnce(&State) -> Option<Item>,
) {
    s.island_dock.companions.track(drag, tx);
    let next = workbench.unwrap_or(OUTSIDE_WORKBENCH);
    if let Some(carry) = &mut s.chat_carry {
        if carry.from == OUTSIDE_WORKBENCH
            && let Some(p) = workbench
        {
            carry.from = p;
        }
        carry.point = next;
    } else if let Some(bot) = target(s)
        .and_then(|bot| bot["id"].as_str())
        .or_else(|| s.island_dock.companions.live().then_some(""))
        && let Some(item) = item(s)
    {
        let zoom = crate::theme::zoom(s);
        let from = workbench.map_or(OUTSIDE_WORKBENCH, |point| {
            [point[0] - drag.dx / zoom, point[1] - drag.dy / zoom]
        });
        s.chat_carry = Some(Carry {
            from,
            point: next,
            session: s.backend_session,
            view: s.chat_view,
            bot: bot.to_owned(),
            item,
        });
    }
}

pub(super) fn over(s: &State) -> bool {
    s.chat_carry
        .as_ref()
        .is_some_and(|carry| carry.valid(s) && dock::over_drop_target(s, carry.point))
}

/// Preserve the mailbox/file transfer paths. On compact layouts selecting a
/// Bot first starts a draft read. Only that conversation may resume this drop.
pub(super) fn finish(
    s: &mut State,
    point: Option<[f32; 2]>,
    drag: &Drag,
    cancelled: bool,
    tx: &mut Tx,
) -> bool {
    s.island_dock.companions.over = None;
    let Some(carry) = s.chat_carry.take() else {
        return false;
    };
    if cancelled || drag.cancelled() {
        return false;
    }
    if let Some(id) = s.island_dock.companions.hit(drag, tx) {
        // A drop on the face takes precedence over the chat beneath it, including
        // when the source window is detached and there is no workbench point.
        if carry.session == s.backend_session && carry.item.available(s) {
            dock::companions::drop_item(s, &id, carry.item, tx);
        }
        return true;
    }
    let hit = point.is_some_and(|p| dock::over_drop_target(s, p)) && carry.valid(s);
    if !s.motion.reduced_motion() && hit == dock::over_drop_target(s, carry.point) {
        tx.animated();
        tx.motion_curve(Curve::tween(0.16, Easing::EASE_OUT));
    } else {
        tx.instant();
    }
    if !hit {
        return false;
    }
    if s.selected.is_none() {
        s.select_bot(carry.bot.clone());
    }
    if s.selected.as_ref() != Some(&carry.bot) {
        return false;
    }
    if matches!(carry.item, Item::Card { .. }) || s.attachments_ready() {
        carry.item.add(s);
    } else if let Some(scope) = s.attachment_scope() {
        s.pending_drop = Some((scope, carry.item));
    }
    true
}

/// Rune retains the outgoing chip for the flight. No timer or extra draft
/// item is needed while a file or letter is being read.
pub(super) fn preview(s: &State, chip: El) -> El {
    let Some(carry) = &s.chat_carry else {
        return chip.transition(Transition::scale(0.8));
    };
    if s.motion.reduced_motion() {
        return chip.transition(Transition::none());
    }
    let hit = over(s);
    let [x, y] = carry.point;
    let [dx, dy] = if hit && dock::narrow(s) {
        let [left, top, width, height] = dock::phone_drop_rect(s);
        [left + width * 0.5 - x, top + height * 0.5 - y + 26.0]
    } else if hit && let Some(composer) = s.motion.anchor("composer") {
        let [left, top, ..] = canvas_rect(s, composer);
        [left + 12.0 - x, top - 12.0 - y]
    } else {
        [carry.from[0] - x, carry.from[1] - y]
    };
    chip.transition(Transition::asymmetric(
        Transition::none(),
        Transition::offset(dx, dy)
            .combined(Transition::opacity())
            .fade_last(0.65),
    ))
    .transition_motion(
        rune::Anim::INSTANT,
        Curve::tween(if hit { 0.155 } else { 0.195 }, Easing::EASE_OUT),
    )
}

pub(super) fn phone_target(s: &State, k: &Kit) -> Option<El> {
    if !dock::narrow(s) || s.selected.is_some() || !s.chat_carry.as_ref()?.valid(s) {
        return None;
    }
    let bot = target(s)?;
    let [x, y, w, h] = dock::phone_drop_rect(s);
    let active = over(s);
    let ink = if active {
        k.c.text_accent
    } else {
        k.c.text_base
    };
    Some(
        crate::theme::raise(
            k,
            row()
                .key("chat-drop-target")
                .size(w, h)
                .px(14.0)
                .gap(10.0)
                .center_y()
                .radius(crate::theme::radius::XL)
                .fill(crate::theme::raised_fill(k))
                .border(
                    if active { 2.0 } else { 1.0 },
                    crate::theme::accent_line(
                        k,
                        k.c.text_accent.alpha(if active { 1.0 } else { 0.4 }),
                    ),
                )
                .child(crate::art::avatar_in::<State>(s, bot, 30.0, k.dark))
                .child(
                    text(bot["name"].as_str().unwrap_or_default().to_owned())
                        .font(font(k, 14.0, 600.0))
                        .color(ink)
                        .grow(1.0)
                        .min_w(0.0)
                        .max_lines(1)
                        .truncate_fade(),
                )
                .child(
                    text(tr("松开添加到对话"))
                        .font(font(k, 12.0, 500.0))
                        .color(ink)
                        .max_w((w * 0.49).max(0.0))
                        .max_lines(1)
                        .truncate_fade(),
                ),
        )
        .absolute(x, y)
        .raise(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime, TouchPhase::*};

    #[test]
    fn the_phone_target_uses_the_safe_origin_once_before_page_zoom() {
        assert_eq!(
            canvas_point([221.0, 1058.0], [48.0, 0.0, 32.0, 21.0], 1.25),
            [160.0, 808.0]
        );
        assert_eq!(canvas_point([195.0, 808.0], [0.0; 4], 1.0), [195.0, 808.0]);
    }

    fn phone(prepare: fn(&mut State)) -> Runtime<State> {
        let mut s = State::default();
        prepare(&mut s);
        s.deselect_bot();
        let mut rt = Runtime::new(s, crate::view::view, (390.0, 844.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn slide(rt: &mut Runtime<State>, key: &str) -> (f32, f32) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.touch(1, Started, x, y, 0.0);
        rt.touch(1, Moved, x + 26.0, y + 2.0, 0.05);
        rt.frame(0.0);
        let to = rt
            .find("chat-drop-target")
            .unwrap_or_else(|| panic!("{key} did not start a carry"));
        rt.touch(1, Moved, to.0, to.1, 0.20);
        rt.frame(0.0);
        assert!(over(&rt.state));
        to
    }

    #[test]
    fn a_touch_drop_names_one_bot_and_stages_a_letter_a_file_or_a_quote() {
        for (prepare, key) in [
            (
                crate::fixtures::mail_inbox as fn(&mut State),
                "mail-message-0",
            ),
            (
                |s| crate::fixtures::space(s, "mine"),
                "space-item-mine/合同.docx",
            ),
            (
                |s| {
                    crate::fixtures::widgets(s);
                    dock::fixture_show(s, "fixture-widget");
                },
                "widget-row-r.0.0.0",
            ),
        ] {
            let mut rt = phone(prepare);
            let (x, y) = slide(&mut rt, key);
            let [left, top, w, h] = rt.presented("chat-drop-target").unwrap().0;
            assert!(left >= 0.0 && left + w <= 390.0 && top + h <= 844.0);
            rt.touch(1, Ended, x, y, 0.25);
            rt.frame(0.0);
            assert_eq!(rt.state.selected.as_deref(), Some("fixture-main"));
            assert!(rt.find("chat-drop-target").is_none());
            assert!(rt.state.chat_carry.is_none());
            if key.starts_with("mail") {
                assert_eq!(
                    rt.state.mail.transfer_retry.as_ref().unwrap().reference.id,
                    "0"
                );
            } else if key.starts_with("space") {
                assert!(rt.state.attachment_busy());
            } else {
                assert!(rt.state.selected_references().reply.is_some());
            }
        }
    }

    #[test]
    fn a_scroll_a_cancel_and_an_outside_release_never_open_chat() {
        for action in ["scroll", "cancel", "outside", "session", "missing"] {
            let mut rt = phone(crate::fixtures::mail_inbox);
            let key = "mail-message-0";
            if action == "scroll" {
                let (x, y) = rt.find(key).unwrap();
                rt.touch(1, Started, x, y, 0.0);
                rt.touch(1, Moved, x + 1.0, y - 80.0, 0.06);
                rt.frame(0.0);
                assert!(rt.find("chat-drop-target").is_none());
                rt.touch(1, Ended, x, y - 80.0, 0.25);
            } else {
                let (x, y) = slide(&mut rt, key);
                match action {
                    "cancel" => rt.touch(1, Cancelled, x, y, 0.25),
                    "outside" => rt.touch(1, Ended, x, y - 120.0, 0.25),
                    _ => {
                        if action == "session" {
                            rt.state.backend_session = Some(9);
                        } else {
                            rt.state.bots.remove(0);
                        }
                        rt.touch(1, Ended, x, y, 0.25)
                    }
                };
            }
            rt.frame(0.0);
            assert!(rt.state.selected.is_none(), "{action}");
            assert!(rt.state.mail.transfer_retry.is_none(), "{action}");
            assert!(rt.state.chat_carry.is_none(), "{action}");
            assert!(rt.find("mail-drag-chip").is_none(), "{action}");
        }
    }
}
