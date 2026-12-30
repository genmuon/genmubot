//! The same step moves from its row into the counter. Only a change in the
//! underlying checklist or setup phase can advance it.
use super::*;
use crate::{presentation::Step, theme};
use rune::{Curve, Easing, Icon, Transition};

fn flight() -> Curve {
    Curve::tween(0.46, Easing::EASE_OUT)
}

pub(crate) fn dot(k: &Kit, active: bool) -> El {
    let size = if active { 13.0 } else { 5.0 };
    let idle = k.c.text_muted.alpha(0.25);
    el().size(size, size)
        .radius(theme::radius::PILL)
        .center()
        .fill(if active {
            k.c.bg_accent.alpha(0.16)
        } else {
            idle
        })
        .children(active.then(|| {
            el().size(6.0, 6.0)
                .radius(theme::radius::PILL)
                .fill(k.c.bg_accent)
        }))
}

// Keep the slot width fixed so that filling a dot never pushes the count or the name.
pub(crate) fn counter(k: &Kit, done: usize, total: usize, slots: impl Iterator<Item = El>) -> El {
    row()
        .gap(3.0)
        .center_y()
        .children(slots.map(|child| el().size(20.0, 20.0).center().child(child)))
        .child(
            text(format!("{done}/{total}"))
                .font(theme::tnum(font(k, 12.0, 600.0)))
                .color(k.c.text_accent)
                .max_lines(1)
                .ml(3.0),
        )
}

pub(crate) fn token(
    k: &Kit,
    id: Option<String>,
    icon: &'static Icon,
    docked: bool,
    active: bool,
) -> El {
    let lit = docked || active;
    badge(k, id, docked, lit).child(
        rune::icon(icon, if docked { 14.0 } else { 16.0 }).color(if lit {
            k.c.submit_icon
        } else {
            k.c.icon_base
        }),
    )
}

fn badge(k: &Kit, id: Option<String>, docked: bool, lit: bool) -> El {
    let size = if docked { 20.0 } else { 24.0 };
    let glyph = el()
        .size(size, size)
        .radius(if docked {
            theme::radius::PILL
        } else {
            theme::radius::MD
        })
        .transition(Transition::none())
        .a11y_hidden()
        .fill(if lit { k.c.bg_accent } else { theme::tint(k) })
        .center();
    match id {
        Some(id) => glyph
            .key(format!("{id}-{}", if docked { "slot" } else { "row" }))
            .matched(id)
            .matched_motion(flight()),
        None => glyph,
    }
}

pub(crate) fn face(k: &Kit, inner: El, size: f32, done: usize, total: usize) -> El {
    use std::f32::consts::{FRAC_PI_2, TAU};
    let half = size / 2.0;
    let r = half - 1.0;
    // The ring's two ends stop on the first and the last step done; where the newest step
    // meets the ones before it, the caps overlap and nothing is trimmed.
    let (first, last) = super::parts::capped_arc(
        -FRAC_PI_2,
        TAU * done as f32 / total as f32 - FRAC_PI_2,
        2.0,
        r,
    );
    let arc = |from: usize, to: usize| {
        let angle = |i: usize| TAU * i as f32 / total as f32 - FRAC_PI_2;
        let (start, end) = (angle(from).max(first), angle(to).min(last).max(first));
        let n = (r * (end - start) / 2.0).ceil().max(2.0) as usize;
        let points = (0..=n)
            .map(|i| {
                let a = start + (end - start) * i as f32 / n as f32;
                [half + r * a.cos(), half + r * a.sin()]
            })
            .collect::<Vec<_>>();
        rune::canvas(rune::Shape::new().stroke_with(
            points,
            false,
            2.0,
            rune::LineCap::Round,
            k.c.bg_accent,
        ))
        .a11y_hidden()
        .absolute(0.0, 0.0)
        .size(size, size)
    };
    // Only draw the newest arc. The existing part is static even for long lists.
    el().size(size, size)
        .center()
        .radius(theme::radius::PILL)
        .border(2.0, theme::separator(k))
        .children((done > 1).then(|| {
            arc(0, done - 1)
                .key("progress-track")
                .transition(Transition::none())
        }))
        .children((done > 0).then(|| {
            arc(done - 1, done)
                .key(format!("progress-arc-{done}"))
                .transition(Transition::asymmetric(
                    Transition::draw(),
                    Transition::none(),
                ))
                .transition_motion(flight(), rune::Anim::INSTANT)
        }))
        .child(inner)
}

// Keep the worker's already-redacted plan separate from the lower-level tool log.
pub(super) struct Checklist<'a> {
    task: &'a str,
    rows: Cow<'a, [Step]>,
    live: bool,
    active: bool,
    complete: bool,
    done: usize,
    current: Option<usize>,
}

