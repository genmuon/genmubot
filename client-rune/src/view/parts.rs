//! The small pieces more than one screen draws: Spinner, ThinkingDots, ProgressBar,
//! StatGroup, Tooltip, Toast, Slider, Textarea, ResizeHandle and Scrollbar.
use crate::theme::FocusHalo as _;
use rune::{Color, Cycle, Drag, Easing, El, Icon, LoopSpec, Phase, Spring, TextEdit};
use rune::{col, el, row, text};
use rune_kit::Kit;

use crate::model::State;
use crate::theme::{font, line, tnum};

/// --ui-motion-fast: hover and colour, 160ms.
pub(crate) fn fast() -> Spring {
    Spring::from_motion(0.16, 0.0)
}

/// Where an arc that stands for a share runs, in radians, so that its round caps end on `from`
/// and `to`: a cap reaches half a `line` past the end of its stroke, which on a ring `r` wide
/// reads as several percent more than the figure. A share too small for two caps keeps one dot
/// at its start.
pub fn capped_arc(from: f32, to: f32, line: f32, r: f32) -> (f32, f32) {
    let trim = line / 2.0 / r;
    let start = from + trim;
    (start, (to - trim).max(start + 1e-3))
}

static RING: Icon = Icon {
    name: "gm-spinner-ring",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="2" fill="none"/>"#,
};
static ARC: Icon = Icon {
    name: "gm-spinner-arc",
    view: 16.0,
    body: r#"<path d="M8 2A6 6 0 0 1 13.258 10.89" stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none"/>"#,
};

/// Spinner.tsx: a ring turning every 900ms in the accent's ink (flow.css `.ui-spin`), which reads
/// on a pale glass card where the accent fill fades out, sized like an icon (14, 16, 20). Hidden
/// from readers; the caller's status says what is loading. Reduced motion holds it still (the
/// loop's first pose).
pub fn spinner(k: &Kit, size: f32) -> El {
    let ink = k.c.text_accent;
    el().size(size, size)
        .a11y_hidden()
        .child(
            rune::icon(&RING, size)
                .absolute(0.0, 0.0)
                .color(ink)
                .opacity(0.2),
        )
        .child(
            rune::icon(&ARC, size)
                .absolute(0.0, 0.0)
                .color(ink)
                .looping(LoopSpec::rotation(0.9)),
        )
}

/// Use the taller of the two translated captions, including any wrapped lines.
/// Only the current caption is painted or announced. A longer server error can grow.
pub(super) fn read_status(
    k: &Kit,
    [loading, missing]: [&str; 2],
    error: Option<&str>,
    action: Option<El>,
) -> El {
    let waiting = action.is_none();
    let caption = |message: String, visible: bool, color| {
        let label = text(message)
            .grid_cell(0)
            .min_w(0.0)
            .font(font(k, 12.0, 400.0).lh(line(k, 16.8)))
            .color(color)
            .wrap_anywhere();
        if visible {
            label
        } else {
            label.opacity(0.0).a11y_hidden()
        }
    };
    let labels = el()
        .equal_columns(1)
        .min_w(0.0)
        .grow(1.0)
        .center_y()
        .child(caption(super::tr(loading), waiting, k.c.text_muted))
        .child(caption(
            super::tr(missing),
            !waiting && error.is_none(),
            k.c.text_muted,
        ))
        .children(error.map(|message| caption(message.to_owned(), true, k.c.danger.fg)));
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(labels)
        .child(action.unwrap_or_else(|| el().size(28., 28.).center().child(spinner(k, 14.))))
}

/// Apple's activity indicator: eight spokes round a hole, the lead one solid and the rest
/// fading behind it.
static SPOKES: Icon = Icon {
    name: "gm-activity-spokes",
    view: 16.0,
    body: r#"<line x1="8.00" y1="4.40" x2="8.00" y2="1.40" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="1.00"/>
        <line x1="10.55" y1="5.45" x2="12.67" y2="3.33" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="0.23"/>
        <line x1="11.60" y1="8.00" x2="14.60" y2="8.00" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="0.34"/>
        <line x1="10.55" y1="10.55" x2="12.67" y2="12.67" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="0.45"/>
        <line x1="8.00" y1="11.60" x2="8.00" y2="14.60" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="0.56"/>
        <line x1="5.45" y1="10.55" x2="3.33" y2="12.67" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="0.67"/>
        <line x1="4.40" y1="8.00" x2="1.40" y2="8.00" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="0.78"/>
        <line x1="5.45" y1="5.45" x2="3.33" y2="3.33" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-opacity="0.89"/>"#,
};

