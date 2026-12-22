//! Collaborations open on their workspace. The board projects
//! the same plan snapshot the server uses to schedule and confirm work.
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
}

pub(super) fn showing_roster(s: &State) -> bool {
    !viewing_history(s) && !proposed(s) && active(s).is_none()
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
    s.collaboration_ui.records
}

pub(crate) fn workspace_visible(s: &State) -> bool {
    !viewing_history(s) && s.is_room_selected()
}

pub(super) fn return_to_workspace(s: &mut State) {
    if viewing_history(s) {
        s.record_last_read_entry();
    }
    s.collaboration_ui = Ui::default();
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

fn caption(k: &Kit, words: impl Into<String>) -> El {
    text(words.into())
        .font(font(k, 12.0, 400.0))
        .color(k.c.text_muted)
        .max_lines(1)
}

fn byline(k: &Kit, s: &State, bot: &Value) -> El {
    row()
        .center_y()
        .gap(5.0)
        .min_w(0.0)
        .child(crate::art::avatar(s, bot, 24.0, k.dark))
        .child(
            text(bot_name(bot))
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .shrink()
                .max_lines(1),
        )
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
    Button::new(label)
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
        .key(key)
}

fn adjust(k: &Kit, proposed: bool) -> El {
    Button::new(if proposed {
        tr("调整分工")
    } else {
        tr("重新规划")
    })
    .variant(ButtonVariant::Ghost)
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
        .gap(8.0)
        .key("coord-detail")
        .child(
            row()
                .center_y()
                .gap(8.0)
                .child(byline(k, s, member(s, &task["bot_id"])).grow(1.0))
                .children((p["phase"] != "proposed").then(|| caption(k, status(task))))
                .child(icon_key::icon_key(
                    "coord-close",
                    tr("收起"),
                    &icons::X,
                    28.0,
                    k,
                    icon_key::Look::inline(),
                    |s| s.collaboration_ui.detail = None,
                )),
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
            text(format!("{} · {}", tr("前置任务"), upstream.join(" / ")))
                .font(font(k, 13.0, 400.0))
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
pub(super) fn proposal(s: &State, k: &Kit, width: f32) -> El {
    let Some(plan) = current(s).filter(|p| p["phase"] == "proposed") else {
        return el();
    };
    let count = t("{0} 项任务", &[&plan.list("tasks").len().to_string()]);
    let width = width.min(timeline::REPLY_WIDTH);
    let body = match selected(s, plan) {
        Some(i) => detail(k, s, plan, i),
        None => flow::graph(s, k, plan, width - 24.0),
    };
    theme::card(k)
        .max_w(width)
        .key("coord-plan")
        .mb(14.0)
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .child(
            row()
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
                        .min_w(0.0),
                )
                .child(caption(k, count))
                .child(caption(k, tr("待确认")).color(k.c.warning.fg)),
        )
        .child(body)
        .child(
            row()
                .w_full()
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
    list_row::states(k, theme::card(k).role("button").focusable(true), false)
}

fn task_card(s: &State, k: &Kit, task: &Value, i: usize, lane: usize) -> El {
    let card = action_card(k)
        .key(format!("coord-task-{i}"))
        .label(title(task))
        .on_press(move |s: &mut State| inspect(s, i))
        .gap(6.0)
        .px(10.0)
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
        let mut card = card.child(caption(k, status(task)).color(theme::danger(k)));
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
                .map(|step| caption(k, step).color(k.c.text_accent))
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

fn board(s: &State, k: &Kit, p: &Value, width: f32) -> El {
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
    const GAP: f32 = 8.;
    const MIN_LANE: f32 = 136.;
    let visible = (((width + GAP) / (MIN_LANE + GAP)) as usize).clamp(1, LANES.len());
    let col_w = ((width + GAP) / visible as f32 - GAP).max(1.);
    let mut lanes = row()
        .key("coord-board")
        .grow(1.0)
        .min_h(140.0)
        .w_full()
        .gap(GAP)
        .scroll_x()
        .items_stretch()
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
        lanes = lanes.on_mount(move |_: &mut State, tx| {
            tx.scroll_to_x("coord-board", (col_w + GAP) * first as f32);
        });
    }
    lanes.children(groups.iter().enumerate().map(|(j, items)| {
        let report = report.filter(|(column, _)| *column == j);
        let waiting = if j == 3 { waiting.as_slice() } else { &[] };
        let count = items.len() + usize::from(report.is_some()) + waiting.len();
        let cards = col()
            .key(format!("coord-lane-cards-{j}"))
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .gap(8.0)
            .px(7.0)
            .pb(8.0)
            .children(
                waiting
                    .iter()
                    .enumerate()
                    .map(|(i, (index, what))| chat_side::ask(s, k, i, *index, what.clone())),
            )
            .children(items.iter().map(|&i| task_card(s, k, &tasks[i], i, j)))
            .children(report.map(|(_, label)| {
                action_card(k)
                    .key("coord-report")
                    .label(tr(label))
                    .on_press(open_records)
                    .px(10.0)
                    .py(10.0)
                    .gap(6.0)
                    .child(
                        text(tr(label))
                            .font(font(k, 14.0, 600.0))
                            .color(k.c.text_base),
                    )
                    .child(byline(k, s, member(s, &p["commander"])))
            }));
        col()
            .key(format!("coord-lane-{j}"))
            .w(col_w)
            .min_w(col_w)
            .radius(radius::LG)
            .fill(theme::well_fill(k))
            .child(
                row()
                    .center_y()
                    .px(10.0)
                    .py(10.0)
                    .gap(6.0)
                    .child(
                        el().size(9.0, 9.0)
                            .radius(radius::PILL)
                            .border(2.0, tone(k, j))
                            .a11y_hidden(),
                    )
                    .child(
                        text(tr(LANES[j]))
                            .font(font(k, 13.0, 600.0))
                            .color(k.c.text_base)
                            .shrink()
                            .max_lines(1),
                    )
                    .child(caption(k, count.to_string())),
            )
            .child(parts::bare_scrollbar(k, cards))
    }))
}

fn updates(s: &State, k: &Kit, p: &Value) -> El {
    let commander = member(s, &p["commander"]);
    let line = s.messages.iter().rev().find_map(|m| {
        if m["role"] == "assistant" && (m["speaker"].is_null() || m["speaker"] == p["commander"]) {
            return conversation::latest_thinking_preview(m.str_nonempty("text")?);
        }
        None
    });
    list_row::pressable(k, false)
        .key("coord-records")
        .max_w(timeline::REPLY_WIDTH)
        .self_center()
        .min_h(36.0)
        .label(tr("对话记录"))
        .on_press(open_records)
        .child(crate::art::avatar(s, commander, 28.0, k.dark))
        .child(
            text(line.unwrap_or_else(|| bot_name(commander).into()))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .max_lines(1),
        )
        .child(caption(k, tr("对话记录")))
        .child(
            rune::icon(&icons::CHEVRON_RIGHT, 14.0)
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

fn header(s: &State, k: &Kit, p: &Value, width: f32, count: &str, ratio: f32) -> El {
    let phase = p.str_nonempty("phase").unwrap_or_default();
    let mut tools = row().gap(6.0).center_y().flex_wrap().justify_end();
    if s.collaboration_ui.records || s.collaboration_ui.flow || selected(s, p).is_some() {
        tools = tools.child(button("coord-back", tr("返回看板"), k, return_to_workspace));
    } else {
        tools = tools.child(button("coord-flow", tr("分工图"), k, |s| {
            s.collaboration_ui.flow = true
        }));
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
            let index = selected(s, p)
                .filter(|i| failed_indices.contains(i))
                .or_else(|| (failed_indices.len() == 1).then(|| failed_indices[0]));
            tools
                .child(adjust(k, false))
                .child(control(s, k, p, "retry", index))
        }
        _ => tools,
    };
    let narrow = width
        < if matches!(phase, "review" | "failed") {
            700.0
        } else {
            530.0
        };
    let title = row()
        .gap(8.0)
        .center_y()
        .min_w(0.0)
        .grow(1.0)
        .child(
            text(title(p))
                .key("coord-title")
                .role("heading")
                .font(font(k, if narrow { 15.0 } else { 20.0 }, 600.0))
                .color(k.c.text_base)
                .max_lines(1)
                .min_w(0.0)
                .grow(1.0),
        )
        .children((!narrow).then(|| parts::progress(k, ratio, k.c.success.fg, count.into()).w(98.)))
        .child(caption(k, count));
    if narrow {
        col().gap(5.0).w_full().child(title).child(tools)
    } else {
        row().gap(8.0).center_y().w_full().child(title).child(tools)
    }
}

fn roster(s: &State, k: &Kit, room: &Value, width: f32) -> El {
    let name = room
        .str_nonempty("name")
        .map(str::to_owned)
        .unwrap_or_else(|| tr("协作"));
    let members = room.list("members");
    let lead = room::commander(s, room);
    let id = room["id"].as_str().unwrap_or_default().to_owned();
    let heading = row()
        .key("coord-identity")
        .w_full()
        .center_y()
        .gap(10.)
        .py(12.)
        .child(crate::art::avatar(s, room, 44., k.dark))
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(3.)
                .child(
                    text(name)
                        .key("coord-title")
                        .role("heading")
                        .font(font(k, 18., 600.))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .truncate(),
                )
                .child(caption(
                    k,
                    if room["room_mode"] == room::COMMANDER {
                        tr("指挥官")
                    } else {
                        tr("自由讨论")
                    },
                )),
        )
        .child(icon_button_off(
            "room-members-btn",
            tr("成员和名称"),
            &panels::icons::PENCIL,
            28.,
            k,
            !s.ready || s.busy,
            move |s| room::open(s, Some(&id)),
        ));
    let rows = members
        .iter()
        .filter_map(|id| {
            let bot = member(s, id);
            if bot.is_null() {
                return None;
            }
            let is_lead = lead.is_some_and(|lead| lead["id"] == *id);
            let mut line = row()
                .role("listitem")
                .w_full()
                .min_h(48.)
                .gap(8.)
                .center_y()
                .child(crate::art::avatar(s, bot, 30., k.dark))
                .child(
                    text(bot_name(bot))
                        .font(font(k, 14., 500.))
                        .color(k.c.text_base)
                        .min_w(0.)
                        .grow(1.)
                        .max_lines(1)
                        .truncate(),
                );
            if is_lead {
                line = line.child(badge::badge(tr("指挥官"), badge::Tone::Iris, k));
            }
            if let Some((source, model)) = panels::reply_model(s, bot, None) {
                let mark = panels::providers::provider_mark_at(&source, k, 15.);
                line = line.child(if width < 300. && is_lead {
                    mark.help(model)
                } else {
                    row()
                        .center_y()
                        .gap(5.)
                        .max_w(width * 0.4)
                        .min_w(0.)
                        .child(mark)
                        .child(caption(k, model).min_w(0.).truncate())
                });
            }
            Some(line)
        })
        .collect();
    theme::card(k)
        .key("coord-members")
        .label(tr("协作成员"))
        .px(14.)
        .child(heading)
        .child(theme::hairline(k))
        .child(divided(k, rows))
}

fn records_card(s: &State, k: &Kit, room: &Value) -> El {
    let mut rows = vec![
        row()
            .center_y()
            .gap(6.)
            .min_h(40.)
            .child(
                text(tr("对话记录"))
                    .font(font(k, 14., 600.))
                    .color(k.c.text_base)
                    .grow(1.)
                    .min_w(0.),
            )
            .children(sidebar::approval_badge(
                room["pending_actions"].as_u64().unwrap_or(0),
                k,
            ))
            .child(
                rune::icon(&icons::CHEVRON_RIGHT, 15.)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            ),
    ];
    let recent: Vec<_> = s
        .messages
        .iter()
        .rev()
        .filter_map(|m| {
            let author = match m["role"].as_str()? {
                "user" => tr(s.other_author(m).unwrap_or("我")),
                "assistant" | "file" => room::speaker(s, room, m)
                    .map(bot_name)
                    .unwrap_or("Bot")
                    .to_owned(),
                _ => return None,
            };
            let line = m
                .str_nonempty("text")
                .and_then(conversation::latest_thinking_preview)
                .or_else(|| {
                    let file = m.list("attachments").first().or_else(|| m.get("file"))?;
                    Some(
                        file.str_nonempty("filename")
                            .or_else(|| file.str_nonempty("name"))
                            .map(str::to_owned)
                            .unwrap_or_else(|| tr("附件")),
                    )
                })?;
            let line = crate::presentation::redact_text(&line, &[]);
            Some(
                row()
                    .center_y()
                    .gap(10.)
                    .min_h(38.)
                    .child(
                        text(author)
                            .font(font(k, 13., 500.))
                            .color(k.c.text_base)
                            .max_w(96.)
                            .max_lines(1)
                            .truncate(),
                    )
                    .child(caption(k, line).grow(1.).min_w(0.).truncate()),
            )
        })
        .take(3)
        .collect();
    if recent.is_empty() {
        let line = room
            .str_nonempty("last_message_preview")
            .or_else(|| {
                room.str_nonempty("last_preview")
                    .filter(|_| room["team"]["private"] != true)
            })
            .map(|line| crate::presentation::redact_text(line, &[]))
            .unwrap_or_else(|| {
                tr(if s.chat_loading {
                    "正在读取"
                } else {
                    "还没有消息"
                })
            });
        rows.push(
            row()
                .min_h(38.)
                .center_y()
                .child(caption(k, line).min_w(0.).truncate()),
        );
    } else {
        rows.extend(recent.into_iter().rev());
    }
    theme::card(k).child(
        list_row::pressable(k, false)
            .key("coord-records")
            .label(tr("对话记录"))
            .px(14.)
            .on_press(open_records)
            .child(divided(k, rows)),
    )
}

pub(super) fn content(
    room: &Value,
    s: &State,
    k: &Kit,
    history: El,
    available: f32,
    height: f32,
    [left, right]: [f32; 2],
) -> El {
    let width = (available - left - right).max(1.0);
    let page = col().key("coord-work").grow(1.).min_h(0.).min_w(0.).gap(8.);
    let Some(p) = active(s) else {
        if viewing_history(s) {
            return page
                .child(row().pl(left).pr(right).child(button(
                    "coord-back",
                    tr("返回协作"),
                    k,
                    return_to_workspace,
                )))
                .child(history);
        }
        let mut body = col()
            .w_full()
            .max_w(timeline::REPLY_WIDTH)
            .self_center()
            .gap(12.);
        if proposed(s) {
            body = body.child(proposal(s, k, width));
        } else {
            body = body.child(roster(s, k, room, width));
        }
        body = body.child(records_card(s, k, room));
        return page.child(parts::bare_scrollbar(
            k,
            col()
                .key("coord-overview")
                .scroll(ScrollSpec::default())
                .grow(1.)
                .min_h(0.)
                .pl(left)
                .pr(right)
                .py(8.)
                .child(body),
        ));
    };
    let tasks = p.list("tasks");
    let n = tasks.iter().filter(|t| t["status"] == "completed").count();
    let count = reporting(p)
        .map(tr)
        .unwrap_or_else(|| t("{0}/{1} 完成", &[&n.to_string(), &tasks.len().to_string()]));
    let heading = header(s, k, p, width, &count, n as f32 / tasks.len() as f32);
    let mut page = page.child(col().pl(left).pr(right).child(heading));
    if s.collaboration_ui.records {
        return page.child(history);
    }
    let mut body = col()
        .key("coord-content")
        .pl(left)
        .pr(right)
        .min_h(0.0)
        .grow(1.0)
        .gap(6.0);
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
                        .px(14.0)
                        .py(10.0)
                        .max_w(timeline::REPLY_WIDTH)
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
        body = body.child(board(s, k, p, width));
    }
    if height < 570.0 {
        body = body.scroll(ScrollSpec::default());
    }
    page = page.child(body);
    page.child(col().pl(left).pr(right).child(updates(s, k, p)))
}

#[cfg(test)]
mod tests;
