//! The appearance settings page and its swatch rows.
use super::{
    general::{choice_on, choices},
    note, tr,
};
use crate::theme::FocusHalo as _;
use crate::view::{icons, tabs};
use crate::{model::State, theme::parse as hex};
use rune::{Align, Color, Drag, El, Phase, Side, TextEdit, col, el, row};
use rune_kit::{ControlSize, Kit, TextInput};

fn group(k: &Kit) -> El {
    crate::theme::card(k)
}
const ROW_INSET: f32 = 10.0;
const ROW_GAP: f32 = 12.0;

fn control_width(k: &Kit, name: &str, width: Option<f32>) -> f32 {
    (width.unwrap_or(f32::INFINITY) - 2.0 * ROW_INSET - ROW_GAP - label_width(k, name)).min(280.0)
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
    group(k).key("appearance-bar-buttons").child(picks)
}

/// The same button colours on the welcome screen and in Flow settings.
pub(crate) fn palette_bar(s: &State, k: &Kit) -> El {
    let selected = crate::theme::button_palette(s).id;
    let follows = crate::theme::follows_glass(s);
    let mut bar = choices(k, "flow-palette", "按键颜色");
    for palette in crate::theme::FLOW_PALETTES {
        let id = palette.id;
        bar = bar.child(crate::view::tabs::swatch(
            k,
            "flow-palette",
            &format!("palette-{id}"),
            &tr(palette.name),
            palette.swatch(k.dark),
            !follows && selected == id,
            move |s| {
                s.flow_palette = id.into();
                s.onboarding.edited_look("flowPalette");
            },
        ));
    }
    bar
}

fn palette_row(s: &State, k: &Kit, width: Option<f32>) -> El {
    let count = crate::theme::FLOW_PALETTES.len();
    let minimum = tabs::swatch_strip_width(count + 1);
    let name = tr("跟随主题");
    let room = control_width(k, "按键颜色", width);
    let follows = crate::theme::follows_glass(s);
    let toggle = |s: &mut State| {
        if crate::theme::follows_glass(s) {
            s.flow_palette = s.previous_button_palette.take().unwrap_or("theme").into();
        } else {
            s.previous_button_palette = Some(crate::theme::button_palette(s).id);
            s.flow_palette = "theme".into();
        }
        s.onboarding.edited_look("flowPalette");
    };
    let follow = if room
        >= tabs::swatch_strip_width(count) + tabs::text_width(k, [name.as_str()].into_iter())
    {
        choice_on(
            k,
            "flow-palette",
            "palette-follow",
            &name,
            follows,
            false,
            toggle,
        )
    } else {
        tabs::named(
            s,
            k,
            "flow-palette",
            "palette-follow",
            &name,
            &icons::HYPERLINK,
            true,
            follows,
            false,
            toggle,
        )
    };
    let bar = palette_bar(s, k).child(follow);
    if room >= minimum {
        setting_row("按键颜色", bar, k)
    } else {
        let available = control_width(k, "颜色", width) + 18.0;
        let bar = if available < minimum {
            bar.w(available.max(48.0)).scroll_x()
        } else {
            bar
        };
        setting_row("颜色", bar, k).px(5.0).gap(4.0)
    }
}

