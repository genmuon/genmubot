use super::*;

pub(in crate::view) fn moment(seconds: i64) -> String {
    let Some(time) = chrono::DateTime::from_timestamp(seconds, 0) else {
        return String::new();
    };
    let local = time.with_timezone(&chrono::Local);
    let language = genmubot_client_core::i18n::current();
    if language == "en" {
        local.format("%m/%d, %I:%M %p").to_string()
    } else {
        let day = crate::view::written_day(local.date_naive(), language, false);
        format!("{day} {}", local.format("%H:%M"))
    }
}

pub(in crate::view) fn watch_label(path: &str) -> String {
    let named = if path == "files" {
        tr("公司空间")
    } else if let Some(rest) = path.strip_prefix("files/") {
        let rest = rest.trim_matches('/');
        if rest.is_empty() {
            tr("公司空间")
        } else {
            format!("{}/{rest}", tr("公司空间"))
        }
    } else if let Some(rest) = path.strip_prefix("mine/") {
        let rest = rest.trim_matches('/');
        if rest.is_empty() {
            tr("我的资料")
        } else {
            rest.to_owned()
        }
    } else if path == "mine" || path.is_empty() {
        tr("我的资料")
    } else {
        path.to_owned()
    };
    genmubot_client_core::i18n::t("「{0}」有改动时", &[&named])
}

pub(in crate::view) fn schedule(value: &str) -> String {
    let fields = value.split_whitespace().collect::<Vec<_>>();
    if fields.len() != 5 {
        return value.into();
    }
    let [minute, hour, date, month, week] = [fields[0], fields[1], fields[2], fields[3], fields[4]];
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let clock = format!(
        "{hour}:{}",
        if minute.len() < 2 {
            format!("0{minute}")
        } else {
            minute.into()
        }
    );
    if month == "*" && digits(minute) && digits(hour) {
        if date == "*" && week == "*" {
            return genmubot_client_core::i18n::t("每天 {0}", &[&clock]);
        }
        if date == "*" && week == "1-5" {
            return genmubot_client_core::i18n::t("工作日 {0}", &[&clock]);
        }
        if date == "*" && matches!(week, "0,6" | "6,0") {
            return genmubot_client_core::i18n::t("周末 {0}", &[&clock]);
        }
        if date == "*"
            && week.len() == 1
            && let Ok(day) = week.parse::<usize>()
            && day <= 7
        {
            let language = genmubot_client_core::i18n::current();
            let name = if matches!(language, "zh" | "zh-Hant") {
                ["日", "一", "二", "三", "四", "五", "六"][day % 7].to_owned()
            } else {
                // 2024-01-07 was a Sunday, the first day in a cron expression.
                let date = chrono::NaiveDate::from_ymd_opt(2024, 1, 7 + (day % 7) as u32).unwrap();
                date.format_localized("%A", crate::view::calendar_locale(language))
                    .to_string()
            };
            return genmubot_client_core::i18n::t("每周{0} {1}", &[&name, &clock]);
        }
        if digits(date) && week == "*" {
            return genmubot_client_core::i18n::t("每月 {0} 日 {1}", &[date, &clock]);
        }
    }
    if date == "*" && month == "*" && week == "*" {
        if minute == "0" && hour == "*" {
            return tr("每小时");
        }
        if hour == "*"
            && let Some(every) = minute.strip_prefix("*/").filter(|value| digits(value))
        {
            return genmubot_client_core::i18n::t("每 {0} 分钟", &[every]);
        }
        if minute == "0"
            && let Some(every) = hour.strip_prefix("*/").filter(|value| digits(value))
        {
            return genmubot_client_core::i18n::t("每 {0} 小时", &[every]);
        }
    }
    value.into()
}
pub(in crate::view) fn format_duration(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        let mins = secs / 60;
        let rem = secs % 60;
        format!("{mins}m {rem}s")
    }
}

pub(in crate::view) fn run_status(value: &str) -> String {
    tr(match value {
        "completed" => "完成",
        "failed" => "失败",
        "stopped" | "interrupted" => "已停止",
        "silent" => "没有要说的",
        _ => "运行中",
    })
}

