//! The marks of work going on: a tool being called ([`call`]), a plan's trail ([`trail`]),
//! subtasks side by side ([`fan`]) and counted progress ([`ticks`]). Each says its state without
//! words of its own; the caller's status or label is what a reader hears.
use super::*;
use crate::theme;
use genmubot_client_core::i18n::t;
use rune::{Beat, Curve, Easing, Icon, LineCap, LoopSpec, Sequence, Shape, Transition};

/// A node of any of these marks: a round tile an icon fits in.
const NODE: f32 = 20.0;

/// The icon of a step's kind (`presentation::web_rules`), a connector's by its name.
pub(crate) fn tool_icon(kind: &str) -> &'static Icon {
    match kind {
        "mail" | "gmail" | "outlook" => &panels::icons::MAIL,
        "command" => &icons::TERMINAL,
        "read" => &panels::icons::FILE_TEXT,
        "edit" => &panels::icons::PENCIL,
        "search" => &icons::SEARCH,
        "web" => &icons::GLOBE,
        "subtask" | "delegate" => &panels::icons::BOT,
        _ => &icons::LIST_CHECKS,
    }
}

fn tile(k: &Kit, kind: &str, lit: bool) -> El {
    let face = el()
        .size(NODE, NODE)
        .radius(theme::radius::PILL)
        .center()
        .fill(if lit {
            k.c.bg_accent.alpha(0.16)
        } else {
            theme::hover_fill(k)
        });
    if !lit && panels::connections::brands::has_mark(kind) {
        return face.child(panels::connections::brands::mark_sized(kind, 14.0, k));
    }
    face.child(rune::icon(tool_icon(kind), 14.0).color(if lit {
        k.c.text_accent
    } else {
        k.c.icon_base
    }))
}

/// How far a call travels from the Bot to its tool.
const LINK: f32 = 28.0;
const TILE: f32 = NODE + 4.0;
/// The dot that carries it, and the tail it draws behind itself.
const DOT: f32 = 5.0;
const TAIL: f32 = 10.0;
const WAY: f32 = LINK - DOT;
/// One call, there and back, in seconds: the request leaves, the tool works under a turning
/// arc, the tile lights when it answers, and the answer comes back.
const OUT: [Beat; 4] = [
    Beat::new(0.0),
    Beat::new(0.34).translate(WAY, 0.0),
    Beat::new(0.36).translate(WAY, 0.0).opacity(0.0),
    Beat::new(2.0).translate(WAY, 0.0).opacity(0.0),
];
const BACK: [Beat; 6] = [
    Beat::new(0.0).opacity(0.0),
    Beat::new(1.04).opacity(0.0),
    Beat::new(1.06),
    Beat::new(1.4).translate(-WAY, 0.0),
    Beat::new(1.42).translate(-WAY, 0.0).opacity(0.0),
    Beat::new(2.0).translate(-WAY, 0.0).opacity(0.0),
];
const TURNING: [Beat; 6] = [
    Beat::new(0.0).opacity(0.0),
    Beat::new(0.32).opacity(0.0),
    Beat::new(0.38),
    Beat::new(0.98),
    Beat::new(1.04).opacity(0.0),
    Beat::new(2.0).opacity(0.0),
];
const ANSWERED: [Beat; 6] = [
    Beat::new(0.0).opacity(0.0),
    Beat::new(0.98).opacity(0.0),
    Beat::new(1.04),
    Beat::new(1.62),
    Beat::new(1.76).opacity(0.0),
    Beat::new(2.0).opacity(0.0),
];
/// The Bot's face as the answer reaches it.
const CAUGHT: [Beat; 5] = [
    Beat::new(0.0),
    Beat::new(1.36),
    Beat::new(1.46).scale(1.14),
    Beat::new(1.62),
    Beat::new(2.0),
];

/// What the Bot's face does while [`call`] plays beside it.
pub(crate) fn caught() -> Sequence {
    Sequence::new(&CAUGHT).repeating()
}

