//! An icon button: one glyph on a glass key, 13/15/16 for xs/sm/default keys.
use rune::{El, Icon, el, row};
use rune_kit::Kit;

use crate::model::State;

/// The key's variant and whether it can be used now.
#[derive(Clone, Copy, Default)]
pub struct Look {
    secondary: bool,
    inline: bool,
    disabled: bool,
    accent: bool,
}

impl Look {
    /// An icon inside a field or a selection that already supplies its own surface.
    pub(in crate::view) fn inline() -> Self {
        Self {
            inline: true,
            ..Self::default()
        }
    }

    /// A plain raised key at rest, the theme colour only under the pointer (inside glass).
    pub fn secondary() -> Self {
        Self {
            secondary: true,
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
    pub fn disabled(mut self, off: bool) -> Self {
        self.disabled = off;
        self
    }
}

/// Ghost: ink-2 at 6% at rest, a raised key under the pointer. Secondary: a
/// raised key at rest. Both tint their glyph under the pointer. Pressed, the key sinks a
/// point (it shrinks about its bottom edge, as a keycap does). Disabled: --ui-opacity-disabled,
/// no key, no hover and no press. Clay: a tinted square.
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
pub fn icon_key_tx(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    icon_key_corner_tx(
        key,
        label,
        glyph,
        size,
        crate::theme::radius::MD,
        k,
        look,
        action,
    )
}

/// Circular [`icon_key`]: `radius::PILL` on its base, hover face, and focus ring.
pub(in crate::view) fn round_icon_key(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut State) + 'static,
) -> El {
    round_icon_key_tx(key, label, glyph, size, k, look, move |s, _| action(s))
}

/// Circular [`icon_key`] whose press handler also receives [`rune::Tx`].
pub(in crate::view) fn round_icon_key_tx(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    icon_key_corner_tx(
        key,
        label,
        glyph,
        size,
        crate::theme::radius::PILL,
        k,
        look,
        action,
    )
}

/// An [`icon_key`] stepped down to `corner` when nested inside a padded card or row.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn icon_key_corner(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    corner: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut State) + 'static,
) -> El {
    icon_key_corner_tx(key, label, glyph, size, corner, k, look, move |s, _| {
        action(s)
    })
}

