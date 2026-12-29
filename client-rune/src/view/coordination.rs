//! Commander rooms keep the conversation and composer. When a plan is running
//! or awaiting review, the execution board projects the server's plan snapshot.
use super::icon_key::keeps_typing;
use super::*;
use crate::theme::{self, Button, radius};
use genmubot_client_core::i18n::t;
use rune_kit::ButtonVariant;

#[cfg(any(test, feature = "fixtures"))]
pub(crate) mod fixture;
mod flow;

#[derive(Default)]
pub(crate) struct Ui {
    records: bool,
    flow: bool,
    detail: Option<(String, usize)>,
}

fn current(s: &State) -> Option<&Value> {
    let id = s.selected.as_deref()?;
    let room = s.bots.iter().find(|b| b["id"] == id)?;
    let plan = &room["coordination"];
    (room["room_mode"] == room::COMMANDER
        && plan.str_nonempty("plan_id").is_some()
        && !plan.list("tasks").is_empty())
    .then_some(plan)
}

pub(super) fn proposed(s: &State) -> bool {
    current(s).is_some_and(|p| p["phase"] == "proposed")
}

pub(crate) fn open_records(s: &mut State) {
    s.collaboration_ui.records = true;
    s.collaboration_ui.detail = None;
    s.collaboration_ui.flow = false;
    s.record_last_read_entry();
}

fn active(s: &State) -> Option<&Value> {
    current(s).filter(|p| {
        matches!(
            p["phase"].as_str(),
            Some("running" | "paused" | "review" | "done" | "failed")
        )
    })
}

pub(super) fn viewing_history(s: &State) -> bool {
    s.collaboration_ui.records || active(s).is_none()
}

pub(crate) fn workspace_visible(s: &State) -> bool {
    s.collaborating() && !viewing_history(s)
}

pub(super) fn return_to_workspace(s: &mut State) {
    if s.collaboration_ui.records {
        s.record_last_read_entry();
    }
    s.collaboration_ui = Ui::default();
}

fn acknowledge_room_unread(s: &mut State, room_id: &str) {
    s.unread_divider_after = None;
    s.pending_unread_divider = false;
    if let Some(bot) = s.bots.iter_mut().find(|b| b["id"] == room_id) {
        bot["unread"] = Value::Bool(false);
        bot["unread_cursor"] = Value::from(0);
    }
    let seen = crate::model::max_message_entry_id(&s.messages).or_else(|| {
        s.chat_read_point
            .as_ref()
            .map(|point| point.cursor)
            .filter(|&cursor| cursor > 0)
    });
    if let Some(id) = seen {
        s.record_last_read_for(s.draft_key(), id, false);
    }
}

fn member<'a>(s: &'a State, id: &Value) -> &'a Value {
    s.bots
        .iter()
        .find(|b| b["id"] == *id)
        .unwrap_or(&Value::Null)
}

fn bot_name(bot: &Value) -> &str {
    bot.str_nonempty("name").unwrap_or("Bot")
}

fn title(task: &Value) -> &str {
    task["title"].as_str().unwrap_or_default()
}

fn deps(task: &Value) -> impl Iterator<Item = usize> + '_ {
    task.list("depends_on")
        .iter()
        .filter_map(|v| v.as_u64()?.try_into().ok())
}

fn status(task: &Value) -> String {
    tr(match task["status"].as_str() {
        Some("completed") => "已完成",
        Some("running") => "进行中",
        Some("failed") => "失败",
        Some("cancelled") => "已取消",
        _ => "待开始",
    })
}

fn status_el(task: &Value, k: &Kit) -> El {
    if matches!(task["status"].as_str(), Some("failed" | "cancelled")) {
        badge::badge(status(task), badge::Tone::Danger, k)
    } else {
        caption(k, status(task))
    }
}

fn caption(k: &Kit, words: impl Into<String>) -> El {
    text(words.into())
        .font(font(k, 12.0, 400.0))
        .color(k.c.text_muted)
        .max_lines(1)
}

fn byline(k: &Kit, s: &State, bot: &Value) -> El {
    row()
        .center_y()
        .gap(6.0)
        .min_w(0.0)
        .child(crate::art::avatar(s, bot, 24.0, k.dark))
        .child(
            text(bot_name(bot))
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_muted)
                .min_w(0.0)
                .shrink()
                .max_lines(1)
                .truncate(),
        )
}