/// How many steps show while a list is at work.
const CAPACITY: usize = 4;

impl<'a> Checklist<'a> {
    pub(super) fn read(s: &'a State, message: &'a Value) -> Option<Self> {
        let task = message.str_nonempty("task_id")?;
        let live = message["streaming"] == true && message["activity"]["finished"] != true;
        let rows = if message["streaming"] == true
            && let Some(rows) = s.plans.get(task)
        {
            Cow::Borrowed(rows.as_slice())
        } else {
            let raw = message["steps"].as_array().filter(|v| !v.is_empty())?;
            Cow::Owned(
                raw.iter()
                    .map(|item| serde::Deserialize::deserialize(item).ok())
                    .collect::<Option<Vec<Step>>>()?,
            )
        };
        if rows.is_empty() {
            return None;
        }
        let done = rows.iter().filter(|step| step.1 == "completed").count();
        let current = rows
            .iter()
            .position(|step| step.1 == "in_progress")
            .or_else(|| rows.iter().position(|step| step.1 != "completed"));
        let active = live
            && !s
                .thinking
                .iter()
                .any(|(id, _, label)| id == task && label.starts_with("queued:"))
            && !message["activity"]["bots"]
                .as_array()
                .is_some_and(|bots| bots.iter().any(|bot| bot["status"] == "waiting"));
        let complete =
            done == rows.len() && message["failed"] != true && message["end_note"].is_null();
        Some(Self {
            task,
            rows,
            live,
            active,
            complete,
            done,
            current,
        })
    }

    fn token(&self, k: &Kit, id: &str, i: usize, docked: bool) -> El {
        let (_, status, _, tools) = &self.rows[i];
        let active = self.active && status == "in_progress";
        // Pending icons travel with their text, never on a separate flight.
        let key = (docked || self.current == Some(i)).then(|| format!("{id}-{i}"));
        let app = tools
            .iter()
            .find(|tool| !crate::presentation::BUILT_IN.contains(&tool.as_str()));
        if let Some(app) = app.filter(|app| panels::connections::brands::has_mark(app)) {
            return badge(k, key, docked, false).child(panels::connections::brands::mark_sized(
                app,
                if docked { 16.0 } else { 20.0 },
                k,
            ));
        }
        let icon = match app.or_else(|| tools.first()).map(String::as_str) {
            Some("mail") => &panels::icons::MAIL,
            Some("command") => &icons::TERMINAL,
            Some("read") => &panels::icons::FILE_TEXT,
            Some("edit") => &panels::icons::PENCIL,
            Some("search") => &icons::SEARCH,
            Some("web") => &icons::GLOBE,
            Some("subtask") => &panels::icons::BOT,
            _ => &icons::LIST_CHECKS,
        };
        token(k, key, icon, docked, active)
    }

    fn control(
        &self,
        k: &Kit,
        id: &str,
        history: bool,
        headed: bool,
        show_slots: bool,
        s: &State,
    ) -> El {
        let (width, reduced) = (island_dock::window_width(s), s.motion.reduced_motion());
        let total = self.rows.len();
        let done = self.done;
        let label = format!("{} {done}/{total}", tr("任务清单"));
        let mut control = row()
            .key(id.to_owned())
            .gap(3.0)
            .min_h(32.0)
            .px(4.0)
            .center_y()
            .label(label.clone());
        if show_slots {
            // Leave room for the Bot and model on smaller phones. Only the
            // window of icons slides, never the count or the task list.
            let capacity = if width < 350.0 {
                2
            } else if width < 390.0 {
                3
            } else {
                CAPACITY
            };
            let focus = self.current.unwrap_or(done);
            let start = focus
                .saturating_sub(capacity - 1)
                .min(total.saturating_sub(capacity));
            let at_work = |i: usize| self.active && self.rows[i].1 == "in_progress";
            let window = start..total.min(start + capacity);
            let stops = window.clone().map(|i| {
                let stop = if self.rows[i].1 == "completed" {
                    working::Stop::Done
                } else if at_work(i) {
                    working::Stop::Now(format!("{}/{total}", i + 1))
                } else {
                    working::Stop::Ahead
                };
                (i, stop)
            });
            control = control.child(working::trail(k, id, stops, reduced));
            // The pill says where the plan stands; with none at work the count does.
            if !window.clone().any(at_work) {
                control = control.child(
                    text(format!("{done}/{total}"))
                        .font(theme::tnum(font(k, 12.0, 600.0)))
                        .color(k.c.text_accent)
                        .max_lines(1)
                        .ml(6.0)
                        .key(format!("{id}-count"))
                        .transition(rune::Transition::opacity())
                        .transition_motion(
                            rune::Curve::tween(0.3, rune::Easing::EASE_IN),
                            rune::Anim::INSTANT,
                        ),
                );
            }
        } else {
            control = control
                .min_h(24.0)
                .px(6.0)
                .help(label.clone())
                .children(
                    self.complete
                        .then(|| rune::icon(&icons::CHECK, 14.0).color(k.c.text_accent)),
                )
                .child(
                    text(if headed {
                        format!("{done}/{total}")
                    } else {
                        label.clone()
                    })
                    .font(theme::tnum(font(k, 12.0, 400.0)))
                    .color(k.c.text_muted)
                    .max_lines(1)
                    .shrink(),
                );
        }
        // Do not offer a disclosure when every step is already visible.
        if show_slots && done == 0 && total <= CAPACITY {
            return control
                .child(el().size(14.0, 14.0).a11y_hidden())
                .role("progressbar")
                .range_value(0.0, 0.0, total as f64);
        }
        let flag = id.to_owned();
        super::icon_key::keeps_typing(control, super::quota::PHONE)
            .role("button")
            .label(label)
            .focusable(true)
            .radius(theme::radius::SM)
            .focus_halo(k, theme::radius::SM)
            .hover(theme::hover_fill(k))
            .expanded(history)
            .child(disclosure_chevron(k, history))
            .on_press(move |s: &mut State| {
                s.toggle_edit_flag(&flag);
            })
    }