/// An arc three quarters round whose tail fades out, to turn about a tile.
fn arc(k: &Kit, size: f32) -> El {
    use std::f32::consts::{FRAC_PI_2, TAU};
    const PARTS: usize = 18;
    let (half, r) = (size / 2.0, size / 2.0 - 1.0);
    let at = |i: usize| {
        let a = TAU * 0.75 * i as f32 / PARTS as f32 - FRAC_PI_2;
        [half + r * a.cos(), half + r * a.sin()]
    };
    let mut shape = Shape::new();
    for i in 0..PARTS {
        shape = shape.segment(
            at(i),
            at(i + 1),
            1.5,
            if i + 1 == PARTS {
                LineCap::Round
            } else {
                LineCap::Butt
            },
            k.c.text_accent.alpha((i + 1) as f32 / PARTS as f32),
        );
    }
    rune::canvas(shape)
        .size(size, size)
        .a11y_hidden()
        .looping(LoopSpec::rotation(0.9))
}

/// The status, its horizontal inset and its width. Both animations wrap with the phrase at
/// the same width, keeping the conversation above them still.
pub(super) fn indicator(
    k: &Kit,
    tool: Option<&str>,
    nap: bool,
    reduced: bool,
    line: &str,
    room: f32,
    browser: Option<String>,
) -> (El, f32, f32) {
    const GAP: f32 = 9.0;
    const INSET: f32 = 10.0;
    const DOTS: f32 = 28.0;
    // Use a consistent budget across the progress phrases in each language.
    let ems = match genmubot_client_core::i18n::current() {
        "zh" | "zh-Hant" | "ja" => 12.0,
        _ => 18.0,
    };
    let phrase = ems * theme::line(k, 12.0);
    // On smaller screens give the words the link's space, then the side insets.
    let linked = room >= 2.0 * INSET + LINK + TILE + GAP + phrase;
    let width = if linked { LINK + TILE } else { DOTS };
    let available = (room - width - GAP).max(0.0);
    let inset = ((available - phrase) * 0.5).clamp(0.0, INSET);
    let phrase_room = phrase.min(available);
    let mark = match tool {
        Some(step) => call(k, step, reduced, linked),
        None => super::parts::thinking_dots(k, nap, reduced),
    };
    // The live globe opens the browser without adding a second row of controls.
    let mut slot = el().size(width, TILE).center().child(mark);
    if let Some(key) = browser {
        let title = tr("查看虚拟浏览器");
        slot = slot
            .key(key)
            .role("button")
            .label(title.clone())
            .help(title)
            .focusable(true)
            .focus_halo(k, theme::radius::PILL)
            .radius(theme::radius::PILL)
            .hover(theme::hover_fill(k))
            .on_press(super::run_steps::open_virtual_browser);
    }
    let basis = width + GAP + phrase_room;
    let indicator = row()
        .gap(GAP)
        .center_y()
        .grow(1.0)
        .flex_basis(basis)
        .min_w(0.0)
        .child(slot)
        .child(super::parts::shimmer(k, line, reduced, phrase_room));
    (indicator, inset, basis)
}

/// The dashed path and the dot carrying a request to the tool and back.
fn call_link(k: &Kit, step: &str, reduced: bool) -> El {
    let mid = TILE / 2.0;
    let mut dashes = Shape::new();
    let mut x = 1.0;
    while x + 3.0 <= LINK {
        dashes = dashes.segment(
            [x, mid],
            [x + 3.0, mid],
            1.5,
            LineCap::Round,
            k.c.text_muted.alpha(0.45),
        );
        x += 6.5;
    }
    let comet = |out: bool| {
        let tail = el()
            .w(TAIL)
            .h(2.0)
            .radius(theme::radius::PILL)
            .fill(k.c.text_accent);
        let dot = el()
            .size(DOT, DOT)
            .radius(theme::radius::PILL)
            .fill(k.c.text_accent);
        let body = row().center_y().a11y_hidden();
        if out {
            body.child(tail.mr(-DOT / 2.0))
                .child(dot)
                .absolute(DOT / 2.0 - TAIL, mid - DOT / 2.0)
                .sequence(Sequence::new(&OUT).repeating())
        } else {
            body.child(dot)
                .child(tail.ml(-DOT / 2.0))
                .absolute(LINK - DOT, mid - DOT / 2.0)
                .sequence(Sequence::new(&BACK).repeating())
        }
    };
    let link = el()
        .key(format!("call-link-{step}"))
        .transition(Transition::none())
        .size(LINK, TILE)
        .clip_rounded(0.0)
        .child(rune::canvas(dashes).size(LINK, TILE).absolute(0.0, 0.0));
    if reduced {
        link
    } else {
        link.child(comet(true)).child(comet(false))
    }
}