fn tool_button(
    key: impl Into<String>,
    label: String,
    k: &Kit,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let button = Button::new(label)
        .variant(ButtonVariant::Ghost)
        .on_press(on_press)
        .build_wrapped(k)
        .key(key.into());
    keeps_typing(button, super::quota::PHONE)
}

fn control(s: &State, k: &Kit, p: &Value, action: &'static str, index: Option<usize>) -> El {
    control_with_key(s, k, p, format!("coord-{action}"), action, index)
}

fn control_with_key(
    s: &State,
    k: &Kit,
    p: &Value,
    key: String,
    action: &'static str,
    index: Option<usize>,
) -> El {
    let (label, primary) = match action {
        "start" => (tr("确认开工"), true),
        "pause" => (tr("暂停"), false),
        "resume" => (tr("继续"), false),
        "retry" => (tr("重试"), true),
        "approve" => (tr("确认交付"), true),
        _ => return el(),
    };
    let room = s.selected.clone().unwrap_or_default();
    let plan_id = p["plan_id"].as_str().unwrap_or_default().to_owned();
    let phase = p["phase"].clone();
    let disabled = !s.ready || s.busy;
    let button = Button::new(label)
        .variant(if primary {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Neutral
        })
        .disabled(disabled)
        .on_press(move |s| {
            if s.ready
                && !s.busy
                && s.selected.as_deref() == Some(room.as_str())
                && current(s)
                    .is_some_and(|plan| plan["plan_id"] == plan_id && plan["phase"] == phase)
            {
                acknowledge_room_unread(s, &room);
                s.collaboration_ui = Ui::default();
                s.dispatch(Action::Coordinate {
                    room: room.clone(),
                    plan_id: plan_id.clone(),
                    action: action.to_owned(),
                    index,
                });
            }
        })
        .build_wrapped(k)
        .key(key);
    keeps_typing(button, super::quota::PHONE)
}

fn adjust(k: &Kit, proposed: bool) -> El {
    Button::new(if proposed {
        tr("调整分工")
    } else {
        tr("重新规划")
    })
    .variant(ButtonVariant::Neutral)
    .on_press_tx(move |s, tx| {
        if !proposed {
            open_records(s);
        }
        tx.focus("input", true);
    })
    .build_wrapped(k)
    .key("coord-adjust")
}

fn inspect(s: &mut State, i: usize) {
    if let Some(p) = current(s)
        && let Some(id) = p.str_nonempty("plan_id")
        && i < p.list("tasks").len()
    {
        s.collaboration_ui.detail = Some((id.to_owned(), i));
    }
}

fn selected(s: &State, plan: &Value) -> Option<usize> {
    let (id, index) = s.collaboration_ui.detail.as_ref()?;
    (plan["plan_id"] == *id && *index < plan.list("tasks").len()).then_some(*index)
}