fn mode_row(s: &State, k: &Kit, width: Option<f32>, material: bool) -> El {
    let (title, strip, prefix, selected, options) = if material {
        (
            "主题",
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
    let tight = room < tabs::swatch_strip_width(options.len());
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
            choice_on(k, strip, &key, &name, selected == mode, false, choose)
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

/// Shared theme, dark/light mode, colour swatches, custom palette trigger and glass opacity card.
pub(crate) fn colour_controls(
    s: &State,
    k: &Kit,
    compact_width: Option<f32>,
    show_palette: bool,
) -> El {
    let hidden = (s.glass_mode == "flow" && crate::theme::system_opaque(s)).then(|| {
        note("受系统的对比度或透明度设置影响，不显示玻璃和聊天背景", k)
            .px(10.0)
            .pb(6.0)
            .key("appearance-glass-note")
    });
    // The theme first; light or dark is a choice only the flowing theme has.
    let mut colours = group(k)
        .child(mode_row(s, k, compact_width, true).key("appearance-glass-row"))
        .children(hidden)
        .child(divider(k).key("appearance-glass-div"));
    if s.glass_mode == "flow" {
        colours = colours
            .child(mode_row(s, k, compact_width, false).key("appearance-theme-row"))
            .child(divider(k).key("appearance-theme-div"));
    }
    match s.glass_mode.as_str() {
        "solid" => colours = colours.child(swatches(s, k, "solid", compact_width)),
        "clay" => colours = colours.child(swatches(s, k, "clay", compact_width)),
        _ => {
            if show_palette {
                colours = colours
                    .child(palette_row(s, k, compact_width).key("appearance-palette-row"))
                    .child(divider(k).key("appearance-palette-div"));
            }
            colours = colours
                .child(swatches(s, k, "flow-0", compact_width))
                .child(divider(k).key("appearance-flow-div-1"))
                .child(swatches(s, k, "flow-1", compact_width))
                .child(divider(k).key("appearance-flow-div-2"))
                .child(
                    slider(
                        k,
                        "glass-tint",
                        "玻璃透明度",
                        s.glass_tint,
                        0.0..=100.0,
                        5.0,
                        compact_width,
                        |s| &mut s.glass_tint,
                    )
                    .key("appearance-glass-tint-row"),
                );
        }
    }
    colours
}

/// `bar`: the window has desktop shortcuts (a phone has tabs instead).
pub(super) fn appearance(s: &State, k: &Kit, compact_width: Option<f32>, bar: bool) -> El {
    let colours = colour_controls(s, k, compact_width, true);
    let section = |title: &str, card: El| {
        col()
            .w_full()
            .gap(5.0)
            .child(super::extras::heading(k, title, None))
            .child(card)
    };
    col()
        .w_full()
        .gap(16.0)
        .child(section("颜色", colours))
        .child(section("头像", super::general::avatars(s, k)))
        .children(bar.then(|| section("快捷入口", bar_buttons(s, k))))
        .child(section("功能条", super::general::selection_picks(s, k)))
        .child(section(
            "文字和界面",
            group(k)
                .child(slider(
                    k,
                    "font-size",
                    "字体大小",
                    s.font_size,
                    12.0..=18.0,
                    1.0,
                    compact_width,
                    |s| &mut s.font_size,
                ))
                .child(divider(k))
                .child(slider(
                    k,
                    "ui-size",
                    "界面大小",
                    s.ui_size_held.unwrap_or(s.ui_size),
                    crate::model::UI_SIZE_MIN..=crate::model::UI_SIZE_MAX,
                    crate::model::UI_SIZE_STEP,
                    compact_width,
                    |s| &mut s.ui_size,
                )),
        ))
}

// The house palette's colours (UI spec, Colour): primary, info, success, warning, accent,
// danger, muted.
const FLOW_PALETTE: [(&str, &str); 7] = [
    ("#3a4fd1", "靛蓝"),
    ("#4c93c9", "天蓝"),
    ("#6e8a6a", "鼠尾草"),
    ("#e0a23a", "琥珀"),
    ("#e2664b", "珊瑚"),
    ("#c23b3b", "绯红"),
    ("#6b6f76", "石板"),
];
// Papers from the same ramps: paper-50, stone-200, graphite-900, indigo-900, sage-900.
const SOLID_PALETTE: [(&str, &str); 7] = [
    ("#ffffff", "白"),
    ("#f3f1ec", "米白"),
    ("#dad6cd", "浅灰"),
    ("#1f1e1c", "石墨"),
    ("#000000", "黑"),
    ("#10175f", "藏青"),
    ("#1a2817", "墨绿"),
];
// The first column is the stored hue; the displayed colour is preferences.ts CLAY.*.ink.
const CLAY_PALETTE: [(&str, &str); 4] = [
    ("sky", "天青"),
    ("sakura", "樱粉"),
    ("mint", "薄荷"),
    ("milk", "奶灰"),
];

/// Clay hues a redeem code gives for keeps, as `theme:<hue>`: each shows once the account has it.
const CLAY_KEPT: [(&str, &str); 1] = [("wisteria", "藤紫")];

/// A kept hue's name, for whoever was given it.
pub fn kept_clay(hue: &str) -> Option<&'static str> {
    CLAY_KEPT
        .iter()
        .find(|(kept, _)| *kept == hue)
        .map(|(_, name)| *name)
}

/// The ink a clay hue is shown by (theme.rs holds the whole family).
pub fn clay_ink(hue: &str) -> Option<&'static str> {
    Some(match hue {
        "sky" => "#2f6797",
        "sakura" => "#9c3f55",
        "mint" => "#2c6e52",
        "milk" => "#57534d",
        "wisteria" => "#6b5393",
        _ => return None,
    })
}

fn choose_swatch(s: &mut State, slot: &str, colour: &str) {
    match slot {
        "solid" => s.glass_solid = colour.to_owned(),
        "clay" => s.glass_clay = colour.to_owned(),
        "flow-0" if colour.is_empty() => s.glass_colors.clear(),
        "flow-0" => {
            if s.glass_colors.is_empty() {
                s.glass_colors.push(colour.to_owned());
            } else {
                s.glass_colors[0] = colour.to_owned();
            }
        }
        "flow-1" if colour.is_empty() => s.glass_colors.truncate(1),
        "flow-1" if !s.glass_colors.is_empty() => {
            s.glass_colors.truncate(1);
            s.glass_colors.push(colour.to_owned());
        }
        _ => return,
    }
    s.onboarding.edited_look(match slot {
        "solid" => "glassSolid",
        "clay" => "glassClay",
        _ => "glassColors",
    });
}

fn swatches(s: &State, k: &Kit, slot: &'static str, compact_width: Option<f32>) -> El {
    let kept = |hue: &str| crate::view::quota::owns(s, &format!("theme:{hue}"));
    let clay: Vec<_> = CLAY_PALETTE
        .iter()
        .chain(CLAY_KEPT.iter().filter(|(hue, _)| kept(hue)))
        .copied()
        .collect();
    let (name, palette, blank, current) = match slot {
        "solid" => ("颜色", &SOLID_PALETTE[..], None, s.glass_solid.as_str()),
        "clay" => ("颜色", &clay[..], None, s.glass_clay.as_str()),
        "flow-1" => (
            "第二种颜色",
            &FLOW_PALETTE[..],
            Some("不用第二种"),
            s.glass_colors.get(1).map(String::as_str).unwrap_or(""),
        ),
        _ => (
            "玻璃颜色",
            &FLOW_PALETTE[..],
            Some("默认"),
            s.glass_colors.first().map(String::as_str).unwrap_or(""),
        ),
    };
    let custom = slot != "clay";
    let disabled = slot == "flow-1" && s.glass_colors.is_empty();
    // Fit the blank, presets and picker on the same line, with square hit areas.
    let count = (palette.len() + usize::from(blank.is_some()) + usize::from(custom)) as f32;
    let side = 20.0;
    let mut room = control_width(k, name, compact_width);
    // Keep both glass palettes aligned. Use numbered labels only where the full pair cannot fit.
    let mut label = tr(name);
    if slot.starts_with("flow-") {
        room = room.min(control_width(
            k,
            if slot == "flow-0" {
                "第二种颜色"
            } else {
                "玻璃颜色"
            },
            compact_width,
        ));
        if room < count * side + (count - 1.0) * 3.0 {
            let first = format!("{} 1", tr("颜色"));
            let second = format!("{} 2", tr("颜色"));
            room = control_width(k, &first, compact_width).min(control_width(
                k,
                &second,
                compact_width,
            ));
            label = if slot == "flow-0" { first } else { second };
        }
    }
    let tight = room < count * side + (count - 1.0) * 4.0;
    if tight {
        room += 2.0 * (ROW_INSET - 4.0) + ROW_GAP - 4.0;
    }
    let gap = ((room - count * side) / (count - 1.0))
        .floor()
        .clamp(3.0, 6.0);
    let dot = || el().size(side, side).radius(side / 2.0);
    let mut choices = row()
        .key(format!("swatches-{slot}"))
        .role("group")
        .label(tr(name))
        .gap(gap)
        .center_y();
    if let Some(label) = blank {
        let mut swatch = dot()
            .key(format!("swatch-{slot}-blank"))
            .role("button")
            .label(tr(label))
            .checked(current.is_empty())
            .focusable(!disabled)
            .focus_halo(k, crate::theme::radius::PILL)
            .disabled(disabled)
            .center()
            .border(0.5, k.c.border_muted)
            .on_press(move |s: &mut State| {
                close_colour_card(s);
                choose_swatch(s, slot, "");
            });
        swatch = if slot == "flow-0" {
            // No colour: the page's own plain ground.
            swatch.fill(k.c.page)
        } else {
            // `.glass-swatch.none`: a 2pt diagonal drawn as hard stops across the circle.
            let half = 1.0 / (side * std::f32::consts::SQRT_2);
            let ink = k.c.text_muted;
            let clear = ink.alpha(0.0);
            swatch.linear_gradient(
                135_f32.to_radians(),
                [
                    (0.0, clear),
                    (0.5 - half, clear),
                    (0.5 - half, ink),
                    (0.5 + half, ink),
                    (0.5 + half, clear),
                    (1.0, clear),
                ],
            )
        };
        swatch = swatch_state(swatch, k, side, current.is_empty(), disabled);
        choices = choices.child(swatch);
    }
    for &(colour, label) in palette {
        let shown = clay_ink(colour).unwrap_or(colour);
        let active = current.eq_ignore_ascii_case(colour);
        let swatch = dot()
            .key(format!("swatch-{slot}-{colour}"))
            .role("button")
            .label(tr(label))
            .checked(active)
            .focusable(!disabled)
            .focus_halo(k, crate::theme::radius::PILL)
            .disabled(disabled)
            .fill(hex(shown).unwrap_or(k.c.bg_accent))
            .border(0.5, k.c.border_muted)
            .on_press(move |s: &mut State| {
                if !(slot == "flow-1" && s.glass_colors.is_empty()) {
                    close_colour_card(s);
                    choose_swatch(s, slot, colour);
                }
            });
        choices = choices.child(swatch_state(swatch, k, side, active, disabled));
    }
    let custom_key = format!("custom-{slot}");
    let selected = hex(current);
    let custom_colour = selected.filter(|_| {
        !palette
            .iter()
            .any(|(colour, _)| current.eq_ignore_ascii_case(colour))
    });
    if custom {
        let key = custom_key.clone();
        let initial = if selected.is_some() {
            current
        } else {
            FLOW_PALETTE[0].0
        }
        .to_owned();
        let mut picker = dot()
            .key(format!("colour-picker-{slot}"))
            .role("button")
            .label(format!("{}：{}", tr(name), tr("自定义")))
            .checked(custom_colour.is_some())
            .focusable(!disabled)
            .focus_halo(k, crate::theme::radius::PILL)
            .disabled(disabled)
            .border(0.5, k.c.border_muted)
            .on_press(move |s: &mut State| {
                if s.edits.remove(&key).is_none() {
                    for other in SLOTS {
                        s.edits.remove(&format!("custom-{other}"));
                    }
                    let [h, sat, _] = hsv(&initial).unwrap_or_default();
                    s.picker_hs = [h, sat];
                    s.edits.insert(key.clone(), TextEdit::new(&initial));
                }
            });
        picker = if let Some(colour) = custom_colour {
            picker.fill(colour)
        } else {
            picker.linear_gradient(
                135_f32.to_radians(),
                [
                    (0.0, hex("#c23b3b").unwrap()),
                    (0.25, hex("#e0a23a").unwrap()),
                    (0.50, hex("#6e8a6a").unwrap()),
                    (0.75, hex("#4c93c9").unwrap()),
                    (1.0, hex("#3a4fd1").unwrap()),
                ],
            )
        };
        choices = choices.child(swatch_state(
            picker,
            k,
            side,
            custom_colour.is_some(),
            disabled,
        ));
    }
    let choices = if count * side + (count - 1.0) * gap > room {
        // Leave the selection and focus rings inside the scroll clip.
        choices
            .shrink()
            .min_w(0.0)
            .w(room.max(48.0))
            .padding(4.0)
            .scroll_x()
    } else {
        choices
    };
    let row = setting_row(&label, choices, k).key(format!("swatch-row-{slot}"));
    if tight { row.px(4.0).gap(4.0) } else { row }
}

/// Active ring, disabled dim, and subtle hover ring on circular colour swatches.
fn swatch_state(swatch: El, k: &Kit, side: f32, active: bool, disabled: bool) -> El {
    let swatch = if active {
        swatch.outline(1.5, 2.0, k.c.text_base)
    } else {
        swatch
    };
    if disabled {
        return swatch.dim(0.35);
    }
    let swatch = swatch.press_scale(0.94);
    if active {
        return swatch;
    }
    swatch.hover_group().child(
        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(side / 2.0)
            .outline(1.5, 2.0, k.c.border_strong)
            .group_opacity(0.0, 1.0)
            .a11y_hidden(),
    )
}

const SLOTS: [&str; 3] = ["solid", "flow-0", "flow-1"];

pub fn close_colour_card(s: &mut State) {
    for slot in SLOTS {
        s.edits.remove(&format!("custom-{slot}"));
    }
}

pub(crate) fn has_open_colour_card(s: &State) -> bool {
    open_slot(s).is_some()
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

fn open_slot(s: &State) -> Option<&'static str> {
    SLOTS
        .into_iter()
        .find(|slot| s.edits.contains_key(&format!("custom-{slot}")))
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

/// Moves one part of the open colour and shows it on the glass right away.
fn drag_colour(s: &mut State, slot: &'static str, d: &Drag, hue: bool) {
    let key = format!("custom-{slot}");
    let Some(edit) = s.edits.get_mut(&key) else {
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
    s.picker_hs = [h, sat];
    *edit = TextEdit::new(from_hsv([h, sat, v]));
    let colour = edit.text.clone();
    choose_swatch(s, slot, &colour);
}

fn knob(x: f32, y: f32) -> El {
    el().size(14.0, 14.0)
        .absolute(x - 7.0, y - 7.0)
        .radius(crate::theme::radius::PILL)
        .border(2.0, Color::WHITE)
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.35))
        .a11y_hidden()
}

/// The custom colour card, floating by the swatch that opened it.
pub(crate) fn colour_card(s: &State, k: &Kit) -> Vec<El> {
    let Some(slot) = open_slot(s) else {
        return Vec::new();
    };
    let key = format!("custom-{slot}");
    let edit = &s.edits[&key];
    let valid = hex(&edit.text).is_some();
    let [h, sat, v] = picker_hsv(&edit.text, s.picker_hs);
    let [w, fh] = FIELD;
    let pure = hex(&from_hsv([h, 1.0, 1.0])).unwrap_or(Color::WHITE);
    let field = el()
        .key("colour-field")
        .role("slider")
        .label(tr("饱和度和亮度"))
        .size(w, fh)
        .radius(crate::theme::radius::MD)
        .fill(pure)
        .child(
            el().absolute(0.0, 0.0)
                .size(w, fh)
                .radius(crate::theme::radius::MD)
                .linear_gradient(
                    std::f32::consts::FRAC_PI_2,
                    [(0.0, Color::WHITE), (1.0, Color::WHITE.alpha(0.0))],
                )
                .a11y_hidden(),
        )
        .child(
            el().absolute(0.0, 0.0)
                .size(w, fh)
                .radius(crate::theme::radius::MD)
                .linear_gradient(
                    std::f32::consts::PI,
                    [(0.0, Color::BLACK.alpha(0.0)), (1.0, Color::BLACK)],
                )
                .a11y_hidden(),
        )
        .child(knob(sat * w, (1.0 - v) * fh))
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if d.phase != Phase::Up {
                drag_colour(s, slot, d, false);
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
        .size(w, 14.0)
        .radius(crate::theme::radius::PILL)
        .linear_gradient(std::f32::consts::FRAC_PI_2, rainbow)
        .child(knob(h * w, 7.0))
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if d.phase != Phase::Up {
                drag_colour(s, slot, d, true);
                tx.instant();
            }
        });
    let edit_key = key.clone();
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
                    .on_edit(move |s: &mut State| s.edits.get_mut(&edit_key).unwrap())
                    .on_submit(move |s: &mut State, _| apply_custom(s, slot))
                    .plain()
                    .build(k),
                edit.focused,
            )
            .grow(1.0)
            .min_w(0.0)
            .key(key),
        )
        .child(
            crate::theme::Button::new(tr("应用"))
                .control_size(ControlSize::Mini)
                .disabled(!valid)
                .on_press(move |s: &mut State| apply_custom(s, slot))
                .build(k)
                .key(format!("apply-custom-{slot}")),
        );
    let close = move |s: &mut State| {
        s.edits.remove(&format!("custom-{slot}"));
    };
    vec![
        // Clicking anywhere else puts the card away, as a popover does.
        el().key("colour-card-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(close)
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
        .anchored(
            format!("colour-picker-{slot}"),
            Side::Bottom,
            Align::Center,
            8.0,
        ),
    ]
}