/// A new kind:turn swaps the tile and restarts its arc. Reduced motion leaves it still.
fn call(k: &Kit, step: &str, reduced: bool, linked: bool) -> El {
    let kind = step.split(':').next().unwrap_or_default();
    let mut tool = el()
        .key(format!("call-tool-{step}"))
        .size(TILE, TILE)
        .center()
        .child(tile(k, kind, false));
    if reduced {
        tool = tool.transition(Transition::none());
    } else {
        tool = tool
            .child(
                el().absolute(0.0, 0.0)
                    .size(TILE, TILE)
                    .child(arc(k, TILE))
                    .sequence(Sequence::new(&TURNING).repeating()),
            )
            .child(
                tile(k, kind, true)
                    .absolute(2.0, 2.0)
                    .sequence(Sequence::new(&ANSWERED).repeating()),
            )
            .transition(Transition::asymmetric(
                Transition::offset(0.0, 6.0).combined(Transition::opacity()),
                Transition::none(),
            ))
            .transition_motion(Curve::tween(0.16, Easing::EASE_OUT), rune::Anim::INSTANT);
    }
    row()
        .key("working-call")
        .center_y()
        .a11y_hidden()
        .children(linked.then(|| call_link(k, step, reduced)))
        .child(tool)
}

/// Where a plan's step stands on its [`trail`].
pub(crate) enum Stop {
    Done,
    /// At work, with what the pill says: the step's place in the plan.
    Now(String),
    Ahead,
}

const JOINT: f32 = 10.0;

fn settle() -> Curve {
    Curve::tween(0.24, Easing::EASE_OUT)
}

/// A plan as a trail: finished steps are ticks, the one at work a pill under a turning arc, and
/// the ones ahead grey dots, joined by a line that fills as each is done. `stops` carry their
/// index in the plan, so a stop keeps its place while the window over a long plan slides.
pub(crate) fn trail(
    k: &Kit,
    id: &str,
    stops: impl IntoIterator<Item = (usize, Stop)>,
    reduced: bool,
) -> El {
    let mut line = row().center_y().a11y_hidden();
    let mut before: Option<bool> = None;
    for (i, stop) in stops {
        if let Some(done) = before {
            line = line.child(
                el().key(format!("{id}-joint-{i}"))
                    .w(JOINT)
                    .h(2.0)
                    .fill(theme::separator(k))
                    .child(
                        el().h_full()
                            .w(if done { JOINT } else { 0.0 })
                            .fill(k.c.text_accent)
                            .frame_motion(Curve::tween(0.2, Easing::EASE_OUT)),
                    ),
            );
        }
        before = Some(matches!(stop, Stop::Done));
        let node = el()
            .key(format!("{id}-stop-{i}"))
            .h(NODE)
            .min_w(NODE)
            .radius(theme::radius::PILL)
            .center()
            .clip_rounded(theme::radius::PILL)
            .frame_motion(settle());
        let arrive = |mark: El, from: f32| {
            if reduced {
                return mark.transition(Transition::none());
            }
            mark.transition(Transition::asymmetric(
                Transition::scale(from).combined(Transition::opacity()),
                Transition::none(),
            ))
            .transition_motion(Curve::tween(0.24, Easing::OVERSHOOT), rune::Anim::INSTANT)
        };
        line = line.child(match stop {
            Stop::Done => node.fill(k.c.bg_accent.alpha(0.16)).child(arrive(
                rune::icon(&icons::CHECK, 14.0)
                    .key("done")
                    .color(k.c.text_accent),
                0.3,
            )),
            Stop::Now(place) => node.fill(theme::hover_fill(k)).child(arrive(
                row()
                    .key("now")
                    .px(6.0)
                    .gap(5.0)
                    .center_y()
                    .child(if reduced {
                        parts::spinner(k, 12.0)
                    } else {
                        arc(k, 12.0)
                    })
                    .child(
                        text(place)
                            .font(theme::tnum(font(k, 12.0, 600.0)))
                            .color(k.c.text_base)
                            .max_lines(1),
                    ),
                0.8,
            )),
            Stop::Ahead => node.fill(theme::hover_fill(k)).child(
                el().key("ahead")
                    .size(5.0, 5.0)
                    .radius(theme::radius::PILL)
                    .fill(k.c.text_muted.alpha(0.5))
                    .transition(Transition::none()),
            ),
        });
    }
    line
}