fn detail(k: &Kit, s: &State, p: &Value, i: usize) -> El {
    let task = &p["tasks"][i];
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .key("coord-detail")
        .child(
            row()
                .center_y()
                .gap(8.0)
                .child(byline(k, s, member(s, &task["bot_id"])).grow(1.0))
                .children((p["phase"] != "proposed").then(|| status_el(task, k)))
                .child(
                    icon_key::icon_key(
                        "coord-close",
                        tr("收起"),
                        &icons::X,
                        28.0,
                        k,
                        icon_key::Look::inline(),
                        |s| s.collaboration_ui.detail = None,
                    )
                    .help(tr("收起")),
                ),
        )
        .child(
            text(title(task))
                .font(font(k, 15.0, 600.0))
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
    let upstream = deps(task)
        .filter_map(|j| p.list("tasks").get(j))
        .map(title)
        .collect::<Vec<_>>();
    if !upstream.is_empty() {
        card = card.child(
            text(format!("{}\u{2003}{}", tr("前置任务"), upstream.join(", ")))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }
    for field in ["instruction", "summary"] {
        if let Some(body) = task.str_nonempty(field).filter(|b| *b != title(task)) {
            let is_failure = field == "summary"
                && matches!(task["status"].as_str(), Some("failed" | "cancelled"));
            card = card.child(theme::hairline(k)).child(
                text(body)
                    .font(font(k, 14.0, 400.0))
                    .color(if is_failure {
                        theme::danger(k)
                    } else {
                        k.c.text_base
                    })
                    .wrap_anywhere()
                    .selectable(true),
            );
        }
    }
    if matches!(p["phase"].as_str(), Some("failed" | "running" | "paused"))
        && matches!(task["status"].as_str(), Some("failed" | "cancelled"))
    {
        card = card.child(row().w_full().justify_end().child(control_with_key(
            s,
            k,
            p,
            "coord-detail-retry".into(),
            "retry",
            Some(i),
        )));
    }
    card
}

/// The last virtual row of the existing conversation, above its composer.
/// Concentric geometry: outer card `radius::XL` (`16pt`) = `8pt` inset + inner graph `radius::MD` (`8pt`).
pub(super) fn proposal(s: &State, k: &Kit, width: f32) -> El {
    let Some(plan) = current(s).filter(|p| p["phase"] == "proposed") else {
        return el();
    };
    let count = t("{0} 项任务", &[&plan.list("tasks").len().to_string()]);
    let width = width.min(timeline::REPLY_WIDTH);
    let body = match selected(s, plan) {
        Some(i) => col().px(6.0).py(4.0).child(detail(k, s, plan, i)),
        None => flow::graph(s, k, plan, (width - 16.0).max(120.0)),
    };
    let (heading, _) = rune::text::measure(title(plan), &[], font(k, 15.0, 600.0), None);
    theme::card(k)
        .radius(radius::XL)
        .max_w(width)
        .key("coord-plan")
        .mb(14.0)
        .padding(8.0)
        .gap(10.0)
        .child(
            row()
                .px(6.0)
                .pt(4.0)
                .center_y()
                .gap(8.0)
                .flex_wrap()
                .child(
                    text(title(plan))
                        .role("heading")
                        .font(font(k, 15.0, 600.0))
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .grow(1.0)
                        .flex_basis(heading.ceil() + 1.0)
                        .min_w(0.0),
                )
                .child(caption(k, count).self_center())
                .child(badge::badge(tr("待确认"), badge::Tone::Warning, k).self_center()),
        )
        .child(body)
        .child(
            row()
                .w_full()
                .px(4.0)
                .pb(2.0)
                .center_y()
                .gap(8.0)
                .flex_wrap()
                .justify_end()
                .child(adjust(k, true))
                .child(control(s, k, plan, "start", None)),
        )
}

// A completed step hands its output to each running dependent.
const LANES: [&str; 5] = ["待开始", "进行中", "交接中", "等你处理", "已完成"];

fn lane(tasks: &[Value], i: usize) -> usize {
    match tasks[i]["status"].as_str() {
        Some("running") => 1,
        Some("failed" | "cancelled") => 3,
        Some("completed")
            if tasks
                .iter()
                .any(|t| t["status"] == "running" && deps(t).any(|j| j == i)) =>
        {
            2
        }
        Some("completed") => 4,
        _ => 0,
    }
}

fn tone(k: &Kit, lane: usize) -> Color {
    match lane {
        1 => k.c.bg_accent,
        2 => k.c.text_accent,
        3 => k.c.warning.fg,
        4 => k.c.success.fg,
        _ => k.c.text_muted,
    }
}

fn active_step<'a>(s: &'a State, task: &Value) -> Option<&'a str> {
    if task["status"] != "running" {
        return None;
    }
    s.plans
        .get(task.str_nonempty("task_id")?)?
        .iter()
        .find(|step| step.1 == "in_progress")
        .map(|step| step.0.as_str())
}

fn action_card(k: &Kit) -> El {
    let card = theme::card(k).role("button").focusable(true);
    list_row::states(k, keeps_typing(card, super::quota::PHONE), false)
}