/// A Bot at work, in a row of text: [`SPOKES`] in the accent's ink at full strength, turning once
/// a second. Hidden from readers; reduced motion holds it still.
pub(crate) fn activity(k: &Kit, size: f32) -> El {
    rune::icon(&SPOKES, size)
        .color(k.c.text_accent)
        .a11y_hidden()
        .looping(LoopSpec::rotation(1.0))
}

/// A thinking dot's hop: up 4pt at 40% of the 1.6s scene and down again by 53%.
static HOP: [[f32; 2]; 5] = [[0.0, 0.0], [0.2, 0.0], [0.4, 1.0], [0.53, 0.0], [1.0, 0.0]];
/// The same keyframes' opacity.
static GLOW: [(f32, f32); 6] = [
    (0.0, 0.35),
    (0.2, 0.6),
    (0.4, 1.0),
    (0.53, 0.8),
    (0.66, 0.35),
    (1.0, 0.35),
];
/// `[data-nap]`: the cat's z's rise 3pt and brighten at 45% of 2.4s.
static NAP_HOP: [[f32; 2]; 3] = [[0.0, 0.0], [0.45, 1.0], [1.0, 0.0]];
static NAP_GLOW: [(f32, f32); 3] = [(0.0, 0.2), (0.45, 1.0), (1.0, 0.2)];

/// ThinkingDots: three 6pt accent squares (corner 2, gap 5, 20 tall) hopping one after another,
/// 160ms apart, or the cat's three z's. Rune scales uniformly, so the squash and stretch is left
/// out; the hop and the glow are kept. Reduced motion shows them still.
pub(crate) fn thinking_dots(k: &Kit, nap: bool, reduced: bool) -> El {
    let accent = k.c.text_accent;
    let (period, delay, lift) = if nap {
        (2.4, 0.5, 3.0)
    } else {
        (1.6, 0.16, 4.0)
    };
    let mut dots = row()
        .key(if nap { "thinking-nap" } else { "thinking-dots" })
        .h(20.0)
        .gap(if nap { 3.0 } else { 5.0 })
        .center_y()
        .a11y_hidden();
    for i in 0..3 {
        let (mark, height) = if nap {
            (
                text("z")
                    .font(font(k, 14.0, 600.0))
                    .color(accent)
                    .key(format!("dot-{i}")),
                line(k, 14.0) * 1.4,
            )
        } else {
            (
                el().key(format!("dot-{i}"))
                    .size(6.0, 6.0)
                    .radius(crate::theme::radius::PILL)
                    .fill(accent),
                6.0,
            )
        };
        if reduced {
            dots = dots.child(mark);
            continue;
        }
        let mark = mark.cycle(Cycle {
            period,
            phase: i as f32 * delay / period,
            stops: if nap { &NAP_GLOW } else { &GLOW },
            still: 1.0,
            fps: 30.0,
        });
        let hop = LoopSpec {
            delay: f64::from(i as f32 * delay),
            ..LoopSpec::slide(f64::from(period), [0.0, 0.0], [0.0, -lift / height])
                .easing(Easing::Piecewise(if nap { &NAP_HOP } else { &HOP }))
        };
        dots = dots.child(el().child(mark).looping(hop));
    }
    dots
}

/// One character's turn under the light: bright as the band reaches it, then back to muted.
static SHIMMER: [(f32, f32); 4] = [(0.0, 0.5), (0.06, 1.0), (0.14, 0.5), (1.0, 0.5)];

