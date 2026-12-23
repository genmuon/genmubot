//! An icon button: one glyph on a round key.
use rune::{El, Icon, row};
use rune_kit::Kit;

use crate::model::State;

/// The key's variant and whether it can be used now.
#[derive(Clone, Copy, Default)]
pub struct Look {
    inline: bool,
    disabled: bool,
    accent: bool,
    on: bool,
}

impl Look {
    /// An icon inside a field or a selection that already supplies its own surface.
    pub(in crate::view) fn inline() -> Self {
        Self {
            inline: true,
            ..Self::default()
        }
    }

    /// A page's own action (add, upload): the theme colour on its glyph at rest too.
    pub fn accent() -> Self {
        Self {
            accent: true,
            ..Self::default()
        }
    }
    /// A switch that is on, or a key whose panel is open: the disc takes the theme's tint.
    pub fn on() -> Self {
        Self {
            on: true,
            ..Self::default()
        }
    }
    pub fn disabled(mut self, off: bool) -> Self {
        self.disabled = off;
        self
    }
}

/// A round key in its ring ([`crate::theme::coin`]) whose glyph takes the tint under the pointer.
/// Pressed, it gives a point on each side. Disabled: faded, with no hover and no press.
pub fn icon_key(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut State) + 'static,
) -> El {
    icon_key_tx(key, label, glyph, size, k, look, move |s, _| action(s))
}

/// The same header key for actions that need the originating window.
pub(super) fn icon_key_tx(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let key = key.into();
    let anchor_key = key.clone();
    let label = label.into();
    let name = label.clone();
    icon_key_in_tx(key, label, glyph, size, k, look, action, |base| {
        say_name(base, name).on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.motion.record_anchor(&anchor_key, rect);
            tx.live_only();
        })
    })
}

/// How long a rested finger's answer stays up.
const NAME_SECONDS: f64 = 1.6;

/// A long press on a phone (a right-click on a desktop) says what a key without words is: its
/// name in a bubble at the finger, which the controller's poll takes away after [`NAME_SECONDS`]. A phone has no hover for `.help`.
pub(super) fn say_name(e: El, name: String) -> El {
    e.on_secondary_press(move |s: &mut State, at, tx| {
        let wait = std::time::Duration::from_secs_f64(NAME_SECONDS);
        s.key_name = Some((
            name.clone(),
            [at.x, at.y],
            std::time::Instant::now() + wait,
            tx.window_key()
                .filter(|key| *key != "main")
                .map(str::to_owned),
        ));
        tx.wake_after(wait);
    })
}

/// The bubble [`say_name`] asked for, above the finger and inside the window.
pub(super) fn name_layer(s: &State, k: &Kit, window: [f32; 2], key: Option<&str>) -> Option<El> {
    let (name, at, _, owner) = s.key_name.as_ref()?;
    if owner.as_deref() != key {
        return None;
    }
    let words = rune::text(name.clone())
        .font(crate::theme::font(k, 12.0, 500.0))
        .color(k.c.text_base);
    // Known limit: the width is a guess from the letter count (CJK about 12pt, Latin about 7);
    // measure the text if a long name ever sits wrong at the window's edge.
    let wide = name
        .chars()
        .map(|c| if c.is_ascii() { 7.0 } else { 12.5 })
        .sum::<f32>()
        + 16.0;
    let zoom = crate::theme::zoom(s);
    let at = [at[0] / zoom, at[1] / zoom];
    let x = (at[0] - wide / 2.0).clamp(8.0, (window[0] - wide - 8.0).max(8.0));
    let y = if at[1] > 72.0 {
        at[1] - 56.0
    } else {
        at[1] + 28.0
    };
    Some(
        super::parts::tooltip(k, words)
            .key("key-name")
            .role("tooltip")
            .pin(Some(x), Some(y), None, None),
    )
}

/// The same key for any state, such as the screen edge's usage card; `hook` dresses its base.
#[allow(clippy::too_many_arguments)]
pub(crate) fn icon_key_in<S: 'static>(
    key: impl rune::memo::IntoMemoKey,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut S) + 'static,
    hook: impl FnOnce(El) -> El,
) -> El {
    icon_key_in_tx(
        key,
        label,
        glyph,
        size,
        k,
        look,
        move |s, _| action(s),
        hook,
    )
}

/// Leaves the keyboard where it is when this key is pressed, so a half-typed message goes on.
/// On a phone the press still folds the on-screen keyboard.
pub(crate) fn keeps_typing(key: El, phone: bool) -> El {
    if phone {
        return key;
    }
    // A key that is switched off takes a press only as `hit`. Without it the second press of a
    // double-click lands on nothing, and that takes the focus away.
    key.hit().preserve_focus_on_press(true)
}