fn task_card(s: &State, k: &Kit, task: &Value, i: usize, lane: usize) -> El {
    let card = action_card(k)
        .key(format!("coord-task-{i}"))
        .focus_return("coord-back")
        .label(title(task))
        .on_press(move |s: &mut State| inspect(s, i))
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .child(
            text(title(task))
                .font(font(k, 14.0, 600.0))
                .color(k.c.text_base)
                .wrap_anywhere()
                .max_lines(3),
        )
        .child(byline(k, s, member(s, &task["bot_id"])));
    if lane == 3 {
        let mut card = card.child(badge::badge(status(task), badge::Tone::Danger, k).self_start());
        if let Some(summary) = task.str_nonempty("summary").filter(|b| *b != title(task)) {
            card = card.child(
                text(summary)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .max_lines(2)
                    .wrap_anywhere(),
            );
        }
        card
    } else {
        card.children(
            active_step(s, task)
                .map(|step| caption(k, step).color(k.c.text_accent).truncate())
                .or_else(|| {
                    task.str_nonempty("summary")
                        .filter(|b| *b != title(task))
                        .map(|summary| {
                            text(summary)
                                .font(font(k, 12.0, 400.0))
                                .color(k.c.text_muted)
                                .max_lines(2)
                                .wrap_anywhere()
                        })
                }),
        )
    }
}

fn reporting(p: &Value) -> Option<&'static str> {
    match p["phase"].as_str() {
        Some("running") if p.str_nonempty("report").is_some() => Some("正在汇总"),
        Some("failed") if p.list("tasks").iter().all(|t| t["status"] == "completed") => {
            Some("汇总失败")
        }
        _ => None,
    }
}

/// Concentric lane geometry: outer well `radius::XL` (`16pt`) = `8pt` inset + inner `theme::card` (`8pt`).
/// Lanes wrap to their own cards (`items_start`) up to the viewport height so empty lanes never stretch
/// into tall blank monoliths.
fn board(s: &State, k: &Kit, p: &Value, width: f32, max_lane_h: f32) -> El {
    let tasks = p.list("tasks");
    let mut groups: [Vec<usize>; 5] = Default::default();
    for i in 0..tasks.len() {
        groups[lane(tasks, i)].push(i);
    }
    let report = match reporting(p) {
        Some(label) => Some((if p["phase"] == "running" { 1 } else { 3 }, label)),
        None if p["phase"] == "review" => Some((3, "查看交付内容")),
        _ => None,
    };
    let waiting = chat_side::waiting_entries(s);
    // Fit complete lanes even when the collaboration list occupies a second dock column.
    const GAP: f32 = 8.0;
    const MIN_LANE: f32 = 136.0;
    let visible = (((width + GAP) / (MIN_LANE + GAP)) as usize).clamp(1, LANES.len());
    let col_w = ((width + GAP) / visible as f32 - GAP).max(1.0);
    let mut lanes = row()
        .key("coord-board")
        .grow(1.0)
        .min_h(140.0)
        .w_full()
        .gap(GAP)
        .scroll_x()
        .items_start()
        .label(tr("任务看板"));
    if visible < LANES.len() {
        let first =
            if matches!(report, Some((3, _))) || !groups[3].is_empty() || !waiting.is_empty() {
                3
            } else if p["phase"] == "done" {
                4
            } else {
                1
            };
        let first = first.min(LANES.len() - visible);
        let plan_id = p.str_nonempty("plan_id").unwrap_or("plan");
        // Out-of-flow sentinel remounts whenever the active target lane advances (e.g. running -> review).
        lanes = lanes.child(
            el().key(format!("coord-focus-{plan_id}-{first}"))
                .size(0.0, 0.0)
                .absolute(0.0, 0.0)
                .inert()
                .a11y_hidden()
                .on_mount(move |_: &mut State, tx| {
                    tx.scroll_to_x("coord-board", (col_w + GAP) * first as f32);
                }),
        );
    }
    lanes.children(groups.iter().enumerate().map(|(j, items)| {
        let report = report.filter(|(column, _)| *column == j);
        let waiting = if j == 3 { waiting.as_slice() } else { &[] };
        let count = items.len() + usize::from(report.is_some()) + waiting.len();
        let lane_title = tr(LANES[j]);
        let mut column = col()
            .key(format!("coord-lane-{j}"))
            .w(col_w)
            .min_w(col_w)
            .max_h(max_lane_h)
            .radius(radius::XL)
            .fill(theme::well_fill(k))
            .child(
                row()
                    .w_full()
                    .center_y()
                    .px(12.0)
                    .py(10.0)
                    .gap(6.0)
                    .child(
                        el().size(8.0, 8.0)
                            .radius(radius::PILL)
                            .border(2.0, tone(k, j))
                            .self_center()
                            .a11y_hidden(),
                    )
                    .child(
                        text(lane_title.clone())
                            .font(font(k, 13.0, 600.0))
                            .color(if count > 0 {
                                k.c.text_base
                            } else {
                                k.c.text_muted
                            })
                            .min_w(0.0)
                            .grow(1.0)
                            .max_lines(1)
                            .truncate()
                            .help_when_truncated(&lane_title),
                    )
                    .child(caption(k, count.to_string()).self_center()),
            );
        if count > 0 {
            let cards = col()
                .key(format!("coord-lane-cards-{j}"))
                .min_h(0.0)
                .shrink()
                .scroll(ScrollSpec::default())
                .gap(8.0)
                .px(8.0)
                .pb(8.0)
                .children(waiting.iter().enumerate().map(|(i, (index, what))| {
                    theme::card(k).child(
                        chat_side::ask(s, k, i, *index, what.clone())
                            .radius(crate::theme::radius::MD),
                    )
                }))
                .children(items.iter().map(|&i| task_card(s, k, &tasks[i], i, j)))
                .children(report.map(|(_, label)| {
                    action_card(k)
                        .key("coord-report")
                        .focus_return("coord-back")
                        .label(tr(label))
                        .on_press(open_records)
                        .px(12.0)
                        .py(10.0)
                        .gap(8.0)
                        .child(
                            text(tr(label))
                                .font(font(k, 14.0, 600.0))
                                .color(k.c.text_base),
                        )
                        .child(byline(k, s, member(s, &p["commander"])))
                }));
            column = column.child(parts::bare_scrollbar(k, cards));
        }
        column
    }))
}

