//! The appearance settings page and its swatch rows.
use super::{
    general::{choice_on, choices},
    note, tr,
};
use crate::theme::FocusHalo as _;
use crate::view::{icons, tabs};
use crate::{
    model::State,
    theme::{ColourTheme, THEMES, parse as hex},
};
use rune::{Align, Color, Drag, El, GridTrack, Phase, Side, TextEdit, col, el, row, text};
use rune_kit::{ControlSize, Kit, TextInput};

const ROW_INSET: f32 = 10.0;
const ROW_GAP: f32 = 12.0;

fn control_width(k: &Kit, name: &str, width: f32) -> f32 {
    (width - 2.0 * ROW_INSET - ROW_GAP - label_width(k, name)).min(280.0)
}

fn label_width(k: &Kit, name: &str) -> f32 {
    rune::text::measure(&tr(name), &[], super::general::label_font(k), None)
        .0
        .ceil()
        + 2.0
}

fn setting_row(name: &str, trailing: El, k: &Kit) -> El {
    row()
        .w_full()
        .min_h(32.0)
        .px(ROW_INSET)
        .py(3.0)
        .gap(ROW_GAP)
        .center_y()
        .child(
            super::general::label(name, k)
                .grow(1.0)
                .min_w(label_width(k, name))
                .max_lines(1),
        )
        .child(trailing)
}
fn divider(k: &Kit) -> El {
    crate::theme::hairline(k)
}
/// Choose which account menu entries also appear on the desktop rail.
fn bar_buttons(s: &State, k: &Kit) -> El {
    let mut picks = row().w_full().flex_wrap().gap(6.0).px(10.0).py(8.0);
    for &(id, name, _) in crate::view::OWNER_ENTRIES
        .iter()
        .filter(|entry| crate::view::sidebar::has_entry(s, entry.0))
    {
        picks = picks.child(
            crate::view::checkbox::Checkbox::new(s.owner_bar.iter().any(|on| on == id))
                .label(tr(name))
                .on_toggle(move |s: &mut State| {
                    if let Some(at) = s.owner_bar.iter().position(|on| on == id) {
                        s.owner_bar.remove(at);
                    } else {
                        s.owner_bar.push(id.into());
                    }
                })
                .build(k)
                .key(format!("bar-button-{id}")),
        );
    }
    super::section(k, "快捷入口", None, [picks]).key("appearance-bar-buttons")
}

fn choose_theme(s: &mut State, id: &str) {
    s.colour_theme = id.to_owned();
    s.onboarding.edited_look("colourTheme");
}

/// A theme as it will look: its paper and ink, its key, and its other colours as a fan of dots,
/// the first on top and each next one showing from behind it.
fn theme_face(theme: ColourTheme, k: &Kit) -> El {
    let t = theme.tones(k.dark);
    const DOT: f32 = 10.0;
    const RING: f32 = 1.5;
    const STEP: f32 = 8.5;
    let [near, far] = theme.light_tones();
    let colours = [t.ink, t.label, t.control, t.icon, near, far, t.layer_03];
    // A ring of the paper keeps two dots apart. Painted from the last, so the first ends on top.
    let dots = colours.into_iter().enumerate().rev().map(|(i, colour)| {
        el().absolute(i as f32 * STEP - RING, -RING)
            .size(DOT + 2.0 * RING, DOT + 2.0 * RING)
            .radius(crate::theme::radius::PILL)
            .fill(t.page)
            .child(
                el().absolute(RING, RING)
                    .size(DOT, DOT)
                    .radius(crate::theme::radius::PILL)
                    .fill(colour),
            )
    });
    col()
        .w_full()
        .h(56.0)
        .radius(crate::theme::radius::MD)
        .fill(t.page)
        .border(0.5, k.c.border_base)
        .padding(8.0)
        .justify_between()
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Aa")
                        .font(crate::theme::font(k, 15.0, 600.0))
                        .color(t.ink),
                )
                .child(el().grow(1.0))
                .child(
                    el().size(24.0, 12.0)
                        .radius(crate::theme::radius::PILL)
                        .fill(t.action),
                ),
        )
        .child(el().w_full().h(DOT).children(dots))
        .a11y_hidden()
}