    fn line(&self, k: &Kit, id: &str, i: usize, landing: bool) -> El {
        let (name, status, secs, _) = &self.rows[i];
        let checked = status == "completed";
        let active = self.active && status == "in_progress";
        let mut line = row()
            .key(format!("{id}-line-{i}-{checked}"))
            .transition(Transition::none())
            .min_h(44.0)
            .py(5.0)
            .w_full()
            .gap(8.0)
            .center_y()
            .role("listitem")
            .child(if checked {
                rune::icon(&icons::CHECK, 16.0)
                    .color(k.c.text_accent)
                    .label(tr("已完成"))
            } else {
                self.token(k, id, i, false)
            })
            .child(
                text(name)
                    .font(font(k, 13.0, 400.0))
                    .color(if checked {
                        k.c.text_muted
                    } else {
                        k.c.text_base
                    })
                    .min_w(0.0)
                    .grow(1.0)
                    .wrap_anywhere(),
            );
        if !checked {
            // Starting a step must not change the line breaks in its name.
            line = line.child(el().size(14.0, 14.0).children(active.then(|| {
                parts::spinner(k, 14.0)
                    .label(tr("正在处理"))
                    .transition(Transition::none())
            })));
        } else if *secs > 0 {
            line = line.child(
                text(super::conversation::took(*secs))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted),
            );
        }
        if landing {
            line = line
                .enter_delay(0.14)
                .transition(Transition::asymmetric(
                    Transition::opacity(),
                    Transition::none(),
                ))
                .transition_motion(Curve::tween(0.12, Easing::EASE_OUT), rune::Anim::INSTANT);
        }
        line
    }

    /// At work, the whole list under `head`. Settled, only its key, which joins the turn's
    /// own line, and the rows it opened. `headed` says the turn has a title of its own;
    /// without one the key says what it counts.
    pub(super) fn render(
        &self,
        s: &State,
        k: &Kit,
        headed: bool,
        head: impl FnOnce() -> El,
    ) -> (Option<El>, Option<(El, Option<El>)>) {
        let id = format!("checklist-{}-{}", s.chat_view, self.task);
        let history = s.edits.contains_key(&id);
        let landing = s
            .motion
            .landing
            .get(self.task)
            .filter(|_| self.complete && !s.motion.reduced_motion())
            .map(|&(i, _)| i);
        let show_slots = (self.live && self.done < self.rows.len()) || landing.is_some();
        let control = self.control(k, &id, history, headed, show_slots, s);
        if !show_slots {
            let rows = history.then(|| self.items(k, &id, history, landing));
            return (None, Some((control, rows)));
        }
        let top = row()
            .w_full()
            .min_w(0.0)
            .center_y()
            .gap(6.0)
            .child(head().grow(1.0).shrink().min_w(0.0))
            .child(control);
        let group = col()
            .key(format!("{id}-group"))
            .animated_changes()
            .transition(Transition::none())
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(top)
            .child(self.items(k, &id, history, landing));
        (Some(group), None)
    }

    fn items(&self, k: &Kit, id: &str, history: bool, landing: Option<usize>) -> El {
        let items = theme::card(k)
            .role("list")
            .label(tr("任务清单"))
            .px(10.0)
            .clip_rounded(theme::radius::MD)
            .transition(Transition::none())
            .key(format!("{id}-list"));
        let visible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(i, row)| history || row.1 != "completed" || landing == Some(*i));
        let (skip, limit) = if history {
            (0, self.rows.len())
        } else {
            // A plan can start a step before its predecessors have all finished.
            let active = visible
                .clone()
                .position(|(i, _)| self.current == Some(i))
                .unwrap_or(0);
            (active.saturating_sub(CAPACITY - 1), CAPACITY)
        };
        let mut rows = col()
            .key(format!("{id}-rows-{}", self.done))
            .w_full()
            .transition(Transition::asymmetric(
                Transition::offset(0.0, 8.0).combined(Transition::opacity()),
                Transition::none(),
            ))
            .transition_motion(Curve::tween(0.28, Easing::EASE_OUT), rune::Anim::INSTANT);
        for (shown, (i, _)) in visible.skip(skip).take(limit).enumerate() {
            let line = self.line(k, id, i, landing == Some(i) && !history);
            rows = rows.child(
                col()
                    .transition(Transition::none())
                    .key(format!("{id}-item-{i}"))
                    .w_full()
                    .children((shown != 0).then(|| theme::hairline(k)))
                    .child(line),
            );
        }
        items.child(rows)
    }
}