fn updates(s: &State, k: &Kit, p: &Value, narrow: bool) -> El {
    let commander = member(s, &p["commander"]);
    let line = s.messages.iter().rev().find_map(|m| {
        if m["role"] == "assistant" && (m["speaker"].is_null() || m["speaker"] == p["commander"]) {
            return conversation::latest_thinking_preview(m.str_nonempty("text")?);
        }
        None
    });
    let mut card = theme::card(k).w_full();
    if !narrow {
        card = card.max_w(timeline::REPLY_WIDTH);
    }
    card.child(
        keeps_typing(list_row::pressable(k, false), super::quota::PHONE)
            .key("coord-records")
            .focus_return("coord-back")
            .w_full()
            .min_h(36.0)
            .px(12.0)
            .gap(8.0)
            .label(tr("对话记录"))
            .on_press(open_records)
            .child(crate::art::avatar(s, commander, 24.0, k.dark))
            .child(
                text(line.unwrap_or_else(|| bot_name(commander).into()))
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .max_lines(1)
                    .truncate(),
            )
            .child(caption(k, tr("对话记录")).self_center())
            .child(
                rune::icon(&icons::CHEVRON_RIGHT, 14.0)
                    .color(k.c.icon_base)
                    .self_center()
                    .a11y_hidden(),
            ),
    )
}