fn theme_card(k: &Kit, key: String, name: &str, face: El, chosen: bool) -> El {
    let ring = if chosen {
        k.c.border_focus
    } else {
        Color::TRANSPARENT
    };
    let words = crate::theme::font(k, 12.0, if chosen { 600.0 } else { 400.0 });
    col()
        .key(key)
        .role("radio")
        .label(tr(name))
        .checked(chosen)
        .focusable(true)
        .focus_selected(chosen)
        .focus_halo(k, crate::theme::radius::MD)
        .min_w(0.0)
        .gap(6.0)
        .press_scale(0.97)
        .child(face.outline(1.5, 1.5, ring).hover_group())
        .child(
            text(tr(name))
                .font(words)
                .color(if chosen { k.c.text_base } else { k.c.text_weak })
                .wrap_anywhere()
                .max_lines(2)
                .a11y_hidden(),
        )
}

const THEME_MIN: f32 = 80.0;
const THEME_GAP: f32 = 8.0;

/// Every theme as a card, and the owner's own colour last. One choice changes paper, words,
/// icons, keys and lights together.
fn theme_grid(s: &State, k: &Kit, width: f32) -> El {
    let chosen = crate::theme::chosen_theme(s);
    let room = width - 2.0 * ROW_INSET;
    let columns = (((room + THEME_GAP) / (THEME_MIN + THEME_GAP)) as usize).clamp(3, 6);
    let own = chosen.id == "custom";
    let own_face = if own {
        theme_face(chosen, k)
    } else {
        el().w_full()
            .h(56.0)
            .radius(crate::theme::radius::MD)
            .border(0.5, k.c.border_base)
            .linear_gradient(
                135_f32.to_radians(),
                [30.0, 90.0, 160.0, 230.0, 290.0]
                    .into_iter()
                    .enumerate()
                    .map(|(i, hue)| {
                        let colour = hex(&from_hsv([hue / 360.0, 0.45, 0.85])).unwrap();
                        (i as f32 * 0.25, colour)
                    })
                    .collect::<Vec<_>>(),
            )
            .a11y_hidden()
    };
    let initial = if own {
        s.colour_theme.as_str()
    } else {
        "#3a4fd1"
    }
    .to_owned();
    let open = move |s: &mut State| {
        if s.edits.remove(CUSTOM).is_none() {
            let [hue, sat, _] = hsv(&initial).unwrap_or_default();
            s.picker_hs = [hue, sat];
            s.edits.insert(CUSTOM.into(), TextEdit::new(&initial));
        }
    };
    el().key("theme-grid")
        .role("radiogroup")
        .label(tr("主题"))
        .focus_group()
        .tab_always(true)
        .w_full()
        .px(ROW_INSET)
        .py(10.0)
        .gap(THEME_GAP)
        .grid_columns(&vec![GridTrack::new(0.0, 1.0); columns])
        .children(THEMES.into_iter().filter_map(|theme| {
            // The local preference can outlive the account's list of available themes.
            let selected = chosen.id == theme.id;
            let available = theme.id != "wisteria" || crate::view::quota::owns(s, "theme:wisteria");
            if !selected && !available {
                return None;
            }
            let card = theme_card(
                k,
                format!("colour-theme-{}", theme.id),
                theme.name,
                theme_face(theme, k),
                selected,
            );
            if !available {
                return Some(card.disabled(true).focusable(false));
            }
            Some(card.on_press(move |s: &mut State| {
                close_colour_card(s);
                choose_theme(s, theme.id);
            }))
        }))
        .child(theme_card(k, "colour-picker".into(), "自定义", own_face, own).on_press(open))
}