fn apply_custom(s: &mut State, slot: &str) {
    if slot == "flow-1" && s.glass_colors.is_empty() {
        return;
    }
    let key = format!("custom-{slot}");
    if let Some(edit) = s.edits.get(&key).filter(|edit| hex(&edit.text).is_some()) {
        let colour = edit.text.to_ascii_lowercase();
        choose_swatch(s, slot, &colour);
        s.edits.remove(&key);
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
    compact_width: Option<f32>,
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
            .child(appearance(s, &k, None, true).w_full())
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
        assert!(focused(&rt, "glass-mode-flow"));
        press(&mut rt, rune::Key::Tab);
        assert!(focused(&rt, "theme-system"));
        press(&mut rt, rune::Key::Right);
        assert_eq!(rt.state.theme_mode, "dark");
        press(&mut rt, rune::Key::Tab);
        assert!(focused(&rt, "palette-follow"));
        press(&mut rt, rune::Key::Left);
        assert_eq!(rt.state.flow_palette, "ocean");
        // The theme group is one stop: Right moves its selection, not the focus out of it.
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.set_full_keyboard_access(false);
        rt.frame(0.0);
        press(&mut rt, rune::Key::Tab);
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
        tap(&mut rt, "colour-picker-flow-0");
        assert!(rt.find("colour-card").is_some());
        tap(&mut rt, "colour-card-scrim");
        assert!(!rt.state.edits.contains_key("custom-flow-0"));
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
        tap(&mut rt, "colour-picker-flow-0");
        assert_eq!(rt.state.edits["custom-flow-0"].text, "#3a4fd1");
        rt.update(|s, _| {
            s.edits
                .get_mut("custom-flow-0")
                .unwrap()
                .replace_text("#1A2B3C")
        });
        rt.frame(0.0);
        tap(&mut rt, "apply-custom-flow-0");
        assert_eq!(rt.state.glass_colors, ["#1a2b3c"]);
        assert!(!rt.state.edits.contains_key("custom-flow-0"));
        tap(&mut rt, "colour-picker-flow-0");
        assert_eq!(rt.state.edits["custom-flow-0"].text, "#1a2b3c");
    }

    #[test]
    fn flow_colours_have_independent_slots_and_clearing_first_disables_second() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "swatch-flow-0-#4c93c9");
        tap(&mut rt, "swatch-flow-1-#c23b3b");
        for (slot, colour) in [("flow-0", "#4c93c9"), ("flow-1", "#c23b3b")] {
            tap(&mut rt, &format!("colour-picker-{slot}"));
            assert_eq!(rt.state.edits[&format!("custom-{slot}")].text, colour);
            tap(&mut rt, &format!("apply-custom-{slot}"));
            assert_eq!(rt.state.glass_colors, ["#4c93c9", "#c23b3b"]);
        }
        tap(&mut rt, "swatch-flow-0-#6e8a6a");
        assert_eq!(rt.state.glass_colors, ["#6e8a6a", "#c23b3b"]);
        tap(&mut rt, "swatch-flow-0-blank");
        tap(&mut rt, "swatch-flow-1-#c23b3b");
        assert!(rt.state.glass_colors.is_empty());
    }

    #[test]
    fn flow_buttons_and_both_glass_colours_can_be_changed_independently() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("palette-custom").is_none());
        for p in crate::theme::FLOW_PALETTES {
            tap(&mut rt, &format!("palette-{}", p.id));
            assert!(rt.find("swatches-flow-0").is_some());
            assert!(rt.find("swatches-flow-1").is_some());
            tap(&mut rt, "swatch-flow-0-#4c93c9");
            tap(&mut rt, "swatch-flow-1-#c23b3b");
            assert_eq!(rt.state.flow_palette, p.id);
            let light = crate::theme::flow_light(&rt.state).unwrap();
            for next in crate::theme::FLOW_PALETTES {
                tap(&mut rt, &format!("palette-{}", next.id));
                assert_eq!(rt.state.glass_colors, ["#4c93c9", "#c23b3b"]);
                assert_eq!(crate::theme::flow_light(&rt.state), Some(light));
                for dark in [false, true] {
                    assert_eq!(
                        crate::theme::with_system(&rt.state, dark).c.bg_accent,
                        next.swatch(dark)
                    );
                }
            }
            tap(&mut rt, "swatch-flow-0-blank");
            assert!(rt.state.glass_colors.is_empty());
            assert_eq!(rt.state.flow_palette, "ocean");
        }
        for mode in ["solid", "clay"] {
            tap(&mut rt, &format!("glass-mode-{mode}"));
            assert!(rt.find("flow-palette").is_none());
        }
        tap(&mut rt, "glass-mode-flow");
        assert_eq!(rt.state.flow_palette, "ocean");
        assert!(rt.find("swatches-flow-0").is_some());
    }

    #[test]
    fn following_the_theme_tracks_only_the_first_glass_colour() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "palette-follow");
        assert!(crate::theme::follows_glass(&rt.state));
        tap(&mut rt, "palette-mulberry");
        tap(&mut rt, "swatch-flow-0-#4c93c9");
        tap(&mut rt, "swatch-flow-1-#c23b3b");
        let accent = |s: &State| crate::theme::for_state(s).c.bg_accent;
        let fixed = accent(&rt.state);
        tap(&mut rt, "palette-follow");
        assert_eq!(accent(&rt.state), hex("#4c93c9").unwrap());
        tap(&mut rt, "swatch-flow-1-#6e8a6a");
        assert_eq!(accent(&rt.state), hex("#4c93c9").unwrap());
        tap(&mut rt, "swatch-flow-0-#e0a23a");
        assert_eq!(accent(&rt.state), hex("#e0a23a").unwrap());
        tap(&mut rt, "palette-follow");
        assert_eq!(accent(&rt.state), fixed);
        assert_eq!(rt.state.glass_colors, ["#e0a23a", "#6e8a6a"]);
        tap(&mut rt, "palette-follow");
        tap(&mut rt, "swatch-flow-0-blank");
        assert_eq!(
            accent(&rt.state),
            crate::theme::FLOW_PALETTES[0].swatch(false)
        );
        tap(&mut rt, "swatch-flow-0-#c23b3b");
        assert_eq!(accent(&rt.state), hex("#c23b3b").unwrap());
        tap(&mut rt, "palette-ocean");
        tap(&mut rt, "swatch-flow-0-#e0a23a");
        assert_eq!(
            accent(&rt.state),
            crate::theme::FLOW_PALETTES[3].swatch(false)
        );
        assert_eq!(rt.state.glass_colors, ["#e0a23a"]);
    }

    #[test]
    fn default_buttons_follow_only_the_primary_swatch_in_every_light_mode() {
        let mut s = State::default();
        assert!(crate::theme::follows_glass(&s));
        for id in ["auto", "theme", "custom"] {
            s.flow_palette = id.into();
            for first in FLOW_PALETTE.iter().map(|(v, _)| *v).chain(["#7A26D9"]) {
                for second in FLOW_PALETTE.iter().map(|(v, _)| *v).chain([""]) {
                    choose_swatch(&mut s, "flow-0", first);
                    choose_swatch(&mut s, "flow-1", second);
                    for dark in [true, false] {
                        let k = crate::theme::with_system(&s, dark);
                        assert_eq!(k.c.bg_accent, hex(first).unwrap());
                        assert_eq!(k.dark, dark);
                    }
                }
            }
            choose_swatch(&mut s, "flow-0", "");
            for dark in [true, false] {
                assert_eq!(
                    crate::theme::with_system(&s, dark).c.bg_accent,
                    crate::theme::FLOW_PALETTES[0].swatch(dark)
                );
            }
        }
    }

    #[test]
    fn the_theme_row_says_when_a_system_setting_hides_the_glass() {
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
        assert!(!said(&mut rt), "a solid theme looks as chosen");
        tap(&mut rt, "glass-mode-flow");
        assert!(said(&mut rt));
        rt.set_system_reduced_transparency(false);
        assert!(!said(&mut rt));
    }

    #[test]
    fn each_material_remembers_its_own_preset_when_reselected() {
        let mut rt = Runtime::new(
            State::default(),
            view,
            (820.0, 1500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "theme-dark");
        tap(&mut rt, "swatch-flow-0-#c23b3b");
        tap(&mut rt, "swatch-flow-1-#e0a23a");
        for (mode, choices) in [("solid", &SOLID_PALETTE[..]), ("clay", &CLAY_PALETTE[..])] {
            let key = format!("glass-mode-{mode}");
            tap(&mut rt, &key);
            for (colour, _) in choices {
                tap(&mut rt, &format!("swatch-{mode}-{colour}"));
                let expected = crate::theme::for_state(&rt.state);
                for leave in [false, true] {
                    if leave {
                        tap(&mut rt, "glass-mode-flow");
                    }
                    tap(&mut rt, &key);
                    let k = crate::theme::for_state(&rt.state);
                    assert_eq!(k.c.page, expected.c.page, "{mode} {colour}");
                    assert_eq!(k.c.bg_accent, expected.c.bg_accent);
                }
            }
        }
        tap(&mut rt, "glass-mode-flow");
        assert_eq!(rt.state.theme_mode, "dark");
        assert_eq!(rt.state.glass_colors, ["#c23b3b", "#e0a23a"]);
    }

    #[test]
    fn starting_on_white_or_black_preserves_the_hue_chosen_before_saturation() {
        for paper in ["#ffffff", "#000000", "#808080"] {
            let mut rt = Runtime::new(
                State {
                    glass_mode: "solid".into(),
                    glass_solid: paper.into(),
                    ..Default::default()
                },
                view,
                (820.0, 1500.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            tap(&mut rt, "colour-picker-solid");
            tap(&mut rt, "colour-hue");
            assert_eq!(rt.state.glass_solid, paper);
            tap(&mut rt, "colour-field");
            let [hue, sat, v] = hsv(&rt.state.glass_solid).unwrap();
            assert!(
                (hue - 0.5).abs() < 0.02 && sat > 0.45 && v > 0.45,
                "{paper} {:?}",
                rt.state.glass_solid
            );
        }
    }

    #[test]
    fn material_switch_keeps_flow_colours_and_clay_uses_named_hues() {
        let state = State {
            glass_colors: vec!["#4c93c9".into(), "#c23b3b".into()],
            ..State::default()
        };
        let mut rt = Runtime::new(state, view, (820.0, 1500.0), Env::new(false, 1.0));
        rt.frame(0.0);
        tap(&mut rt, "glass-mode-solid");
        assert_eq!(rt.state.glass_solid, "#ffffff");
        tap(&mut rt, "swatch-solid-#10175f");
        assert_eq!(rt.state.glass_solid, "#10175f");
        tap(&mut rt, "glass-mode-clay");
        tap(&mut rt, "swatch-clay-sakura");
        assert_eq!(rt.state.glass_clay, "sakura");
        assert_eq!(rt.state.glass_colors, ["#4c93c9", "#c23b3b"]);
    }

    #[test]
    fn a_clay_hue_the_account_keeps_joins_the_palette() {
        let state = State {
            glass_mode: "clay".into(),
            ..State::default()
        };
        let mut rt = Runtime::new(state, view, (820.0, 1500.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("swatch-clay-sky").is_some());
        assert!(rt.find("swatch-clay-wisteria").is_none());
        rt.update(|s, _| {
            s.boot = serde_json::json!({"entitlements":{"items":["theme:wisteria"]}});
        });
        tap(&mut rt, "swatch-clay-wisteria");
        assert_eq!(rt.state.glass_clay, "wisteria");
        let kit = crate::theme::for_state(&rt.state);
        assert_eq!(kit.c.layer_01, hex("#f5f2fb").unwrap());
        assert_eq!(kit.c.page, hex("#f2f0f7").unwrap());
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
}