/// Text Shimmer: a band of light crosses a short line left to right, one character after
/// another, then rests until the next pass 2.2s later. Reduced motion shows the plain line, and
/// so does increased contrast: letters at rest are see-through. A screen reader hears the row's
/// label instead.
pub(crate) fn shimmer(k: &Kit, line: &str, reduced: bool, room: f32) -> El {
    let face = font(k, 12.0, 400.0);
    let plain = || text(line).font(face).truncate().a11y_hidden();
    if reduced || k.is_increased_contrast() {
        return plain().color(k.c.text_muted);
    }
    let count = line.chars().count().max(1) as f32;
    let light = |i: usize| Cycle {
        period: 2.2,
        phase: i as f32 / count * 0.55,
        stops: &SHIMMER,
        still: 0.5,
        fps: 30.0,
    };
    // Moving letters have to fit as a unit. Let the text engine handle long lines
    // in one run so it can keep the kerning and put an ellipsis at a glyph boundary.
    let mut lit = row().key("shimmer").a11y_hidden();
    let mut left = room;
    for (i, c) in line.chars().enumerate() {
        let letter = c.to_string();
        let width = if c == ' ' {
            face.size * 0.28
        } else {
            rune::text::measure(&letter, &[], face, None).0
        };
        left -= width;
        if left < 0.0 {
            return plain().key("shimmer").color(k.c.text_base).cycle(light(0));
        }
        lit = lit.child(if c == ' ' {
            el().w(width)
        } else {
            text(letter).font(face).color(k.c.text_base).cycle(light(i))
        });
    }
    lit
}

/// Keep the same three looks and animation phases during a launch.
pub(super) fn bot_dots(s: &State, k: &Kit, reduced: bool) -> El {
    const SIZE: f32 = 40.0;
    static BOTS: std::sync::OnceLock<[serde_json::Value; 3]> = std::sync::OnceLock::new();
    let bots = BOTS.get_or_init(|| std::array::from_fn(|_| super::bot_avatar::random_look()));
    row()
        .key("startup-bots")
        .role("status")
        .label(crate::theme::tr("正在启动 Genmubot…"))
        .gap(8.0)
        .center_y()
        .children(bots.iter().enumerate().map(|(i, bot)| {
            let bot = crate::art::startup_avatar(s, bot, SIZE, k.dark, i);
            if reduced {
                return bot;
            }
            el().child(bot).looping(LoopSpec {
                delay: 0.16 * i as f64,
                ..LoopSpec::slide(1.6, [0.0, 0.0], [0.0, -12.0 / SIZE])
                    .easing(Easing::Piecewise(&HOP))
            })
        }))
}

/// A progress bar: a 6pt groove with a rounded fill lit from above.
/// `value` is 0–1; the tone is the accent, or the warning or danger ink.
pub fn progress(k: &Kit, value: f32, tone: Color, label: String) -> El {
    let value = value.clamp(0.0, 1.0);
    crate::theme::groove(k, row())
        .role("progressbar")
        .label(label)
        .range_value(f64::from(value * 100.0).round(), 0.0, 100.0)
        .w_full()
        .h(6.0)
        .radius(crate::theme::radius::PILL)
        .child(
            crate::theme::groove_fill(k, el(), tone)
                .w_frac(value)
                .frame_motion(rune::Curve::tween(0.22, rune::Easing::EASE_OUT))
                .h_full()
                .radius(crate::theme::radius::PILL),
        )
}

/// Lines of text in a card of their own, split by hairlines, so a list never sits bare on a
/// dialog. `shown` rows show and the rest scroll; end it in a half, which says there is more.
#[track_caller]
pub(crate) fn list_box(k: &Kit, key: &str, shown: f32, lines: impl IntoIterator<Item = El>) -> El {
    crate::theme::card(k).child(list_body(k, key, shown, lines))
}

/// A bounded list inside a card that also carries a heading.
#[track_caller]
pub(crate) fn list_body(k: &Kit, key: &str, shown: f32, lines: impl IntoIterator<Item = El>) -> El {
    let list = col()
        .key(key)
        .role("list")
        .w_full()
        .max_h(shown * 33.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });
    let rows = lines
        .into_iter()
        .map(|line| line.w_full().min_h(32.0).px(10.0));
    dialog_scroll(k, super::panels::list_rows(k, list, rows)).clip_rounded(crate::theme::radius::MD)
}