// Polls normally settle instantly. Opt in only when an existing plan advances
// in this chat, including the handover to its final, persisted reply.
pub(crate) fn advance(
    s: &mut State,
    plans: &std::collections::HashMap<String, Vec<Step>>,
    messages: &[Value],
    tx: &mut rune::Tx,
) {
    if s.motion.reduced_motion() || s.onboarding.active() {
        return;
    }
    for (task, old) in &s.plans {
        if old.is_empty() || plans.get(task) == Some(old) {
            continue;
        }
        let before = old.iter().filter(|step| step.1 == "completed").count();
        let (done, total) = if let Some(next) = plans.get(task) {
            (
                next.iter().filter(|step| step.1 == "completed").count(),
                next.len(),
            )
        } else if let Some(rows) = messages
            .iter()
            .rev()
            .find(|m| m["task_id"] == task.as_str() && m["steps"].is_array())
            .and_then(|m| m["steps"].as_array())
        {
            (
                rows.iter().filter(|row| row[1] == "completed").count(),
                rows.len(),
            )
        } else {
            continue;
        };
        if done > before {
            tx.animated();
            if done == total {
                let until = tx.clock() + 0.60;
                let last = old
                    .iter()
                    .rposition(|step| step.1 != "completed")
                    .unwrap_or(0)
                    .min(total - 1);
                s.motion.landing.insert(task.clone(), (last, until));
                tx.wake_at(until);
            }
        } else if done < total {
            s.motion.landing.remove(task);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_long_plan_keeps_the_running_step_visible_and_the_disclosure_local_to_this_chat() {
        let mut state = State::default();
        island_dock::measure(&state, 320.0, 760.0, 0.0, true);
        state.plans.insert(
            "t".into(),
            (0..10)
                .map(|i| {
                    (
                        format!("Step {i}"),
                        if i == 7 { "in_progress" } else { "pending" }.into(),
                        0,
                        vec![],
                    )
                })
                .collect(),
        );
        state.messages.push(json!({"task_id":"t","streaming":true}));
        let mut rt = rune::Runtime::new(
            state,
            |s, _| {
                let k = theme::kit(false);
                Checklist::read(s, &s.messages[0])
                    .unwrap()
                    .render(s, &k, false, || text("Bot"))
                    .0
                    .unwrap()
            },
            (320.0, 760.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let count = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .filter(|e| e.text.as_deref().is_some_and(|t| t.starts_with("Step ")))
                .count()
        };
        assert_eq!(count(&rt), 4);
        assert!(rt.find("checklist-0-t-item-7").is_some());
        let (x, y) = rt.find("checklist-0-t").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(count(&rt), 10);
        rt.update(|s, _| {
            s.begin_chat_view();
        });
        rt.frame(0.0);
        assert_eq!(count(&rt), 4);
    }

    #[test]
    fn a_waiting_or_stopped_task_never_spins_or_turns_an_error_into_success() {
        let state = State::default();
        let mut m = json!({
            "task_id":"t", "streaming":true, "steps":[["Review","in_progress",0,[]]],
            "activity":{"bots":[{"status":"waiting"}]}
        });
        assert!(!Checklist::read(&state, &m).unwrap().active);
        m["activity"] = json!({"finished":true});
        let list = Checklist::read(&state, &m).unwrap();
        assert!(!list.active && !list.live && !list.complete);
        m["streaming"] = json!(false);
        m["steps"][0][1] = json!("completed");
        m["failed"] = json!(true);
        assert!(!Checklist::read(&state, &m).unwrap().complete);
        m["steps"] = json!([["Invalid"]]);
        assert!(Checklist::read(&state, &m).is_none());
    }
}