fn mode_row(s: &State, k: &Kit, width: f32, material: bool) -> El {
    let (title, strip, prefix, selected, options) = if material {
        (
            "质感",
            "glass-material",
            "glass-mode",
            &s.glass_mode,
            [
                ("flow", tr("流光"), &super::icons::PALETTE),
                ("solid", tr("纯色"), &icons::SQUARE),
                ("clay", tr("软陶"), &super::icons::BOXES),
            ],
        )
    } else {
        (
            "明暗",
            "appearance-theme",
            "theme",
            &s.theme_mode,
            [
                ("system", tr("系统"), &crate::view::action_card::MONITOR),
                ("dark", tr("深色"), &icons::MOON),
                ("light", tr("浅色"), &icons::SUN),
            ],
        )
    };
    let room = control_width(k, title, width);
    let natural = tabs::text_width(k, options.iter().map(|(_, name, _)| name.as_str()));
    const SAMPLE: f32 = 14.0;
    const GAP: f32 = 5.0;
    let samples = material && natural + (SAMPLE + GAP) * options.len() as f32 <= room;
    let tight = room < tabs::closed_strip_width(options.len());
    let label = if tight && !material { "外观" } else { title };
    let mut bar = choices(k, strip, title);
    for (mode, name, icon) in options {
        let key = format!("{prefix}-{mode}");
        let choose = move |s: &mut State| {
            if material {
                close_colour_card(s);
                s.glass_mode = mode.to_owned();
                s.onboarding.edited_look("glassMode");
            } else {
                s.theme_mode = mode.into();
                s.onboarding.edited_look("themeMode");
                if mode != "system" {
                    s.dark = mode == "dark";
                    s.onboarding.edited_look("theme");
                }
            }
        };
        bar = bar.child(if natural <= room {
            let choice = choice_on(k, strip, &key, &name, selected == mode, false, choose);
            if samples {
                choice.gap(GAP).child(
                    crate::theme::material_sample(k, mode, SAMPLE)
                        .key(format!("material-sample-{mode}")),
                )
            } else {
                choice
            }
        } else {
            tabs::named(
                s,
                k,
                strip,
                &key,
                &name,
                icon,
                true,
                selected == mode,
                false,
                choose,
            )
        });
    }
    let row = setting_row(label, bar, k);
    if tight { row.px(5.0).gap(4.0) } else { row }
}

/// The theme cards, light or dark, the texture and the glass opacity, `width` across.
pub(crate) fn colour_controls(s: &State, k: &Kit, width: f32) -> El {
    colour_rows(s, k, width, crate::theme::card(k))
}

fn colour_rows(s: &State, k: &Kit, width: f32, card: El) -> El {
    let hidden = (s.glass_mode == "flow" && crate::theme::system_opaque(s)).then(|| {
        note("受系统的对比度或透明度设置影响，不显示玻璃和聊天背景", k)
            .px(10.0)
            .pb(6.0)
            .key("appearance-glass-note")
    });
    let colours = card
        .child(theme_grid(s, k, width))
        .child(divider(k).key("appearance-theme-div"))
        .child(mode_row(s, k, width, false).key("appearance-theme-row"))
        .child(divider(k).key("appearance-glass-div"))
        .child(mode_row(s, k, width, true).key("appearance-glass-row"))
        .children(hidden);
    if s.glass_mode != "flow" {
        return colours;
    }
    colours.child(divider(k).key("appearance-flow-div")).child(
        slider(
            k,
            "glass-tint",
            "玻璃透明度",
            s.glass_tint,
            0.0..=100.0,
            5.0,
            width,
            |s| &mut s.glass_tint,
        )
        .key("appearance-glass-tint-row"),
    )
}

/// `bar`: the window has desktop shortcuts (a phone has tabs instead).
pub(super) fn appearance(s: &State, k: &Kit, width: f32, bar: bool) -> El {
    let colours = super::section(k, "颜色", None, []).child(divider(k));
    col()
        .w_full()
        .gap(16.0)
        .child(colour_rows(s, k, width, colours))
        .child(super::general::avatars(s, k))
        .children(bar.then(|| bar_buttons(s, k)))
        .child(super::general::selection_picks(s, k))
        .child(super::section(
            k,
            "文字和界面",
            None,
            [
                slider(
                    k,
                    "font-size",
                    "字体大小",
                    s.font_size,
                    12.0..=18.0,
                    1.0,
                    width,
                    |s| &mut s.font_size,
                ),
                slider(
                    k,
                    "ui-size",
                    "界面大小",
                    s.ui_size_held.unwrap_or(s.ui_size),
                    crate::model::UI_SIZE_MIN..=crate::model::UI_SIZE_MAX,
                    crate::model::UI_SIZE_STEP,
                    width,
                    |s| &mut s.ui_size,
                ),
            ],
        ))
}

/// A kept theme's name, for whoever was given it by a redeem code (`theme:<id>`).
pub fn kept_clay(id: &str) -> Option<&'static str> {
    (id == "wisteria").then(|| crate::theme::colour_theme_of(id).name)
}

/// The colour a kept theme is shown by.
pub fn clay_ink(id: &str) -> Option<&'static str> {
    (id == "wisteria").then_some("#6b5393")
}

/// The open colour card's edit.
const CUSTOM: &str = "custom-theme";

pub fn close_colour_card(s: &mut State) {
    s.edits.remove(CUSTOM);
}