/// A tooltip: a raised surface, 6 by 8 inside, caption type in tabular figures, with the
/// soft drop shadow under `ui-raise`.
pub(crate) fn tooltip(k: &Kit, content: El) -> El {
    crate::theme::raise(k, col())
        .px(8.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .gap(2.0)
        .fill(k.c.bg_base)
        .shadow(6.0, 20.0, Color::BLACK.alpha(0.16))
        .child(content)
}

/// A danger toast: the danger ink on a red-tinted raised surface, 13pt, 6 by 12 inside,
/// with an X to close it. It only draws itself; the caller places it above the composer.
pub(crate) fn toast(k: &Kit, key: &str, message: &str, close: impl Fn(&mut State) + 'static) -> El {
    toast_toned(k, key, message, true, None, close)
}

/// Only a chat toast has a Bot context. Other forms keep their own recovery actions.
pub(super) fn problem_toast(
    s: &State,
    k: &Kit,
    key: &str,
    message: &str,
    close: impl Fn(&mut State) + 'static,
) -> El {
    let bot = s
        .selected
        .as_deref()
        .and_then(|id| s.bots.iter().find(|b| b["id"] == id));
    let action = if s.panel.is_none() {
        super::notice::recovery_button(s, k, message, bot, None)
    } else {
        None
    };
    toast_toned(k, key, message, true, action, close)
}

/// A toast that is news, not a failure: the plain raised paper and ink, read out politely.
pub(crate) fn toast_plain(
    k: &Kit,
    key: &str,
    message: &str,
    close: impl Fn(&mut State) + 'static,
) -> El {
    toast_toned(k, key, message, false, None, close)
}

pub(super) fn toast_toned(
    k: &Kit,
    key: &str,
    message: &str,
    danger: bool,
    action: Option<El>,
    close: impl Fn(&mut State) + 'static,
) -> El {
    let message = genmubot_client_core::i18n::t_server(message);
    let (paper, ink) = if danger {
        (
            crate::theme::mix_oklab(k.c.bg_base, k.c.danger.bg, 0.76),
            crate::theme::danger(k),
        )
    } else {
        (crate::theme::raised_fill(k), k.c.text_base)
    };
    crate::theme::raise(k, row())
        .key(key)
        .role(if danger { "alert" } else { "status" })
        .label(message.clone())
        .max_w(520.0)
        .gap(6.0)
        .pl(12.0)
        .pr(6.0)
        .py(6.0)
        .radius(crate::theme::radius::MD)
        .center_y()
        .justify_between()
        .fill(paper)
        .shadow(12.0, 32.0, Color::BLACK.alpha(0.18))
        .child(
            text(message)
                .font(font(k, 13.0, 400.0))
                .color(ink)
                // Sized by its words: a grown text starts from nothing, and in the centred
                // column the toast then shrank to one character a line. Words wider than the
                // toast give way and wrap, so the X stays inside (shrink() resets min_w).
                .shrink()
                .min_w(0.0)
                .wrap_anywhere()
                .a11y_hidden(),
        )
        // The words give way, never the keys: in a narrow pane a key's own words broke letter by
        // letter.
        .child(
            row()
                .shrink_by(0.0)
                .gap(6.0)
                .center_y()
                .children(action)
                .child(super::icon_button_corner(
                    format!("{key}-close"),
                    crate::theme::tr("关闭提示"),
                    &super::icons::X,
                    28.0,
                    crate::theme::radius::XS,
                    k,
                    close,
                )),
        )
}

/// A slider: a 6pt well with the passed part in the accent (a 1px light on top) and a 16 × 20
/// raised key carrying a 2 × 8 accent line. The key is twice the inset wide, so it sits where
/// the pointer is. Ticks are 2pt points, the passed ones in `ui-on-accent`. While held the
/// fill and key follow the pointer; at rest they glide at `--ui-motion-fast`.
pub(crate) struct Slider {
    pub key: String,
    pub label: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub width: f32,
    pub value_text: String,
    /// A point at every this many, from the first at or past `min`; `None` draws none.
    pub ticks: Option<f32>,
    pub disabled: bool,
}

const THUMB: f32 = 16.0;

/// A stepped scale may have no known position until the first gesture. During
/// the gesture the thumb follows the pointer while the caption previews a stop.
pub(crate) struct LevelTrack {
    pub inset: f32,
    pub position: Option<f32>,
    pub dragging: bool,
    pub cancel: fn(&mut State),
}

impl Slider {
    /// `change` follows the key while it is held; `commit` runs once, on release or a key press.
    pub fn build(
        self,
        k: &Kit,
        change: impl Fn(&mut State, f32) + Clone + 'static,
        commit: impl Fn(&mut State, f32) + Clone + 'static,
    ) -> El {
        self.track(k, None, change, commit)
    }

    pub fn track(
        self,
        k: &Kit,
        levels: Option<LevelTrack>,
        change: impl Fn(&mut State, f32) + Clone + 'static,
        commit: impl Fn(&mut State, f32) + Clone + 'static,
    ) -> El {
        let Self {
            min,
            max,
            step,
            width,
            value,
            ..
        } = self;
        let stepped = levels.is_some();
        let dragging = levels.as_ref().is_some_and(|track| track.dragging);
        let position = levels.as_ref().map_or(Some(value), |track| track.position);
        let defined = position.is_some();
        let inset = levels.as_ref().map_or(THUMB / 2.0, |track| track.inset);
        let travel = width - 2.0 * inset;
        let pad = inset - THUMB / 2.0;
        let slide = if stepped {
            Spring::from_motion(0.24, 0.0)
        } else {
            fast()
        };
        let at = if max > min {
            ((position.unwrap_or(min) - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let position_at = move |x: f32| min + ((x - inset) / travel).clamp(0.0, 1.0) * (max - min);
        let quantize =
            move |x: f32| (min + ((position_at(x) - min) / step).round() * step).clamp(min, max);
        let preview = move |x: f32| if stepped { position_at(x) } else { quantize(x) };
        let (step_change, step_commit) = (change.clone(), commit.clone());
        let (limit_change, limit_commit) = (change.clone(), commit.clone());
        let mut e = el()
            .key(self.key)
            .role("slider")
            .label(self.label)
            .focusable(!self.disabled)
            .disabled(self.disabled)
            .range_value(f64::from(value), f64::from(min), f64::from(max))
            .range_step(f64::from(step))
            .a11y_value(self.value_text)
            .size(width, 24.0)
            .focus_halo(k, crate::theme::radius::MD)
            .child(
                crate::theme::groove(k, el())
                    .size(width - 2.0 * pad, 6.0)
                    .absolute(pad, 9.0)
                    .radius(crate::theme::radius::PILL)
                    .a11y_hidden(),
            )
            .children(defined.then(|| {
                let fill = crate::theme::groove_fill(k, el(), k.c.bg_accent)
                    .key("fill")
                    .animated_changes()
                    .transition(rune::Transition::none())
                    .size(THUMB / 2.0 + at * travel, 6.0)
                    .absolute(pad, 9.0)
                    .radius(crate::theme::radius::PILL)
                    .motion(slide)
                    .a11y_hidden();
                crate::theme::accent_edge(k, fill)
            }));
        if let Some(every) = self.ticks.filter(|every| *every > 0.0 && max > min) {
            let first = (min / every).ceil() * every;
            let count = ((max - first) / every).floor() as usize;
            for tick in 0..=count {
                let share = (first + tick as f32 * every - min) / (max - min);
                let r = if stepped { 2.0 } else { 1.0 };
                e = e.child(
                    el().size(2.0 * r, 2.0 * r)
                        .radius(crate::theme::radius::PILL)
                        .absolute(inset + share * travel - r, 12.0 - r)
                        .fill(if defined && share <= at + 1e-4 {
                            k.c.knob_on
                        } else {
                            k.c.text_muted
                        })
                        .a11y_hidden(),
                );
            }
        }
        if stepped && defined {
            let radius = if dragging { 12.0 } else { 9.0 };
            e = e.child(
                crate::theme::knob(k, Color::WHITE)
                    .key("thumb")
                    .animated_changes()
                    .transition(rune::Transition::none())
                    .size(2.0 * radius, 2.0 * radius)
                    .absolute(inset + at * travel - radius, 12.0 - radius)
                    .radius(crate::theme::radius::PILL)
                    .center()
                    .motion(slide)
                    .child(crate::theme::knob_mark(k).size(7.0, 7.0))
                    .a11y_hidden(),
            );
        } else if !stepped {
            e = e.child(
                crate::theme::knob(k, crate::theme::neutral_25(k))
                    .key("thumb")
                    .animated_changes()
                    .transition(rune::Transition::none())
                    .size(THUMB, 20.0)
                    .absolute(at * travel, 2.0)
                    .radius(crate::theme::radius::SM)
                    .center()
                    .motion(fast())
                    .child(crate::theme::knob_mark(k).size(2.0, 8.0))
                    .a11y_hidden(),
            );
        }
        if self.disabled {
            return e.opacity(0.45);
        }
        let (drag_change, drag_commit) = (change, commit);
        e.on_step(move |s: &mut State, steps, _| {
            let next = if defined {
                (value + steps as f32 * step).clamp(min, max)
            } else if steps < 0 {
                max
            } else {
                min
            };
            step_change(s, next);
            step_commit(s, next);
        })
        .on_step_limit(move |s: &mut State, maximum, _| {
            let next = if maximum { max } else { min };
            limit_change(s, next);
            limit_commit(s, next);
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                // A click glides to its stop. Once the pointer moves, track it exactly.
                d.data = value;
                drag_change(s, preview(d.x));
            }
            Phase::Move => {
                drag_change(s, preview(d.x));
                tx.instant();
            }
            Phase::Up if d.cancelled() => {
                if let Some(track) = &levels {
                    (track.cancel)(s)
                } else {
                    drag_change(s, d.data)
                }
            }
            Phase::Up => drag_commit(s, quantize(d.x)),
        })
    }
}

type EditFn = Box<dyn for<'a> Fn(&'a mut State) -> &'a mut TextEdit>;
type ChangeFn = Box<dyn Fn(&mut State, &mut rune::Tx)>;

/// Input.css `.ui-textarea`: the well every field sits in, the text 8 by 10 inside at line height
/// 1.6, two lines tall to start and growing with what is typed until `max_rows`, then scrolling.
/// A length limit adds a 24pt foot under a 1px line with the count, red once over.
/// Enter starts a new line.
pub struct Textarea {
    edit: TextEdit,
    label: String,
    placeholder: String,
    rows: usize,
    max_rows: usize,
    disabled: bool,
    invalid: bool,
    limit: Option<usize>,
    on_edit: Option<EditFn>,
    on_change: Option<ChangeFn>,
}

impl Textarea {
    pub fn new(edit: &TextEdit) -> Self {
        Self {
            edit: edit.clone(),
            label: String::new(),
            placeholder: String::new(),
            rows: 2,
            max_rows: 14,
            disabled: false,
            invalid: false,
            limit: None,
            on_edit: None,
            on_change: None,
        }
    }
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }
    /// At least `rows` lines tall.
    pub fn rows(mut self, rows: usize) -> Self {
        self.rows = rows.max(1);
        self.max_rows = self.max_rows.max(self.rows);
        self
    }
    pub fn secure(mut self) -> Self {
        self.edit.set_secure(true);
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    /// Drawn as [`super::field::state`] finds the field called `key`.
    pub fn asked(mut self, s: &State, key: &str) -> Self {
        self.invalid = super::field::state(s, key, &self.edit).invalid;
        self
    }
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
    pub fn on_edit(
        mut self,
        f: impl for<'a> Fn(&'a mut State) -> &'a mut TextEdit + 'static,
    ) -> Self {
        self.on_edit = Some(Box::new(f));
        self
    }
    pub fn on_change(mut self, f: impl Fn(&mut State, &mut rune::Tx) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }
    fn field(&mut self, k: &Kit) -> El {
        let ink = k.c.text_base;
        let style = font(k, 13.0, 400.0).lh(line(k, 13.0) * 1.6);
        let name = if self.label.is_empty() {
            self.placeholder.clone()
        } else {
            self.label.clone()
        };
        let mut field = rune::text_input(&self.edit, style)
            .key("input")
            .w_full()
            .color(ink)
            .placeholder(self.placeholder.clone(), k.c.text_muted)
            .caret(ink, k.selection())
            .label(name)
            .disabled(self.disabled);
        if !self.disabled {
            let changed = self.on_change.take().map(std::rc::Rc::new);
            if let Some(f) = self.on_edit.take() {
                let f = std::rc::Rc::new(f);
                let (line, typing) = (f.clone(), changed.clone());
                field = field.on_edit(move |s: &mut State| f(s));
                // Rune's own Return submits a paragraph; here it is a new line.
                field = field.on_input_key(move |s: &mut State, event, tx| {
                    let plain =
                        event.key == rune::Key::Enter && !event.mods.cmd && !event.mods.ctrl;
                    if !plain || line(s).preedit().is_some() {
                        return false;
                    }
                    line(s).insert("\n");
                    if let Some(typing) = &typing {
                        typing(s, tx);
                    }
                    true
                });
            }
            if let Some(f) = changed {
                field = field.on_input_change(move |s: &mut State, tx| f(s, tx));
            }
        }
        field
    }

    /// A writing surface in an existing card. The whole blank area accepts a click.
    pub(super) fn document(mut self, k: &Kit) -> El {
        let field = self.field(k);
        let body = col()
            .role("textbox")
            .w_full()
            .grow(1.0)
            .min_h(line(k, 13.0) * 1.6)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(field.grow(1.0));
        if self.disabled {
            body.opacity(0.45)
        } else {
            body
        }
    }

    pub fn build(mut self, k: &Kit) -> El {
        let field = self.field(k);
        let body =
            col()
                .w_full()
                .px(9.0)
                .py(8.0)
                .child(rune::auto_grow(field, self.rows, self.max_rows));
        let mut shell = col().role("textbox").w_full().child(body);
        if let Some(limit) = self.limit {
            let used = self.edit.text.chars().count();
            let foot = row()
                .key("foot")
                .w_full()
                .min_h(24.0)
                .px(10.0)
                .center_y()
                .justify_end()
                .child(
                    text(format!("{used}\u{2003}{limit}"))
                        .key("count")
                        .font(tnum(font(k, 12.0, 400.0)))
                        .color(if used > limit {
                            crate::theme::danger(k)
                        } else {
                            k.c.text_muted
                        }),
                );
            shell = shell
                .child(
                    el().h(1.0)
                        .w_full()
                        .fill(crate::theme::separator(k))
                        .a11y_hidden(),
                )
                .child(foot);
        }
        let state = crate::theme::Field::new(self.edit.focused && !self.disabled)
            .invalid(self.invalid && !self.disabled);
        let shell = crate::theme::well_state(k, shell, state);
        if self.disabled {
            shell.opacity(0.45)
        } else {
            shell
        }
    }
}

/// A resize handle: a 4 × 40 bar centred on the edge, clear at rest and the accent while the
/// handle is pointed at, held or focused from the keyboard. `axis_x` is a left–right pull.
pub(crate) fn resize_bar(k: &Kit, axis_x: bool, held: bool) -> El {
    let (w, h) = if axis_x { (4.0, 40.0) } else { (40.0, 4.0) };
    let line = crate::theme::accent_line(k, k.c.bg_accent);
    let bar = el()
        .size(w, h)
        .radius(crate::theme::radius::PILL)
        .fill(line)
        .a11y_hidden();
    let bar = if held {
        bar
    } else {
        bar.group_opacity(0.0, 1.0)
    };
    // The keyboard ring fills the bar: 2pt inward on a 4pt bar.
    el().size(w, h).child(bar.absolute(0.0, 0.0)).child(
        el().size(w, h)
            .absolute(0.0, 0.0)
            .radius(crate::theme::radius::PILL)
            .focus_ring(2.0, -2.0, line)
            .a11y_hidden(),
    )
}

/// How far a scroll view's content keeps off its right edge: the thumb runs 2–6pt in.
pub const SCROLL_ROOM: f32 = 8.0;

/// Scrollbar: no arrows and no track, a 4pt thumb in ink-3 at 28% that turns the
/// accent under the pointer. The viewport's right padding becomes [`SCROLL_ROOM`], so nothing
/// sits under the thumb.
#[track_caller]
pub fn scrollbar(k: &Kit, viewport: El) -> El {
    bare_scrollbar(k, viewport.pr(SCROLL_ROOM))
}

/// [`scrollbar`] for a viewport that keeps its own right padding, its content already clear of
/// the thumb.
#[track_caller]
pub fn bare_scrollbar(k: &Kit, viewport: El) -> El {
    use rune_kit::ScrollBar;
    viewport.scroll_bar_styled(bare_style(k))
}

/// A dialog's vertical scroll area. Leave the fixed header and footer outside it.
#[track_caller]
pub fn dialog_scroll(k: &Kit, viewport: El) -> El {
    bare_dialog_scroll(k, viewport.pr(SCROLL_ROOM))
}

/// Like [`dialog_scroll`] when the content already leaves room for the thumb.
#[track_caller]
pub fn bare_dialog_scroll(k: &Kit, viewport: El) -> El {
    // Rune fades only edges with hidden content. Reveal focused rows clear of that fade.
    const FADE: f32 = 16.0;
    bare_scrollbar(k, viewport.scroll_edge_fade(FADE).scroll_margin(FADE))
}

/// [`bare_scrollbar`] for a viewport that scrolls both ways (`scroll_xy`): a bar on the right
/// edge and one along the bottom, so columns past the edge can be found and reached.
#[track_caller]
pub fn bare_scrollbars_xy(k: &Kit, viewport: El) -> El {
    use rune_kit::ScrollBar;
    let style = bare_style(k);
    viewport.scroll_bars_xy_styled(style, style)
}

pub(super) fn bare_style(k: &Kit) -> rune_kit::ScrollBarStyle {
    rune_kit::ScrollBarStyle::from_kit(k)
        .thumb(crate::theme::control_line(k, k.c.text_muted.alpha(0.28)))
        .thumb_hover(crate::theme::accent_line(k, k.c.bg_accent))
        .width(4.0)
        .hover_width(4.0)
}

#[cfg(test)]
mod capped_arc_tests {
    use std::f32::consts::TAU;

    /// The context ring: 2.5 wide on a radius of 7.75.
    const LINE: f32 = 2.5;
    const R: f32 = 7.75;

    #[test]
    fn a_ring_s_round_caps_end_on_its_share() {
        let cap = LINE / 2.0 / R;
        for share in [0.25, 0.96, 1.0] {
            let (from, to) = super::capped_arc(0.0, share * TAU, LINE, R);
            assert!((from - cap).abs() < 1e-5 && (to + cap - share * TAU).abs() < 1e-5);
        }
        // 96% leaves its 4% open, and a full ring's two caps just meet.
        let (from, to) = super::capped_arc(0.0, 0.96 * TAU, LINE, R);
        assert!(TAU - (to - from) - 2.0 * cap > 0.04 * TAU - 1e-5);
        // A share shorter than the line is wide still shows, as a dot at the start.
        let (from, to) = super::capped_arc(0.0, 0.01 * TAU, LINE, R);
        assert!(to > from && to - from < 0.01);
    }
}

#[cfg(test)]
mod textarea_tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    fn draft(s: &mut State) -> &mut TextEdit {
        &mut s.mail.scratch
    }

    fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
        let k = crate::theme::with_system(s, cx.system_dark());
        Textarea::new(&s.mail.scratch)
            .label("正文")
            .on_edit(draft)
            .build(&k)
            .key("area")
    }

    #[test]
    fn enter_starts_a_new_line() {
        let mut rt = Runtime::new(State::default(), view, (400.0, 300.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let field = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("input"));
        let [x, y, w, h] = field.expect("the field").rect;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        for key in [Key::Text("一".into()), Key::Enter, Key::Text("二".into())] {
            rt.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            rt.frame(0.0);
        }
        assert_eq!(rt.state.mail.scratch.text, "一\n二");
    }

    #[test]
    fn what_scrolls_keeps_clear_of_the_bar() {
        fn list(s: &State, cx: &mut rune::Cx<State>) -> El {
            let k = crate::theme::with_system(s, cx.system_dark());
            scrollbar(
                &k,
                col()
                    .key("list")
                    .w(200.0)
                    .h(100.0)
                    .scroll(rune::ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(row().key("line").w_full().h(300.0)),
            )
        }
        let mut rt = Runtime::new(State::default(), list, (400.0, 300.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let rect = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .expect(key)
                .rect
        };
        let (list, line) = (rect("list"), rect("line"));
        assert_eq!(list[0] + list[2] - (line[0] + line[2]), SCROLL_ROOM);
    }
}