/// An [`icon_key`] stepped down to `corner` whose press handler also receives [`rune::Tx`].
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn icon_key_corner_tx(
    key: impl Into<String>,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    corner: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let key = key.into();
    let anchor_key = key.clone();
    let label = label.into();
    let name = label.clone();
    icon_key_in_radius(key, label, glyph, size, corner, k, look, action, |base| {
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
pub(super) fn name_layer(
    s: &State,
    k: &Kit,
    window: [f32; 2],
    origin: [f32; 2],
    key: Option<&str>,
) -> Option<El> {
    let (name, at, _, owner) = s.key_name.as_ref()?;
    if owner.as_deref() != key {
        return None;
    }
    let face = crate::theme::font(k, 12.0, 500.0);
    let words = rune::text(name.clone())
        .font(face)
        .color(k.c.text_base)
        .wrap_anywhere();
    let wide = rune::text::measure(name, &[], face, None).0.ceil() + 16.0;
    let limit = (window[0] - 16.0).max(16.0);
    let zoom = crate::theme::zoom(s);
    let at = [(at[0] - origin[0]) / zoom, (at[1] - origin[1]) / zoom];
    let x = (at[0] - wide / 2.0).clamp(8.0, (window[0] - wide - 8.0).max(8.0));
    // A wrapped file name needs the roomier side. Grow away from the finger.
    let above = if wide > limit {
        at[1] > window[1] * 0.5
    } else {
        at[1] > 72.0
    };
    let (top, bottom) = if above {
        (None, Some(window[1] - at[1] + 28.0))
    } else {
        (Some(at[1] + 28.0), None)
    };
    Some(
        super::parts::tooltip(k, words)
            .key("key-name")
            .role("tooltip")
            .w(wide.min(limit))
            .pin(Some(x), top, None, bottom),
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
    icon_key_in_radius(
        key,
        label,
        glyph,
        size,
        crate::theme::radius::MD,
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
fn icon_key_in_radius<S: 'static>(
    key: impl rune::memo::IntoMemoKey,
    label: impl Into<String>,
    glyph: &'static Icon,
    size: f32,
    corner: f32,
    k: &Kit,
    look: Look,
    action: impl Fn(&mut S, &mut rune::Tx) + 'static,
    hook: impl FnOnce(El) -> El,
) -> El {
    let clay = crate::theme::is_clay(k);
    let ink = if look.accent {
        k.c.text_accent
    } else {
        k.c.icon_base
    };
    let over = super::icons::action_hover_ink(k, ink);
    let px = if size <= 24.0 {
        13.0
    } else if size < 30.0 {
        15.0
    } else {
        16.0
    };
    // Stroke 2 (2.2 at xs); icons.tsx: the Bold Duotone face under the pointer.
    let glyph = if look.disabled || look.secondary {
        rune::icon(super::icons::for_button(glyph, size <= 24.0), px).color(ink)
    } else {
        super::icons::hover_glyph(
            glyph,
            px,
            if size <= 24.0 { 2.2 } else { 2.0 },
            [ink, over],
            false,
        )
    };
    let label = label.into();
    let help = label.clone();
    let base = row()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .focusable(!look.disabled)
        .disabled(look.disabled)
        .size(size, size)
        .radius(corner)
        .center()
        // A key in a draggable header keeps the arrow, not the header's grab hand.
        .cursor(rune::Cursor::Default);
    let base = hook(keeps_typing(base, super::quota::PHONE));
    let rest = if clay {
        crate::theme::clay_tint(k)
    } else {
        k.c.text_weak.alpha(0.06)
    };
    if look.disabled {
        let base = if look.secondary || look.inline {
            base
        } else {
            base.fill(rest)
        };
        return base.child(glyph).opacity(0.45);
    }
    let e = if look.inline {
        base.child(glyph)
    } else if look.secondary {
        crate::theme::raised_on(k, base, crate::theme::face_fill(k)).child(glyph.group_color(over))
    } else {
        base.fill(rest)
            .child(
                crate::theme::raised_on(k, el(), crate::theme::lifted_fill(k))
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(corner)
                    .group_opacity(0.0, 1.0)
                    .a11y_hidden(),
            )
            .child(glyph)
    };
    crate::theme::focus_ring(
        k,
        e.hover_group()
            .press(if look.inline {
                rune::Color::TRANSPARENT
            } else {
                super::menu::sunken(k)
            })
            .origin(0.5, 1.0)
            .press_scale((size - 1.0) / size)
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
            // As on a phone, where the canvas starts below the status bar.
            let canvas = rune::el()
                .absolute(0.0, 59.0)
                .size(400.0, 300.0)
                .child(keys(s, cx))
                .children(name_layer(s, &k, [400.0, 300.0], [0.0, 59.0], None));
            rune::el().w_full().h_full().child(canvas)
        }
        let mut rt = Runtime::new(
            State::default(),
            named,
            (400.0, 359.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("key-name").is_none());
        let (x, y) = rt.find("on").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.0);
        let [_, top, ..] = rt.presented("key-name").expect("the name shows").0;
        assert!(
            (top - y - 28.0).abs() < 0.5,
            "clear of the finger: {top} {y}"
        );
        assert_eq!(rt.state.key_name.as_ref().unwrap().0, "on");
        assert_ne!(rt.state.status, "on", "reading a name presses nothing");
    }

    #[test]
    fn long_key_name_fits_above_the_finger() {
        fn view(s: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::with_system(s, false);
            let remove = icon_key(
                "remove",
                format!("移除附件 {}.pdf", "W".repeat(80)),
                &super::super::icons::X,
                24.0,
                &k,
                Look::default(),
                |s| s.status = "removed".into(),
            );
            el().w_full()
                .h_full()
                .child(remove.absolute(284.0, 440.0))
                .children(name_layer(s, &k, [320.0, 480.0], [0.0, 0.0], None))
        }
        let mut rt = Runtime::new(State::default(), view, (320.0, 480.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("remove").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.0);
        let [left, top, w, h] = rt.presented("key-name").unwrap().0;
        assert!(left >= 7.5 && left + w <= 312.5, "{left} {w}");
        assert!(h > 36.0 && top >= 7.5 && top + h <= y - 24.0, "{top} {h}");
        assert_ne!(rt.state.status, "removed");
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
            row().padding(12.0).child(round_icon_key(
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