pub(crate) fn has_open_colour_card(s: &State) -> bool {
    s.edits.contains_key(CUSTOM)
}

const FIELD: [f32; 2] = [220.0, 140.0];

/// `#rrggbb` as hue (0..1), saturation and value.
fn hsv(colour: &str) -> Option<[f32; 3]> {
    let bytes = colour
        .strip_prefix('#')
        .filter(|b| b.len() == 6 && b.bytes().all(|c| c.is_ascii_hexdigit()))?;
    let channel = |at: usize| u8::from_str_radix(&bytes[at..at + 2], 16).ok();
    let [r, g, b] = [channel(0)?, channel(2)?, channel(4)?].map(|v| v as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let span = max - min;
    let hue = if span == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / span).rem_euclid(6.0)
    } else if max == g {
        (b - r) / span + 2.0
    } else {
        (r - g) / span + 4.0
    } / 6.0;
    Some([hue, if max == 0.0 { 0.0 } else { span / max }, max])
}

fn from_hsv([h, s, v]: [f32; 3]) -> String {
    let at = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    let [r, g, b] = [at(5.0), at(3.0), at(1.0)].map(|c| (c * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn picker_hsv(text: &str, [hue, saturation]: [f32; 2]) -> [f32; 3] {
    let [h, sat, v] = hsv(text).unwrap_or([0.75, 0.67, 0.95]);
    if v == 0.0 {
        [hue, saturation, v]
    } else if sat == 0.0 {
        [hue, 0.0, v]
    } else {
        [h, sat, v]
    }
}

/// Moves one part of the open colour and shows the theme it makes right away.
fn drag_colour(s: &mut State, d: &Drag, hue: bool) {
    let Some(edit) = s.edits.get(CUSTOM) else {
        return;
    };
    let [mut h, mut sat, mut v] = picker_hsv(&edit.text, s.picker_hs);
    let x = (d.x / d.w.max(1.0)).clamp(0.0, 1.0);
    if hue {
        h = x.min(0.999);
    } else {
        sat = x;
        v = 1.0 - (d.y / d.h.max(1.0)).clamp(0.0, 1.0);
    }
    preview_colour(s, [h, sat, v]);
}

fn preview_colour(s: &mut State, [h, sat, v]: [f32; 3]) {
    let Some(edit) = s.edits.get_mut(CUSTOM) else {
        return;
    };
    s.picker_hs = [h, sat];
    *edit = TextEdit::new(from_hsv([h, sat, v]));
    let colour = edit.text.clone();
    choose_theme(s, &colour);
}

fn knob(x: f32, y: f32) -> El {
    el().size(14.0, 14.0)
        .absolute(x - 7.0, y - 7.0)
        .radius(crate::theme::radius::PILL)
        .border(2.0, Color::WHITE)
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.35))
        .a11y_hidden()
}

/// The custom colour card, floating by the theme card that opened it.
pub(crate) fn colour_card(s: &State, k: &Kit) -> Vec<El> {
    let Some(edit) = s.edits.get(CUSTOM) else {
        return Vec::new();
    };
    let valid = hex(&edit.text).is_some();
    let [h, sat, v] = picker_hsv(&edit.text, s.picker_hs);
    let [w, fh] = FIELD;
    let pure = hex(&from_hsv([h, 1.0, 1.0])).unwrap_or(Color::WHITE);
    let field = el()
        .key("colour-field")
        .role("slider")
        .label(tr("饱和度和亮度"))
        .a11y_value(format!("{:.0}%, {:.0}%", sat * 100.0, v * 100.0))
        .focusable(true)
        .tab_always(true)
        .focus_halo(k, crate::theme::radius::XS)
        .on_key(move |s: &mut State, event, _| {
            if event.mods != rune::Mods::default() {
                return false;
            }
            let (x, y) = match event.key {
                rune::Key::Left => (sat - 0.01, v),
                rune::Key::Right => (sat + 0.01, v),
                rune::Key::Down => (sat, v - 0.01),
                rune::Key::Up => (sat, v + 0.01),
                _ => return false,
            };
            preview_colour(s, [h, x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]);
            true
        })
        .size(w, fh)
        .radius(crate::theme::radius::XS)
        .fill(pure)
        .child(
            el().absolute(0.0, 0.0)
                .size(w, fh)
                .radius(crate::theme::radius::XS)
                .linear_gradient(
                    std::f32::consts::FRAC_PI_2,
                    [(0.0, Color::WHITE), (1.0, Color::WHITE.alpha(0.0))],
                )
                .a11y_hidden(),
        )
        .child(
            el().absolute(0.0, 0.0)
                .size(w, fh)
                .radius(crate::theme::radius::XS)
                .linear_gradient(
                    std::f32::consts::PI,
                    [(0.0, Color::BLACK.alpha(0.0)), (1.0, Color::BLACK)],
                )
                .a11y_hidden(),
        )
        .child(knob(sat * w, (1.0 - v) * fh))
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if d.phase != Phase::Up {
                drag_colour(s, d, false);
                tx.instant();
            }
        });
    let rainbow: Vec<(f32, Color)> = (0..=6)
        .map(|i| {
            let at = i as f32 / 6.0;
            (
                at,
                hex(&from_hsv([at % 1.0, 1.0, 1.0])).unwrap_or(Color::WHITE),
            )
        })
        .collect();
    let hues = el()
        .key("colour-hue")
        .role("slider")
        .label(tr("色相"))
        .range_value(f64::from(h) * 360.0, 0.0, 360.0)
        .range_step(1.0)
        .a11y_value(format!("{:.0}°", h * 360.0))
        .focusable(true)
        .tab_always(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .on_step(move |s: &mut State, steps, _| {
            let hue = (h + steps as f32 / 360.0).clamp(0.0, 0.999);
            preview_colour(s, [hue, sat, v]);
        })
        .on_step_limit(move |s: &mut State, maximum, _| {
            preview_colour(s, [if maximum { 0.999 } else { 0.0 }, sat, v]);
        })
        .size(w, 14.0)
        .radius(crate::theme::radius::PILL)
        .linear_gradient(std::f32::consts::FRAC_PI_2, rainbow)
        .child(knob(h * w, 7.0))
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if d.phase != Phase::Up {
                drag_colour(s, d, true);
                tx.instant();
            }
        });
    let entry = row()
        .w(w)
        .gap(8.0)
        .center_y()
        .child(
            el().size(24.0, 24.0)
                .radius(crate::theme::radius::PILL)
                .fill(hex(&edit.text).unwrap_or(k.c.bg_accent))
                .border(0.5, k.c.border_muted)
                .a11y_hidden(),
        )
        .child(
            crate::theme::well(
                k,
                TextInput::new(edit)
                    .label(tr("自定义"))
                    .width(None)
                    .on_edit(move |s: &mut State| s.edits.entry(CUSTOM.into()).or_default())
                    .on_submit(|s: &mut State, _| apply_custom(s))
                    .plain()
                    .build(k),
                edit.focused,
            )
            .grow(1.0)
            .min_w(0.0)
            .key(CUSTOM),
        )
        .child(
            crate::theme::Button::new(tr("应用"))
                .control_size(ControlSize::Small)
                .disabled(!valid)
                .on_press(apply_custom)
                .build(k)
                .key("apply-custom"),
        );
    vec![
        // Clicking anywhere else puts the card away, as a popover does.
        el().key("colour-card-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(close_colour_card)
            .a11y_hidden(),
        crate::theme::surface(
            col()
                .padding(12.0)
                .gap(12.0)
                .child(field)
                .child(hues)
                .child(entry),
            s,
            k,
            17,
        )
        .key("colour-card")
        .role("dialog")
        .label(tr("自定义"))
        .anchored("colour-picker", Side::Bottom, Align::Center, 8.0),
    ]
}