/// A subtask on a [`fan`]: its kind, and whether it is finished or failed.
pub(crate) struct Track<'a> {
    pub kind: &'a str,
    pub said: String,
    pub done: bool,
    pub failed: bool,
}

/// The most subtasks a fan draws; more are counted, not drawn.
pub(crate) const FAN: usize = 4;
const PITCH: f32 = 16.0;
const SWEEP: f32 = 22.0;

/// A subtask reports a state, never a fraction. Only completed tracks connect to the count.
/// The count includes tracks outside the visible group.
pub(crate) fn fan(k: &Kit, key: &str, tracks: &[Track], reduced: bool) -> El {
    let total = tracks.len();
    let finished = tracks.iter().filter(|t| t.done).count();
    let failed = tracks.iter().filter(|t| t.failed).count();
    let all = finished == total && failed == 0;
    let shown = &tracks[total.saturating_sub(FAN)..];
    let height = (shown.len() as f32 * PITCH).max(NODE + 2.0);
    let mid = height / 2.0;
    let lane = |i: usize| (height - shown.len() as f32 * PITCH) / 2.0 + PITCH * (i as f32 + 0.5);
    let sweep = |i: usize, out: bool, color| {
        let (from, to) = if out { (lane(i), mid) } else { (mid, lane(i)) };
        let half = SWEEP / 2.0;
        rune::canvas(Shape::new().stroke_svg(
            &format!("M0 {from} C{half} {from} {half} {to} {SWEEP} {to}"),
            1.5,
            LineCap::Round,
            color,
        ))
        .absolute(0.0, 0.0)
        .size(SWEEP, height)
    };
    let drawn = |line: El, secs: f32| {
        if reduced {
            return line.transition(Transition::none());
        }
        line.transition(Transition::asymmetric(
            Transition::draw(),
            Transition::none(),
        ))
        .transition_motion(Curve::tween(secs, Easing::DRAW_ON), rune::Anim::INSTANT)
    };
    let grey = theme::separator(k);
    let mut reach = el().size(SWEEP, height);
    let mut home = el().size(SWEEP, height);
    let mut lanes = col().h(height).justify_center();
    for (i, track) in shown.iter().enumerate() {
        let ink = if track.failed {
            k.c.danger.fg
        } else {
            k.c.text_accent
        };
        reach = reach.child(sweep(i, false, grey)).child(drawn(
            sweep(i, false, k.c.text_accent).key(format!("reach-{i}")),
            0.4,
        ));
        home = home.child(sweep(i, true, grey));
        if track.done && !track.failed {
            home = home.child(drawn(sweep(i, true, ink).key(format!("home-{i}")), 0.3));
        }
        let status = if track.failed {
            rune::icon(&icons::CIRCLE_ALERT, 14.0).color(ink)
        } else if track.done {
            rune::icon(&icons::CHECK, 14.0).color(ink)
        } else if reduced {
            rune::icon(&icons::CLOCK, 14.0).color(ink)
        } else {
            parts::spinner(k, 14.0)
        };
        lanes = lanes.child(
            row()
                .h(PITCH)
                .gap(4.0)
                .center_y()
                .help(track.said.clone())
                .child(rune::icon(tool_icon(track.kind), 14.0).color(
                    if track.done || track.failed {
                        ink
                    } else {
                        k.c.icon_base
                    },
                ))
                .child(status.key(format!("status-{i}"))),
        );
    }
    let node = |fill| {
        el().size(NODE + 2.0, NODE + 2.0)
            .radius(theme::radius::PILL)
            .center()
            .fill(fill)
    };
    let pop = |mark: El| {
        if reduced {
            return mark.transition(Transition::none());
        }
        mark.transition(Transition::asymmetric(
            Transition::scale(0.4).combined(Transition::opacity()),
            Transition::none(),
        ))
        .transition_motion(Curve::tween(0.3, Easing::OVERSHOOT), rune::Anim::INSTANT)
    };
    let count = if all {
        pop(node(k.c.bg_accent)
            .key("fan-all")
            .child(rune::icon(&icons::CHECK, 14.0).color(k.c.submit_icon)))
    } else {
        row()
            .h(NODE + 2.0)
            .px(6.0)
            .radius(theme::radius::PILL)
            .center()
            .fill(theme::hover_fill(k))
            .key("fan-count")
            .child(
                text(format!("{finished}/{total}"))
                    .key(format!("fan-count-{finished}"))
                    .font(theme::tnum(font(k, 12.0, 600.0)))
                    .color(k.c.text_base)
                    .transition(Transition::none()),
            )
    };
    let mut status = format!("{} {finished}/{total}", tr("已完成"));
    if failed > 0 {
        let failures = t("{0} 步失败", &[&failed.to_string()]);
        status.push_str(&format!(", {failures}"));
    }
    row()
        .key(format!("working-fan-{key}"))
        .center_y()
        .role("status")
        .label(status)
        .child(
            node(k.c.bg_accent).child(rune::icon(&panels::icons::BOT, 14.0).color(k.c.submit_icon)),
        )
        .child(reach)
        .child(lanes)
        .child(home)
        .child(count)
}