fn header(s: &State, k: &Kit, p: &Value, width: f32, count: &str, ratio: f32) -> El {
    let phase = p.str_nonempty("phase").unwrap_or_default();
    let mut tools = row().gap(8.0).center_y().flex_wrap().justify_end();
    if s.collaboration_ui.records || s.collaboration_ui.flow || selected(s, p).is_some() {
        let back = tool_button("coord-back", tr("返回看板"), k, return_to_workspace);
        tools = tools.child(back.focus_return("coord-flow"));
    } else {
        let flow = tool_button("coord-flow", tr("分工图"), k, |s| {
            s.collaboration_ui.flow = true
        });
        // One takes the place of the other, and so does its focus.
        tools = tools.child(flow.focus_return("coord-back"));
    }
    tools = match phase {
        "running" if p.str_nonempty("report").is_none() => {
            tools.child(control(s, k, p, "pause", None))
        }
        "paused" => tools.child(control(s, k, p, "resume", None)),
        "review" => tools
            .child(adjust(k, false))
            .child(control(s, k, p, "approve", None)),
        "failed" => {
            let failed_indices: Vec<usize> = p
                .list("tasks")
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    matches!(t["status"].as_str(), Some("failed" | "cancelled")).then_some(i)
                })
                .collect();
            let detail_has_retry = selected(s, p).is_some_and(|i| failed_indices.contains(&i));
            let index = (failed_indices.len() == 1).then(|| failed_indices[0]);
            let tools = tools.child(adjust(k, false));
            if detail_has_retry {
                tools
            } else {
                tools.child(control(s, k, p, "retry", index))
            }
        }
        _ => tools,
    };
    let narrow = width
        < if matches!(phase, "review" | "failed") {
            700.0
        } else {
            530.0
        };
    let plan_title = title(p);
    let title_row = row()
        .gap(10.0)
        .center_y()
        .min_w(0.0)
        .grow(1.0)
        .child(
            text(plan_title)
                .key("coord-title")
                .role("heading")
                .font(font(k, if narrow { 15.0 } else { 20.0 }, 600.0))
                .color(k.c.text_base)
                .max_lines(1)
                .truncate()
                .help_when_truncated(plan_title)
                .min_w(0.0)
                .grow(1.0),
        )
        .children((!narrow).then(|| {
            working::ticks(
                k,
                ratio,
                16,
                k.c.success.fg,
                count.into(),
                s.motion.reduced_motion(),
            )
            .w(96.0)
            .self_center()
        }))
        .child(caption(k, count).self_center());
    if narrow {
        col().gap(8.0).w_full().child(title_row).child(tools)
    } else {
        row()
            .gap(12.0)
            .center_y()
            .w_full()
            .child(title_row)
            .child(tools)
    }
}

pub(super) fn content(
    s: &State,
    k: &Kit,
    history: El,
    available: f32,
    height: f32,
    [left, centered_left, right]: [f32; 3],
) -> El {
    let Some(p) = active(s) else {
        return history;
    };
    let width = (available - left - right).max(1.0);
    let tasks = p.list("tasks");
    let n = tasks.iter().filter(|t| t["status"] == "completed").count();
    let count = reporting(p)
        .map(tr)
        .unwrap_or_else(|| format!("{n}\u{2003}{}\u{2003}{}", tasks.len(), tr("已完成")));
    let heading = header(s, k, p, width, &count, n as f32 / tasks.len() as f32);
    let page = col()
        .key("coord-work")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .gap(10.0)
        .pt(4.0)
        .child(col().pl(left).pr(right).child(super::readable::readable(
            theme::card(k).px(12.0).py(8.0).child(heading),
        )));
    if s.collaboration_ui.records {
        return page.child(history);
    }
    let max_lane_h = (height - 188.0).max(180.0);
    let mut body = col()
        .key("coord-content")
        .pl(left)
        .pr(right)
        .min_h(0.0)
        .grow(1.0)
        .gap(8.0);
    if let Some(i) = selected(s, p) {
        body = body.child(parts::bare_scrollbar(
            k,
            col()
                .key("coord-details-scroll")
                .scroll(ScrollSpec::default())
                .grow(1.0)
                .min_h(0.0)
                .child(
                    theme::card(k)
                        .px(16.0)
                        .py(12.0)
                        .max_w(timeline::REPLY_WIDTH)
                        .w_full()
                        .self_center()
                        .child(detail(k, s, p, i)),
                ),
        ));
    } else if s.collaboration_ui.flow {
        body = body.child(parts::bare_scrollbar(
            k,
            col()
                .key("coord-flow-scroll")
                .scroll(ScrollSpec::default())
                .grow(1.0)
                .min_h(0.0)
                .child(flow::graph(s, k, p, width)),
        ));
    } else {
        body = body.child(board(s, k, p, width, max_lane_h));
    }
    if height < 570.0 {
        body = body.scroll(ScrollSpec::default());
    }
    let narrow = super::island_dock::narrow(s);
    page.child(super::readable::readable(body)).child(
        col()
            .w_full()
            .max_w(conversation::chat_column(s))
            .self_center()
            .pl(if narrow { 2.0 } else { centered_left })
            .pr(if narrow {
                2.0
            } else {
                20.0 + timeline::owner_gutter(s)
            })
            .pb(4.0)
            .child(updates(s, k, p, narrow)),
    )
}

#[cfg(test)]
mod tests;