fn apply_custom(s: &mut State) {
    if let Some(edit) = s.edits.get(CUSTOM).filter(|edit| hex(&edit.text).is_some()) {
        let colour = edit.text.to_ascii_lowercase();
        choose_theme(s, &colour);
        close_colour_card(s);
    }
}

#[allow(clippy::too_many_arguments)]
fn slider(
    k: &Kit,
    key: &'static str,
    name: &str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    compact_width: f32,
    get: fn(&mut State) -> &mut f32,
) -> El {
    let (min, max) = range.into_inner();
    let display = if key == "font-size" {
        format!("{value:.0}")
    } else {
        format!("{value:.0}%")
    };
    let opacity = |n: &str| genmubot_client_core::i18n::t("不透明度 {0}%", &[n]);
    let small = crate::theme::font(k, 12.0, 400.0);
    let measure = |line: &str| rune::text::measure(&tr(line), &[], small, None).0.ceil();
    let slot = measure("130%");
    let glass = key == "glass-tint";
    let mut compact_label = None;
    let column = control_width(k, name, compact_width);
    let width = if glass {
        let ends = 20.0 + measure("透明") + measure("不透明");
        if column >= ends + 96.0 {
            column - ends
        } else {
            // Reserve the widest percentage so the track stays put while dragging.
            let room = control_width(k, &opacity("100"), compact_width);
            if room >= 48.0 {
                compact_label = Some(opacity(&format!("{value:.0}")));
                room
            } else {
                compact_label = Some(display.clone());
                control_width(k, "100%", compact_width).max(48.0)
            }
        }
    } else {
        (column - 10.0 - slot).max(48.0)
    };
    let control = crate::view::parts::Slider {
        key: key.to_owned(),
        label: tr(name),
        value,
        min,
        max,
        step,
        width,
        value_text: match key {
            "glass-tint" => opacity(&format!("{value:.0}")),
            "font-size" => genmubot_client_core::i18n::t("{0} 像素", &[&format!("{value:.0}")]),
            _ => format!("{value:.0}%"),
        },
        ticks: None,
        disabled: false,
    }
    .build(
        k,
        move |s: &mut State, next| match key {
            "ui-size" => s.ui_size_held = (next != s.ui_size).then_some(next),
            "glass-tint" => {
                *get(s) = next;
                s.onboarding.edited_look("glassTint");
            }
            _ => *get(s) = next,
        },
        move |s: &mut State, next| {
            if key == "ui-size" {
                s.ui_size_held = None;
                *get(s) = next;
            }
        },
    );
    let trailing = row().gap(10.0).center_y();
    if let Some(label) = compact_label {
        return setting_row(&label, control, k);
    }
    let trailing = if glass {
        trailing
            .child(note("透明", k))
            .child(control)
            .child(note("不透明", k))
    } else {
        trailing
            .child(control)
            .child(row().w(slot).justify_end().child(note(&display, k)))
    };
    setting_row(name, trailing, k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::market::tests::tap;
    use rune::{Cx, Env, Runtime};

    fn view(s: &State, _: &mut Cx<State>) -> El {
        let k = crate::theme::kit(s.dark);
        el().w_full()
            .h_full()
            .child(appearance(s, &k, 820.0, true).w_full())
            .children(colour_card(s, &k))
    }

    fn press(rt: &mut Runtime<State>, key: rune::Key) {
        rt.key(rune::KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
    }

    #[test]
    fn appearance_tabs_follow_keyboard_selection_with_one_stop_per_group() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.set_full_keyboard_access(false);
        rt.frame(0.0);
        let focused = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .iter()
                .any(|item| item.focused && item.key.as_deref() == Some(key))
        };
        press(&mut rt, rune::Key::Tab);
        assert!(focused(&rt, "colour-theme-teal"));
        press(&mut rt, rune::Key::Right);
        assert_eq!(rt.state.colour_theme, "ocean");
        press(&mut rt, rune::Key::Tab);
        assert!(focused(&rt, "theme-system"));
        press(&mut rt, rune::Key::Right);
        assert_eq!(rt.state.theme_mode, "dark");
        press(&mut rt, rune::Key::Tab);
        assert!(focused(&rt, "glass-mode-flow"));
        // Each group is one stop: Right moves its selection, not the focus out of it.
        press(&mut rt, rune::Key::Right);
        assert_eq!(rt.state.glass_mode, "solid");
    }

    #[test]
    fn the_two_size_tracks_line_up_and_keep_their_length() {
        // A track used to take what its own value's words left, so 13 and 100% ended the two
        // rows at different places and a track changed length while it was dragged.
        let track = |s: State, key: &str| {
            let mut rt = Runtime::new(s, view, (820.0, 1500.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let slider = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key));
            slider.unwrap_or_else(|| panic!("missing {key}")).rect
        };
        let font = track(State::default(), "font-size");
        let ui = track(State::default(), "ui-size");
        assert_eq!((font[0], font[2]), (ui[0], ui[2]));
        let small = State {
            ui_size: 80.0,
            ..State::default()
        };
        assert_eq!(track(small, "ui-size"), ui);
    }

    #[test]
    fn hex_and_hsv_round_trip() {
        for invalid in ["#+01122", "#01+a34", "#12ff+3", "#12345", "#ffaaz0"] {
            assert!(hex(invalid).is_none() && hsv(invalid).is_none());
        }
        for colour in ["#3a4fd1", "#1a2b3c", "#ffffff", "#000000", "#c23b3b"] {
            assert_eq!(from_hsv(hsv(colour).unwrap()), colour);
        }
    }

    #[test]
    fn custom_colour_opens_as_a_card_and_closes_from_outside() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "colour-picker");
        assert!(rt.find("colour-card").is_some());
        tap(&mut rt, "colour-card-scrim");
        assert!(!rt.state.edits.contains_key(CUSTOM));
    }

    #[test]
    fn colour_keys_preview_the_selected_theme() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.set_full_keyboard_access(false);
        rt.frame(0.0);
        tap(&mut rt, "colour-picker");
        rt.update(|_, tx| tx.focus("colour-field", true));
        rt.frame(0.0);
        let colour = |rt: &Runtime<State>| hsv(&rt.state.edits[CUSTOM].text).unwrap();
        let [_, sat, value] = colour(&rt);
        press(&mut rt, rune::Key::Right);
        assert!(colour(&rt)[1] > sat);
        press(&mut rt, rune::Key::Up);
        assert!(colour(&rt)[2] > value);
        let hue = colour(&rt)[0];
        press(&mut rt, rune::Key::Tab);
        press(&mut rt, rune::Key::Left);
        assert!(colour(&rt)[0] < hue);
        assert_eq!(rt.state.colour_theme, rt.state.edits[CUSTOM].text);
        assert_eq!(crate::theme::chosen_theme(&rt.state).id, "custom");
    }

    #[test]
    fn custom_colour_reopens_from_the_applied_value() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "colour-picker");
        assert_eq!(rt.state.edits[CUSTOM].text, "#3a4fd1");
        rt.update(|s, _| s.edits.get_mut(CUSTOM).unwrap().replace_text("#1A2B3C"));
        rt.frame(0.0);
        tap(&mut rt, "apply-custom");
        assert_eq!(rt.state.colour_theme, "#1a2b3c");
        assert!(!rt.state.edits.contains_key(CUSTOM));
        tap(&mut rt, "colour-picker");
        assert_eq!(rt.state.edits[CUSTOM].text, "#1a2b3c");
    }

    #[test]
    fn one_theme_covers_every_texture_and_light_mode() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        for theme in THEMES.into_iter().filter(|theme| theme.id != "wisteria") {
            tap(&mut rt, &format!("colour-theme-{}", theme.id));
            assert_eq!(rt.state.colour_theme, theme.id);
            for texture in ["solid", "clay", "flow"] {
                tap(&mut rt, &format!("glass-mode-{texture}"));
                assert_eq!(rt.state.colour_theme, theme.id, "{texture} keeps the theme");
                assert_eq!(rt.find("glass-tint").is_some(), texture == "flow");
                for dark in [false, true] {
                    let k = crate::theme::with_system(&rt.state, dark);
                    assert_eq!(k.c.bg_accent, theme.tones(dark).control);
                }
            }
        }
    }

    #[test]
    fn texture_samples_share_the_tab_target_and_give_way_to_labels_in_a_narrow_row() {
        for width in [205.0, 480.0] {
            let mut rt = Runtime::new(
                State::default(),
                |s, cx| mode_row(s, &crate::theme::for_state(s), cx.window_size().0, true),
                (width, 48.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            for mode in ["solid", "clay", "flow"] {
                let key = format!("glass-mode-{mode}");
                let sample = format!("material-sample-{mode}");
                let wide = width == 480.0;
                assert_eq!(rt.find(&sample).is_some(), wide);
                let [x, _, w, _] = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key.as_str()))
                    .unwrap()
                    .rect;
                assert!(x >= 0.0 && x + w <= width, "{key} at {width}");
                tap(&mut rt, if wide { &sample } else { &key });
                assert_eq!(rt.state.glass_mode, mode);
            }
        }
    }

    #[test]
    fn theme_cards_share_equal_columns_at_every_width() {
        for width in [280.0, 320.0, 366.0, 520.0, 820.0] {
            let mut rt = Runtime::new(
                State::default(),
                |s, cx| {
                    let k = crate::theme::kit(s.dark);
                    theme_grid(s, &k, cx.window_size().0)
                },
                (width, 900.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let cards: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    let key = e.key.as_deref();
                    key.is_some_and(|key| {
                        key.starts_with("colour-theme-") || key == "colour-picker"
                    })
                })
                .map(|e| e.rect)
                .collect();
            assert_eq!(cards.len(), THEMES.len());
            for [x, _, w, _] in &cards {
                assert!(
                    (w - cards[0][2]).abs() < 1.0 && *w >= 60.0,
                    "{width} {cards:?}"
                );
                assert!(*x >= 0.0 && x + w <= width, "{width} {cards:?}");
            }
        }
    }

    #[test]
    fn the_texture_row_says_when_a_system_setting_hides_the_glass() {
        let mut rt = Runtime::new(
            State::default(),
            |s, cx| {
                crate::theme::observe(s, cx);
                view(s, cx)
            },
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        let said = |rt: &mut Runtime<State>| {
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            rt.presented("appearance-glass-note").is_some()
        };
        assert!(!said(&mut rt));
        rt.set_system_reduced_transparency(true);
        assert!(said(&mut rt));
        tap(&mut rt, "glass-mode-solid");
        assert!(!said(&mut rt), "the solid texture looks as chosen");
        tap(&mut rt, "glass-mode-flow");
        assert!(said(&mut rt));
        rt.set_system_reduced_transparency(false);
        assert!(!said(&mut rt));
    }

    #[test]
    fn starting_on_white_or_black_preserves_the_hue_chosen_before_saturation() {
        for paper in ["#ffffff", "#000000", "#808080"] {
            let mut rt = Runtime::new(
                State {
                    colour_theme: paper.into(),
                    ..Default::default()
                },
                view,
                (820.0, 1500.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            tap(&mut rt, "colour-picker");
            tap(&mut rt, "colour-hue");
            assert_eq!(rt.state.colour_theme, paper);
            tap(&mut rt, "colour-field");
            let [hue, sat, v] = hsv(&rt.state.colour_theme).unwrap();
            assert!(
                (hue - 0.5).abs() < 0.02 && sat > 0.45 && v > 0.45,
                "{paper} {:?}",
                rt.state.colour_theme
            );
        }
    }

    #[test]
    fn a_theme_the_account_keeps_joins_the_others() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("colour-theme-ocean").is_some());
        assert!(rt.find("colour-theme-wisteria").is_none());
        rt.update(|s, _| {
            s.boot = serde_json::json!({"entitlements":{"items":["theme:wisteria"]}});
        });
        tap(&mut rt, "colour-theme-wisteria");
        assert_eq!(rt.state.colour_theme, "wisteria");
        // A saved local theme is still in use while account options are unavailable.
        rt.update(|s, _| s.boot = serde_json::json!({}));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let key = "colour-theme-wisteria";
        assert!(
            rt.elements()
                .iter()
                .any(|e| { e.key.as_deref() == Some(key) && e.disabled && !e.focusable })
        );
        assert!(rt.accessibility_tree().nodes.iter().any(|(_, node)| {
            node.author_id() == Some(key) && node.toggled() == Some(rune::a11y::Toggled::True)
        }));
        tap(&mut rt, "colour-theme-ocean");
        assert_eq!(rt.state.colour_theme, "ocean");
        assert!(rt.find(key).is_none());
    }

    #[test]
    fn accessible_slider_supports_keyboard_step_and_bounds() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "font-size");
        for _ in 0..30 {
            rt.key(rune::KeyEvent {
                key: rune::Key::Right,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
        }
        assert_eq!(rt.state.font_size, 18.0);
    }

    #[test]
    fn the_page_zooms_once_the_interface_size_is_let_go() {
        // Zooming while held moved the track out from under the pointer, so the value read
        // there jumped back and forth and the page flickered.
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("ui-size"))
            .expect("the interface size slider")
            .rect;
        let before = rt.state.ui_size;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_move(x + w - 2.0, y + h / 2.0);
        rt.frame(0.0);
        assert_eq!(rt.state.ui_size, before, "no zoom while held");
        assert_eq!(rt.state.ui_size_held, Some(130.0));
        rt.pointer_up(x + w - 2.0, y + h / 2.0);
        rt.frame(0.0);
        assert_eq!(rt.state.ui_size, 130.0);
        assert_eq!(rt.state.ui_size_held, None);
    }

    #[test]
    fn custom_colour_hex_edit_does_not_panic_if_entry_was_removed() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "colour-picker");
        tap(&mut rt, CUSTOM);
        // Simulate closing or clearing the edit entry right before a late text event arrives.
        rt.state.edits.remove(CUSTOM);
        rt.key(rune::KeyEvent {
            key: rune::Key::Text("a".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
    }
}