/// The run of subtasks a task ends in while more than one is under way or just back: the Bot
/// handed out several at once. One alone is a tool call like any other.
pub(crate) fn side_by_side(steps: &[Value]) -> Option<(usize, Vec<Track<'_>>)> {
    let from = steps
        .iter()
        .rposition(|step| !matches!(step["kind"].as_str(), Some("subtask" | "delegate")))
        .map_or(0, |i| i + 1);
    let tracks: Vec<_> = steps[from..]
        .iter()
        .map(|step| Track {
            kind: step["kind"].as_str().unwrap_or_default(),
            said: step["text"].as_str().unwrap_or_default().to_owned(),
            done: step["status"] == "done",
            failed: step["status"] == "failed",
        })
        .collect();
    (tracks.len() > 1).then_some((from, tracks))
}

/// Polls settle at once. A run whose subtasks moved on asks for its [`fan`] to move with them.
pub(crate) fn advance(s: &State, messages: &[Value], tx: &mut rune::Tx) {
    if s.motion.reduced_motion() {
        return;
    }
    let fanned = |rows: &[Value], task: &str| {
        let steps = rows
            .iter()
            .rev()
            .find(|m| m["task_id"] == task && m["run_steps"].is_array())?["run_steps"]
            .as_array()?;
        let (from, tracks) = side_by_side(steps)?;
        Some((
            from,
            tracks
                .iter()
                .map(|t| (t.done, t.failed))
                .collect::<Vec<_>>(),
        ))
    };
    for (task, ..) in &s.thinking {
        let next = fanned(messages, task);
        if next.is_some() && next != fanned(&s.messages, task) {
            tx.animated();
            return;
        }
    }
}

/// A tick of [`ticks`] as the last one filled passes it: 1 → 1.6 → 1.
const CREST: [Beat; 3] = [Beat::new(0.0), Beat::new(0.14).scale(1.6), Beat::new(0.34)];

/// Counted progress as `count` ticks: those done are filled, and the few about the last one
/// filled stand taller, a crest that moves along with the work. Once all are filled a crest runs
/// back from the end to the start. `value` is 0–1; reduced motion moves nothing.
const TALL: f32 = 14.0;

/// How tall tick `i` stands with `filled` of `count` filled, and whether it is by the head:
/// the last tick filled stands tallest, two behind it and two ahead step down, and a bar with
/// nothing filled or all of it lies flat.
fn crest(i: usize, filled: usize, count: usize) -> (f32, bool) {
    if filled == 0 || filled == count {
        return (6.0, false);
    }
    match (i + 1).abs_diff(filled) {
        0 => (TALL, true),
        1 => (11.0, true),
        2 => (8.0, true),
        _ => (6.0, false),
    }
}