pub(in crate::view) fn schedule_summary(routine: &Value) -> String {
    let one_off = routine["schedule"] == "@once";
    let ran_once = one_off && routine["last_run_at"].is_i64();
    match routine["watch"].as_str() {
        Some(path) => watch_label(path),
        // A one-off (`@once` on the server) says when, or that it has run.
        None if ran_once => tr("一次 · 已运行"),
        None if one_off => genmubot_client_core::i18n::t(
            "一次 · {0}",
            &[&moment(routine["next_run_at"].as_i64().unwrap_or(0))],
        ),
        None => schedule(routine["schedule"].as_str().unwrap_or("")),
    }
}

pub(super) fn view(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or("").to_owned();
    let path = Resource::Routines(id.clone()).path();
    let disabled = locked(s);
    let create_target = id.clone();
    let toolbar = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .justify_end()
        .child(super::super::panels::small_primary(
            k,
            "bot-routines-new",
            "新建",
            disabled,
            move |s| super::super::panels::routines::open_create(s, Some(&create_target)),
        ))
        .child(super::super::panels::small_action(
            k,
            "bot-routines-all",
            "全部",
            !s.ready,
            super::super::panels::routines::open,
        ));
    let mut page = col().w_full().gap(5.0).child(toolbar);
    if let Some(error) = error(s, &path, k) {
        page = page.child(error);
    }
    let Some(items) = s
        .panel_cache
        .get(&path)
        .and_then(|value| value["routines"].as_array())
    else {
        let target = id.clone();
        return page.child(muted(tr("正在读取…"), k)).child(
            button(
                k,
                "bot-routines-reload",
                tr("重新读取"),
                !s.ready,
                move |s| {
                    request(
                        s,
                        BotAction::ReadRoutines {
                            bot: target.clone(),
                        },
                        Resource::Routines(target.clone()),
                    )
                },
            )
            .self_start(),
        );
    };
    if items.is_empty() {
        return page.child(super::super::empty_note(k, "没有例行任务"));
    }
    for routine in items {
        let Some(rid) = routine["id"].as_str() else {
            continue;
        };
        if routine["bot_id"].as_str() != Some(&id) {
            continue;
        }
        let bot_sleeping = bot["sleeping"] == true
            || routine["bot_sleeping"] == true
            || super::super::quota::sleeping(s, &id);
        let name = routine["name"].as_str().unwrap_or("");
        let enabled = routine["enabled"] == true;
        let quiet = routine["quiet"] == true;
        let failures = routine["failure_count"].as_u64().unwrap_or(0);
        let one_off = routine["schedule"] == "@once";
        let ran_once = one_off && routine["last_run_at"].is_i64();
        let paused = !ran_once && !enabled && failures >= 3;
        let watch = routine["watch"].as_str();
        let base_schedule = schedule_summary(routine);
        let mut subtitle = base_schedule.clone();
        if enabled
            && watch.is_none()
            && !one_off
            && let Some(at) = routine["next_run_at"].as_i64()
        {
            subtitle += &genmubot_client_core::i18n::t(" · 下次 {0}", &[&moment(at)]);
        }
        let title = col()
            .grow(1.0)
            .min_w(0.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        text(name.to_owned())
                            .font(font(k, 13.0, 500.0).lh(crate::theme::line(k, 18.2)))
                            .color(k.c.text_base),
                    )
                    .children(bot_sleeping.then(|| {
                        super::super::badge::badge(
                            tr("已休眠"),
                            super::super::badge::Tone::Plain,
                            k,
                        )
                        .key(format!("bot-routine-sleeping-{rid}"))
                    })),
            )
            .child(
                text(subtitle)
                    .font(font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8)))
                    .color(k.c.text_muted),
            );
        let target = id.clone();
        let routine_id = rid.to_owned();
        let control = if paused {
            button(
                k,
                format!("bot-routine-resume-{rid}"),
                tr("恢复运行"),
                disabled,
                move |s| {
                    queue(
                        s,
                        BotAction::SetRoutineEnabled {
                            bot: target.clone(),
                            routine: routine_id.clone(),
                            enabled: true,
                        },
                    )
                },
            )
        } else {
            crate::theme::Toggle::new(enabled)
                .label(genmubot_client_core::i18n::t("启用 {0}", &[name]))
                .hide_label()
                .disabled(disabled || ran_once)
                .on_toggle(move |s: &mut State| {
                    queue(
                        s,
                        BotAction::SetRoutineEnabled {
                            bot: target.clone(),
                            routine: routine_id.clone(),
                            enabled: !enabled,
                        },
                    )
                })
                .build(k)
                .key(format!("bot-routine-enabled-{rid}"))
        };
        let mut item = crate::theme::card(k)
            .key(format!("bot-routine-{rid}"))
            .min_w(0.0)
            .child(
                row()
                    .w_full()
                    .min_h(32.0)
                    .px(10.0)
                    .py(3.0)
                    .gap(8.0)
                    .center_y()
                    .child(title)
                    .child(control),
            )
            .child(crate::theme::hairline(k));
        let target = id.clone();
        let routine_id = rid.to_owned();
        item = item.child(
            line("有事才说", k).child(
                crate::theme::Toggle::new(quiet)
                    .label(genmubot_client_core::i18n::t("{0} 有事才说", &[name]))
                    .hide_label()
                    .disabled(disabled)
                    .on_toggle(move |s: &mut State| {
                        queue(
                            s,
                            BotAction::SetRoutineQuiet {
                                bot: target.clone(),
                                routine: routine_id.clone(),
                                quiet: !quiet,
                            },
                        )
                    })
                    .build(k)
                    .key(format!("bot-routine-quiet-{rid}")),
            ),
        );
        if failures > 0 {
            let warning = if paused {
                tr("连续失败 3 次，已自动暂停")
            } else {
                genmubot_client_core::i18n::t("已连续失败 {0} 次。", &[&failures.to_string()])
            };
            let last_error = routine["last_error"].as_str().unwrap_or("").to_owned();
            let fix_bot = id.clone();
            let fix_name = name.to_owned();
            let fix_schedule = base_schedule.clone();
            let fix_prompt = routine["prompt"].as_str().unwrap_or("").to_owned();
            let fix_error = last_error.clone();
            let retry_bot = id.clone();
            let retry_rid = rid.to_owned();
            let retry_label = if paused {
                "恢复并重试"
            } else {
                "立即重试"
            };
            // The message gets the full card width; the buttons wrap below it instead of
            // squeezing it into a column a few characters wide.
            let mut block = col().w_full().gap(6.0).px(10.0).pb(8.0).child(
                copy(warning, k)
                    .color(crate::theme::danger(k))
                    .w_full()
                    .min_w(0.0),
            );
            if !last_error.is_empty() {
                block = block.child(
                    copy(last_error, k)
                        .color(crate::theme::danger(k))
                        .w_full()
                        .min_w(0.0),
                );
            }
            item = item.child(
                block.child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .justify_end()
                        .flex_wrap()
                        .child(super::super::panels::small_action(
                            k,
                            &format!("bot-routine-retry-{rid}"),
                            retry_label,
                            locked(s) || bot_sleeping,
                            move |s| {
                                queue(
                                    s,
                                    BotAction::RetryRoutine {
                                        bot: retry_bot.clone(),
                                        routine: retry_rid.clone(),
                                    },
                                );
                            },
                        ))
                        .child(super::super::panels::small_action(
                            k,
                            &format!("bot-routine-ai-fix-{rid}"),
                            "让 AI 修复",
                            !s.ready,
                            move |s| {
                                super::super::panels::routines::handoff_ai_fix(
                                    s,
                                    &fix_bot,
                                    &fix_name,
                                    &fix_schedule,
                                    &fix_prompt,
                                    &fix_error,
                                );
                            },
                        )),
                ),
            );
        }
        let target = id.clone();
        let routine_id = rid.to_owned();
        let expanded = s.bot_details.runs.contains(rid);
        item = item.child(
            row().mx(10.0).mb(8.0).child(
                super::super::quiet_disclosure(
                    k,
                    format!("bot-routine-runs-{rid}"),
                    tr("运行记录"),
                    expanded,
                )
                .on_press(move |s: &mut State| {
                    if s.bot_details.runs.remove(&routine_id) {
                        return;
                    }
                    s.bot_details.runs.insert(routine_id.clone());
                    request(
                        s,
                        BotAction::ReadRoutineRuns {
                            bot: target.clone(),
                            routine: routine_id.clone(),
                        },
                        Resource::RoutineRuns {
                            bot: target.clone(),
                            routine: routine_id.clone(),
                        },
                    );
                }),
            ),
        );
        if expanded {
            let mut runs_body = col().w_full().gap(5.0);
            let history_path = Resource::RoutineRuns {
                bot: id.clone(),
                routine: rid.into(),
            }
            .path();
            if let Some(error) = error(s, &history_path, k) {
                runs_body = runs_body.child(error);
            }
            if let Some(runs) = s
                .panel_cache
                .get(&history_path)
                .and_then(|value| value["runs"].as_array())
            {
                if runs.is_empty() {
                    runs_body = runs_body.child(super::super::empty_note(k, "还没有运行过"));
                }
                for (index, run) in runs.iter().enumerate() {
                    let raw_status = run["status"].as_str().unwrap_or("");
                    let state = run_status(raw_status);
                    let reply = run["reply"].as_str();
                    let run_error = run["error"].as_str().filter(|e| !e.is_empty());
                    let duration = run["duration_ms"].as_i64().map(format_duration);
                    let jump_bot = id.clone();
                    let jump_thread = run["thread"]
                        .as_str()
                        .filter(|thread| !thread.is_empty())
                        .map(str::to_owned);
                    let meta_text = run["at"].as_i64().map(|at| {
                        let mut parts = vec![moment(at)];
                        if reply.is_some() || run_error.is_some() {
                            parts.push(state.clone());
                        }
                        if let Some(dur) = &duration {
                            parts.push(dur.clone());
                        }
                        parts.join(" · ")
                    });
                    let jump = super::super::text_link(
                        k,
                        &format!("bot-routine-run-jump-{rid}-{index}"),
                        &tr("跳到对话"),
                        move |s| {
                            super::super::panels::routines::jump_to_bot(
                                s,
                                &jump_bot,
                                jump_thread.as_deref(),
                            );
                        },
                    );
                    let retry_failed = (raw_status == "failed").then(|| {
                        let retry_bot = id.clone();
                        let retry_rid = rid.to_owned();
                        let retry_off = disabled || bot_sleeping;
                        let link = super::super::text_link(
                            k,
                            &format!("bot-routine-run-retry-{rid}-{index}"),
                            &tr("重试"),
                            move |s| {
                                if !locked(s) && !bot_sleeping {
                                    queue(
                                        s,
                                        BotAction::RetryRoutine {
                                            bot: retry_bot.clone(),
                                            routine: retry_rid.clone(),
                                        },
                                    );
                                }
                            },
                        );
                        if retry_off {
                            link.disabled(true).opacity(0.45)
                        } else {
                            link
                        }
                    });
                    let mut record = col()
                        .w_full()
                        .gap(3.0)
                        .key(format!("bot-routine-run-{rid}-{index}"));
                    if let Some(err) = run_error {
                        record = record.child(copy(err, k).color(crate::theme::danger(k)));
                    }
                    if let Some(reply_text) = reply {
                        record = record.child(copy(reply_text, k));
                    } else if run_error.is_none() {
                        record = record.child(copy(&state, k));
                    }
                    let meta = row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .flex_wrap()
                        .children(meta_text.map(|line| muted(line, k).grow(1.0).min_w(0.0)))
                        .children(retry_failed)
                        .child(jump);
                    record = record.child(meta);
                    runs_body = runs_body.child(record);
                }
            } else {
                runs_body = runs_body.child(muted(tr("正在读取…"), k));
            }
            item = item.child(
                row()
                    .w_full()
                    .pl(22.0)
                    .pr(10.0)
                    .mb(8.0)
                    .child(el().w(1.0).h_full().fill(crate::theme::separator(k)))
                    .child(runs_body.pl(10.0).py(2.0).grow(1.0).min_w(0.0)),
            );
        }
        let target = id.clone();
        let routine_id = rid.to_owned();
        let delete_id = rid.to_owned();
        let run_now = super::super::text_link(
            k,
            &format!("bot-routine-run-{rid}"),
            &tr("立即运行"),
            move |s| {
                if paused || ran_once || bot_sleeping {
                    return;
                }
                queue(
                    s,
                    BotAction::RunRoutineNow {
                        bot: target.clone(),
                        routine: routine_id.clone(),
                    },
                )
            },
        );
        let delete = super::super::tinted_link(
            k,
            &format!("bot-routine-delete-{rid}"),
            &tr("删除"),
            crate::theme::danger(k),
            move |s| {
                if !locked(s) {
                    s.bot_details.confirm = Some(Confirmation::DeleteRoutine(delete_id.clone()))
                }
            },
        );
        let edit_routine = routine.clone();
        let edit_btn = super::super::tinted_link(
            k,
            &format!("bot-routine-edit-{rid}"),
            &tr("编辑"),
            k.c.text_base,
            move |s| {
                if !locked(s) {
                    super::super::panels::routines::open_edit(s, &edit_routine);
                    super::super::panels::open(
                        s,
                        super::super::panels::routines::PAGE,
                        Some(super::super::panels::routines::PATH),
                    );
                }
            },
        );
        let dim = |link: El, off: bool| {
            if off {
                link.disabled(true).opacity(0.45)
            } else {
                link
            }
        };
        item = item.child(crate::theme::hairline(k)).child(
            row()
                .w_full()
                .min_h(32.0)
                .pl(10.0)
                .pr(4.0)
                .py(2.0)
                .gap(4.0)
                .center_y()
                .justify_end()
                .flex_wrap()
                .fill(crate::theme::well_fill(k))
                .child(dim(run_now, disabled || paused || ran_once || bot_sleeping))
                .child(dim(edit_btn, disabled))
                .child(dim(delete, disabled)),
        );
        page = page.child(item);
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn edit_button_opens_prepopulated_routine_form_in_routines_panel() {
        let bot = json!({"id": "bot-1", "name": "助手"});
        let mut state = State {
            fixture: true,
            ready: true,
            panel: Some("bot-settings".into()),
            bots: vec![bot.clone()],
            ..State::default()
        };
        state.panel_cache.insert(
            Resource::Routines("bot-1".into()).path(),
            json!({
                "routines": [{
                    "id": "r-42",
                    "bot_id": "bot-1",
                    "name": "晨报整理",
                    "prompt": "汇总昨天的未读消息",
                    "schedule": "0 9 * * *",
                    "enabled": true,
                    "quiet": true,
                    "failure_count": 0
                }]
            }),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| view(s, &crate::theme::kit(false), &s.bots[0]),
            (420.0, 480.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt
            .find("bot-routine-edit-r-42")
            .expect("missing bot-routine-edit-r-42");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);

        assert_eq!(
            rt.state.panel.as_deref(),
            Some(crate::view::panels::routines::PAGE)
        );
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::ReadPanel(p) if p == crate::view::panels::routines::PATH
        )));
        let form = rt
            .state
            .routines
            .form
            .as_ref()
            .expect("expected pre-populated edit form");
        assert_eq!(form.editing_id.as_deref(), Some("r-42"));
        assert_eq!(form.bot_id, "bot-1");
        assert_eq!(form.name.text, "晨报整理");
        assert_eq!(form.prompt.text, "汇总昨天的未读消息");
        assert_eq!(form.time.text, "09:00");
        assert!(form.quiet);
    }
}