#[allow(clippy::too_many_arguments)]
fn icon_key_in_tx<S: 'static>(
    key: impl rune::memo::IntoMemoKey,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut S, &mut rune::Tx) + 'static,
    hook: impl FnOnce(El) -> El,
) -> El {
    let ink = if look.accent || look.on {
        k.c.text_accent
    } else {
        k.c.icon_base
    };
    let over = if look.disabled {
        ink
    } else {
        super::icons::action_hover_ink(k, ink)
    };
    // Inside a field or a selection the glyph has the surface it needs.
    let face = if look.inline {
        let xs = size <= 24.0;
        let px = if xs { 13.0 } else { 15.0 };
        super::icons::hover_glyph(glyph, px, if xs { 2.2 } else { 2.0 }, [ink, over], false)
    } else if look.on {
        super::icons::coin_lit(k, glyph, size)
    } else {
        super::icons::coin_in(k, glyph, size, [ink, over], false)
    };
    let corner = crate::theme::radius::PILL;
    let base = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!look.disabled)
        .disabled(look.disabled)
        .size(size, size)
        .radius(corner)
        .center()
        // A key in a draggable header keeps the arrow, not the header's grab hand.
        .cursor(rune::Cursor::Default);
    let base = hook(keeps_typing(base, super::quota::PHONE)).child(face);
    if look.disabled {
        return base.opacity(0.45);
    }
    crate::theme::focus_ring(
        k,
        base.hover_group()
            .press_scale((size - 2.0) / size)
            .press_motion(
                crate::view::motion::PRESS,
                crate::view::motion::CONTROL_SPRING,
            ),
        corner,
    )
    .on_press(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    fn keys(s: &State, _: &mut Cx<State>) -> El {
        let k = crate::theme::with_system(s, false);
        let key = |name: &'static str, glyph: &'static Icon, off: bool| {
            icon_key(
                name,
                name,
                glyph,
                28.0,
                &k,
                Look::default().disabled(off),
                move |s| s.status = name.into(),
            )
        };
        row()
            .child(key("off", &super::super::icons::X, true))
            .child(key("on", &super::super::icons::X, false))
            .child(key("duotone", &super::super::icons::CHART_COLUMN, false))
    }

    fn press(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    fn drawn_ink(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        let [x, y, w, h] = rt.presented(key).unwrap().0;
        rt.instances
            .iter()
            .filter(|instance| {
                let [left, top, width, height] = instance.rect;
                instance.params[1] == rune::render::KIND_GLYPH
                    && (x..x + w).contains(&(left + width * 0.5))
                    && (y..y + h).contains(&(top + height * 0.5))
            })
            .max_by(|a, b| a.fill[3].total_cmp(&b.fill[3]))
            .unwrap_or_else(|| panic!("missing glyph for {key}"))
            .fill
    }

    fn move_to(rt: &mut Runtime<State>, point: (f32, f32)) {
        rt.pointer_move(point.0, point.1);
        // Advance the hover fade in both directions before reading the painted glyph.
        for _ in 0..8 {
            rt.frame(0.05);
        }
    }

    #[test]
    fn a_rested_finger_reads_a_keys_name_without_pressing_it() {
        fn named(s: &State, cx: &mut Cx<State>) -> El {
            let k = crate::theme::with_system(s, false);
            rune::el()
                .w_full()
                .h_full()
                .child(keys(s, cx))
                .children(name_layer(s, &k, [400.0, 300.0], None))
        }
        let mut rt = Runtime::new(
            State::default(),
            named,
            (400.0, 300.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("key-name").is_none());
        let (x, y) = rt.find("on").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.0);
        assert!(
            rt.find("key-name").is_some(),
            "the name shows at the finger"
        );
        assert_eq!(rt.state.key_name.as_ref().unwrap().0, "on");
        assert_ne!(rt.state.status, "on", "reading a name presses nothing");
    }

    #[test]
    fn a_key_that_is_on_is_painted_apart_from_one_that_is_off() {
        fn key(s: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::with_system(s, false);
            let look = match s.status.as_str() {
                "on" => Look::on(),
                "accent" => Look::accent(),
                _ => Look::default(),
            };
            icon_key(
                "key",
                "key",
                &super::super::icons::PLUS,
                28.0,
                &k,
                look,
                |_| {},
            )
        }
        let paint = |look: &str, dark: bool| {
            let state = State {
                dark,
                status: look.into(),
                ..Default::default()
            };
            let mut rt = Runtime::new(state, key, (60.0, 60.0), Env::new(false, 1.0));
            rt.frame(0.0);
            format!("{:?}", rt.instances)
        };
        for dark in [false, true] {
            assert_ne!(paint("on", dark), paint("off", dark));
            assert_ne!(paint("on", dark), paint("accent", dark));
        }
    }

    #[test]
    fn enabled_icon_keys_tint_the_drawn_glyph_while_hovered() {
        for mode in ["flow", "clay"] {
            let state = State {
                glass_mode: mode.into(),
                ..State::default()
            };
            let mut rt = Runtime::new(state, keys, (200.0, 80.0), Env::new(false, 1.0));
            move_to(&mut rt, (192.0, 72.0));
            let k = crate::theme::with_system(&rt.state, false);
            let rest = k.c.icon_base;
            let over = super::super::icons::action_hover_ink(&k, rest);
            assert_ne!(rest, over);
            for key in ["on", "duotone", "off"] {
                let before = drawn_ink(&rt, key);
                let point = rt.find(key).unwrap();
                move_to(&mut rt, point);
                let hovered = drawn_ink(&rt, key);
                if key == "off" {
                    assert_eq!(hovered, before);
                } else {
                    assert_ne!(hovered, before, "{mode}: {key}");
                    assert!(
                        [over.premul(1.0), over.premul_srgb(1.0)]
                            .into_iter()
                            .any(|expected| hovered
                                .iter()
                                .zip(expected)
                                .all(|(a, b)| (a - b).abs() < 0.002)),
                        "{mode}: {key} drew {hovered:?}, expected {over:?}"
                    );
                }
                move_to(&mut rt, (192.0, 72.0));
                assert_eq!(drawn_ink(&rt, key), before, "{mode}: {key}");
            }
        }
    }

    #[test]
    fn a_press_leaves_the_field_being_typed_in_focused_except_on_a_phone() {
        fn view(s: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::with_system(s, false);
            let key = |name: &'static str, phone| {
                let key = row().key(name).size(40.0, 40.0).focusable(true);
                keeps_typing(key, phone).on_press(move |s: &mut State| s.status = name.into())
            };
            row()
                .child(key("computer", false))
                .child(key("phone", true))
                .child(
                    rune::text_input(&s.composer, crate::theme::font(&k, 13.0, 400.0))
                        .key("field")
                        .size(80.0, 40.0)
                        .on_edit(|s: &mut State| &mut s.composer),
                )
        }
        for (name, kept) in [("computer", true), ("phone", false)] {
            let mut rt = Runtime::new(State::default(), view, (200.0, 80.0), Env::new(false, 1.0));
            rt.frame(0.0);
            press(&mut rt, "field");
            assert!(rt.state.composer.focused);
            press(&mut rt, name);
            assert_eq!(rt.state.status, name);
            assert_eq!(rt.state.composer.focused, kept, "{name}");
        }
    }

    #[test]
    fn a_disabled_icon_key_takes_no_press_and_no_focus() {
        let mut rt = Runtime::new(State::default(), keys, (200.0, 80.0), Env::new(false, 1.0));
        rt.frame(0.0);
        press(&mut rt, "off");
        assert_ne!(rt.state.status, "off");
        rt.key(rune::KeyEvent {
            key: rune::Key::Tab,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        let focused = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_eq!(focused.as_deref(), Some("on"));
        press(&mut rt, "on");
        assert_eq!(rt.state.status, "on");
    }

    #[test]
    fn round_icon_key_uses_pill_radius_on_base_hover_and_focus_ring() {
        fn view(s: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::with_system(s, false);
            row().padding(12.0).child(icon_key(
                "round-btn",
                "关闭",
                &super::super::icons::X,
                28.0,
                &k,
                Look::default(),
                |_| {},
            ))
        }
        let mut rt = Runtime::new(State::default(), view, (120.0, 80.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let base_rect = rt.presented("round-btn").unwrap().0;
        let round_instances = |rt: &Runtime<State>| -> Vec<[f32; 4]> {
            rt.instances
                .iter()
                .filter(|inst| {
                    let [x, y, w, h] = inst.rect;
                    inst.params[1] != rune::render::KIND_GLYPH
                        && w >= base_rect[2] - 0.5
                        && h >= base_rect[3] - 0.5
                        && (x + w * 0.5 - (base_rect[0] + base_rect[2] * 0.5)).abs() < 1.0
                        && (y + h * 0.5 - (base_rect[1] + base_rect[3] * 0.5)).abs() < 1.0
                })
                .map(|inst| inst.radii)
                .collect()
        };
        let point = rt.find("round-btn").unwrap();
        move_to(&mut rt, point);
        rt.key(rune::KeyEvent {
            key: rune::Key::Tab,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        let radii = round_instances(&rt);
        assert!(!radii.is_empty());
        assert!(
            radii
                .iter()
                .all(|corners| corners.iter().all(|&r| r >= 14.0)),
            "expected all base/hover/focus layers of 28pt round_icon_key to be circular (>= 14pt), got {radii:?}"
        );
    }
}