pub(crate) fn ticks(
    k: &Kit,
    value: f32,
    count: usize,
    tone: Color,
    label: String,
    reduced: bool,
) -> El {
    let value = value.clamp(0.0, 1.0);
    let count = count.max(1);
    // Keep the flat endpoints and the completion animation for actual endpoints.
    let whole = value == 1.0;
    let filled = if whole {
        count
    } else if value > 0.0 && count > 1 {
        ((value * count as f32).round() as usize).clamp(1, count - 1)
    } else {
        0
    };
    let mut bar = row()
        .role("progressbar")
        .label(label)
        .range_value(f64::from(value * 100.0).round(), 0.0, 100.0)
        .w_full()
        .h(TALL)
        .center_y();
    for i in 0..count {
        let (height, near) = crest(i, filled, count);
        let mut tick = el()
            .key(format!("tick-{i}-{whole}"))
            .w(3.0)
            .h(height)
            .radius(theme::radius::PILL)
            .fill(if i < filled {
                // Paler at the start, full at the head, as a stroke thins out behind a pen.
                tone.alpha(0.55 + 0.45 * (i + 1) as f32 / filled as f32)
            } else if near {
                tone.alpha(0.28)
            } else {
                theme::separator(k)
            })
            .transition(Transition::none());
        if !reduced {
            tick = tick.frame_motion(Curve::tween(0.18, Easing::EASE_OUT));
            if whole {
                tick = tick
                    .sequence(Sequence::new(&CREST).delay(0.016 * (count - 1 - i) as f64 + 0.1));
            }
        }
        bar = bar.child(el().grow(1.0).h(TALL).center().child(tick));
    }
    bar
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_running_fan_reports_only_the_number_actually_done() {
        for reduced in [false, true] {
            let mut rt = rune::Runtime::new(
                reduced,
                |reduced, _| {
                    let track = |done, failed| Track {
                        kind: "subtask",
                        said: "Check".into(),
                        done,
                        failed,
                    };
                    fan(
                        &crate::theme::kit(false),
                        "sample",
                        &[track(true, false), track(false, false), track(false, true)],
                        *reduced,
                    )
                },
                (300., 100.),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.);
            rt.frame(60.);
            let words: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
            assert!(words.iter().any(|w| w == "1/3"), "{words:?}");
            assert!(rt.find("fan-all").is_none());
            assert!(rt.find("home-0").is_some() && rt.find("home-1").is_none());
            assert!(rt.find("status-1").is_some());
            assert!(rt.find("fill-1").is_none());
            let status = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("working-fan-sample"))
                .unwrap()
                .label
                .unwrap();
            assert!(status.contains(&t("{0} 步失败", &["1"])), "{status}");
        }
    }

    #[test]
    fn subtasks_fan_out_only_while_several_end_the_run() {
        let step = |kind: &str, status: &str| json!({"kind":kind,"text":"x","status":status});
        let one = [step("read", "done"), step("subtask", "running")];
        assert!(side_by_side(&one).is_none());
        let three = [
            step("read", "done"),
            step("subtask", "done"),
            step("delegate", "running"),
            step("subtask", "failed"),
        ];
        let (from, tracks) = side_by_side(&three).unwrap();
        assert_eq!((from, tracks.len()), (1, 3));
        assert!(tracks[0].done && !tracks[1].done && tracks[2].failed);
        let moved_on = [
            step("subtask", "done"),
            step("subtask", "done"),
            step("edit", "running"),
        ];
        assert!(side_by_side(&moved_on).is_none());
    }

    #[test]
    fn download_ticks_stay_in_progress_until_the_last_percent() {
        for (value, head) in [(0.0, None), (0.01, Some(0)), (0.99, Some(38)), (1.0, None)] {
            let mut rt = rune::Runtime::new(
                value,
                |value, _| {
                    let k = crate::theme::kit(false);
                    ticks(&k, *value, 40, k.c.bg_accent, "Update".into(), true)
                },
                (280., 40.),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.);
            let heights: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| e.key.as_deref().is_some_and(|key| key.starts_with("tick-")))
                .map(|e| e.rect[3])
                .collect();
            assert_eq!(heights.len(), 40);
            assert_eq!(heights.iter().position(|&h| h == TALL), head, "{value}");
        }
    }

    #[test]
    fn the_crest_follows_the_last_tick_filled_and_rests_at_both_ends() {
        let heights = |filled| (0..10).map(|i| crest(i, filled, 10).0).collect::<Vec<_>>();
        assert!(heights(0).iter().all(|h| *h == 6.0));
        assert!(heights(10).iter().all(|h| *h == 6.0));
        let half = heights(5);
        assert_eq!(half[4], 14.0);
        assert_eq!((half[3], half[5]), (11.0, 11.0));
        assert_eq!((half[1], half[8]), (6.0, 6.0));
    }
}
