use super::*;
use crate::model::JsonExt;
use crate::model::RoutineChange;
use crate::theme::FocusHalo as _;
use serde_json::json;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::view) enum CardMode {
    BotDetails,
    Center,
}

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
        "queued" => "已排队",
        "running" => "运行中",
        _ => "未知",
    })
}

fn run_tone(status: &str) -> super::super::badge::Tone {
    use super::super::badge::Tone;
    match status {
        "completed" => Tone::Success,
        "failed" => Tone::Danger,
        "stopped" | "interrupted" => Tone::Warning,
        "queued" | "running" => Tone::Iris,
        _ => Tone::Plain,
    }
}

/// The zone a routine's hours are in, unless this device's clock tells the same ones.
pub(in crate::view) fn other_zone(zone: Option<&str>) -> Option<&str> {
    zone.filter(|zone| crate::capabilities::device_zone().as_deref() != Some(zone))
}

pub(in crate::view) fn schedule_summary(routine: &Value) -> String {
    let one_off = routine["schedule"] == "@once";
    let ran_once = one_off && routine["last_run_at"].is_i64();
    match routine["watch"].as_str() {
        Some(path) => watch_label(path),
        // A one-off (`@once` on the server) says when, or that it has run.
        None if ran_once => format!("{}\u{2003}{}", tr("一次"), tr("已运行")),
        None if one_off => format!(
            "{}\u{2003}{}",
            tr("一次"),
            moment(routine["next_run_at"].as_i64().unwrap_or(0))
        ),
        None => {
            let schedule = schedule(routine["schedule"].as_str().unwrap_or(""));
            match other_zone(routine["time_zone"].as_str()) {
                Some(zone) => format!("{schedule} {zone}"),
                None => schedule,
            }
        }
    }
}

fn card_disabled(s: &State, mode: CardMode, bot_id: &str) -> bool {
    match mode {
        CardMode::BotDetails => locked(s) || s.computer_move_pending(bot_id),
        CardMode::Center => !s.ready || s.busy,
    }
}

fn dispatch_routine(s: &mut State, mode: CardMode, bot_id: &str, change: RoutineChange) {
    if card_disabled(s, mode, bot_id) {
        return;
    }
    if mode == CardMode::BotDetails {
        s.error = None;
    }
    s.dispatch(Action::Routine {
        bot_id: bot_id.to_owned(),
        change,
    });
}

pub(in crate::view) fn routine_card(s: &State, k: &Kit, routine: &Value, mode: CardMode) -> El {
    use super::super::panels::routines::{fix_button, jump_to_bot, runs_path, runs_request_path};
    let rid = routine["id"].as_str().unwrap_or("").to_owned();
    let bot_id = routine["bot_id"].as_str().unwrap_or("").to_owned();
    let bot_value = s.bots.iter().find(|b| b["id"].as_str() == Some(&bot_id));
    let prefix = match mode {
        CardMode::BotDetails => "bot-routine",
        CardMode::Center => "routines",
    };
    let card_key = match mode {
        CardMode::BotDetails => format!("bot-routine-{rid}"),
        CardMode::Center => format!("routines-card-{rid}"),
    };
    let name = routine["name"].as_str().unwrap_or("").to_owned();
    let prompt = routine["prompt"].as_str().unwrap_or("");
    let enabled = routine["enabled"] == true;
    let quiet = routine["quiet"] == true;
    let failures = routine["failure_count"].as_u64().unwrap_or(0);
    let last_error = routine["last_error"].as_str().unwrap_or("").to_owned();
    let one_off = routine["schedule"] == "@once";
    let ran_once = one_off && routine["last_run_at"].is_i64();
    let paused = !ran_once && !enabled && failures >= 3;
    let disabled = card_disabled(s, mode, &bot_id);

    let mut subtitle = schedule_summary(routine);
    if enabled
        && routine["watch"].as_str().is_none()
        && !one_off
        && let Some(at) = routine["next_run_at"].as_i64()
    {
        subtitle.push('\u{2003}');
        subtitle += &genmubot_client_core::i18n::t("下次 {0}", &[&moment(at)]);
    }

    let bot_pill = (mode == CardMode::Center).then(|| {
        let bot_name = routine
            .str_nonempty("bot_name")
            .or_else(|| bot_value.and_then(|b| b["name"].as_str()))
            .unwrap_or(&bot_id)
            .to_owned();
        let jump_bot_id = bot_id.clone();
        let avatar_el = match bot_value {
            Some(bot) => crate::art::avatar(s, bot, 20.0, k.dark),
            None => rune::icon(&super::super::panels::icons::BOT, 14.0)
                .color(k.c.icon_base)
                .a11y_hidden(),
        };
        row()
            .key(format!("routines-bot-pill-{rid}"))
            .role("button")
            .label(genmubot_client_core::i18n::t("跳到 {0}", &[&bot_name]))
            .focusable(true)
            .h(24.0)
            .px(7.0)
            .gap(5.0)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .fill(crate::theme::tint(k))
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::PILL)
            .child(avatar_el)
            .child(
                text(bot_name)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if jump_to_bot(s, &jump_bot_id, None) {
                    super::super::conversation::type_next(s, tx);
                }
            })
    });

    let title_size = if mode == CardMode::Center { 14.0 } else { 13.0 };
    let title_lh = if mode == CardMode::Center { 19.6 } else { 18.2 };
    // Keep the task name readable. Its Bot and times can each move to the next line.
    let title_block = super::super::titled_or_under(
        row()
            .gaps(3.0, 8.0)
            .flex_wrap()
            .center_y()
            .child(
                text(name.clone())
                    .font(font(k, title_size, 500.0).lh(crate::theme::line(k, title_lh)))
                    .color(k.c.text_base)
                    .shrink()
                    .min_w(0.0)
                    .max_lines(2)
                    .wrap_anywhere(),
            )
            .children(bot_pill.map(|pill| pill.shrink().min_w(0.0))),
        text(subtitle)
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .wrap_anywhere(),
    );

    let toggle_rid = rid.clone();
    let toggle_bot = bot_id.clone();
    // One paused for failing reads as off: its switch, or the retry key below, starts it again.
    let on = enabled && !paused;
    let control = crate::theme::Toggle::new(on)
        .label(genmubot_client_core::i18n::t("启用 {0}", &[&name]))
        .hide_label()
        .disabled(disabled || ran_once)
        .on_toggle(move |s: &mut State| {
            dispatch_routine(
                s,
                mode,
                &toggle_bot,
                RoutineChange::Update {
                    id: toggle_rid.clone(),
                    body: json!({ "enabled": !on }),
                },
            );
        })
        .build(k)
        .key(format!("{prefix}-enabled-{rid}"));
    let more = more_key(mode, &rid);
    let more_open = super::super::select_open(s, &more);
    let more_trigger = super::super::icon_key::icon_key(
        format!("{more}-trigger"),
        tr("更多操作"),
        &super::super::icons::DOTS,
        28.0,
        k,
        super::super::icon_key::Look::default(),
        move |s: &mut State| super::super::toggle_select(s, &more),
    )
    .expanded(more_open)
    .help(tr("更多操作"));

    let (hx, hy) = if mode == CardMode::Center {
        (12.0, 8.0)
    } else {
        (10.0, 3.0)
    };
    let mut card = crate::theme::card(k).key(card_key).min_w(0.0).child(
        row()
            .w_full()
            .min_h(if mode == CardMode::Center { 36.0 } else { 32.0 })
            .px(hx)
            .py(hy)
            .gap(if mode == CardMode::Center { 10.0 } else { 8.0 })
            .center_y()
            .child(title_block)
            .child(control)
            .child(more_trigger),
    );

    if mode == CardMode::Center && !prompt.trim().is_empty() {
        card = card.child(
            text(prompt.trim().to_owned())
                .font(font(k, 12.0, 400.0).lh(crate::theme::line(k, 16.8)))
                .color(k.c.text_weak)
                .max_lines(2)
                .px(12.0)
                .pb(8.0),
        );
    }

    let quiet_rid = rid.clone();
    let quiet_bot = bot_id.clone();
    let quiet_row = crate::view::list_row::switch_row(
        k,
        format!("{prefix}-quiet-{rid}"),
        tr("有事才说"),
        quiet,
        disabled,
        move |s: &mut State| {
            dispatch_routine(
                s,
                mode,
                &quiet_bot,
                RoutineChange::Update {
                    id: quiet_rid.clone(),
                    body: json!({ "quiet": !quiet }),
                },
            );
        },
    )
    .min_h(32.0);
    if failures > 0 {
        let warning = if paused {
            tr("连续失败 3 次，已自动暂停")
        } else {
            genmubot_client_core::i18n::t("已连续失败 {0} 次。", &[&failures.to_string()])
        };
        let retry_bot = bot_id.clone();
        let retry_rid = rid.clone();
        let retry_label = if paused {
            "恢复并重试"
        } else {
            "立即重试"
        };
        let ink = crate::theme::danger(k);
        // One sentence: how it stands, then what it last failed with.
        let words = match last_error.as_str() {
            "" => warning,
            // The runner's own line says nothing to a reader; the repair key still sends it.
            error
                if error.contains("CLI exited unsuccessfully")
                    || error.contains("CLI did not emit") =>
            {
                warning
            }
            error => format!(
                "{warning}\u{2003}{}",
                crate::presentation::routine_reason(error)
            ),
        };
        card = card.child(
            row()
                .key(format!("{prefix}-error-{rid}"))
                .w_full()
                .flex_wrap()
                .center_y()
                .gap(6.0)
                .px(hx)
                .py(6.0)
                .fill(k.c.danger.bg.alpha(k.c.danger.bg.a * 0.5))
                .role("alert")
                .child(
                    copy(words, k)
                        .color(ink)
                        .grow(1.0)
                        .flex_basis(180.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .flex_wrap()
                        .min_w(0.0)
                        .shrink()
                        .child(fix_button(
                            s,
                            k,
                            format!("{prefix}-ai-fix-{rid}"),
                            &bot_id,
                            routine,
                        ))
                        .child(
                            crate::theme::Button::new(tr(retry_label))
                                .compact()
                                .disabled(disabled)
                                .on_press(move |s: &mut State| {
                                    dispatch_routine(
                                        s,
                                        mode,
                                        &retry_bot,
                                        RoutineChange::Retry(retry_rid.clone()),
                                    );
                                })
                                .build_beside_chat(s, k)
                                .key(format!("{prefix}-retry-{rid}")),
                        ),
                ),
        );
    }

    card = card.child(crate::theme::hairline(k)).child(quiet_row);

    let is_team_bot = s.is_team_bot(&bot_id);
    let expanded = s.routines.runs.contains(&rid);
    let runs_rid = rid.clone();
    let runs_cache = runs_path(&rid);
    let runs_req = runs_request_path(&rid, &bot_id, is_team_bot);
    card = card.child(crate::theme::hairline(k)).child(
        line("运行记录", k)
            .key(format!("{prefix}-runs-{rid}"))
            .role("button")
            .label(tr("运行记录"))
            .expanded(expanded)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .hover(crate::theme::hover_fill(k))
            .justify_between()
            .child(super::super::disclosure_chevron(k, expanded))
            .on_press(move |s: &mut State| {
                if s.routines.runs.remove(&runs_rid) {
                    s.routines.runs_errors.remove(&runs_cache);
                    return;
                }
                if !s.ready && !s.panel_cache.contains_key(&runs_cache) {
                    return;
                }
                s.routines.runs.insert(runs_rid.clone());
                s.routines.runs_errors.remove(&runs_cache);
                if s.ready {
                    s.dispatch(Action::ReadPanel(runs_req.clone()));
                }
            }),
    );

    if expanded {
        let mut runs_body = col().w_full().gap(6.0);
        let history_path = runs_path(&rid);
        if let Some(err) = s.routines.runs_errors.get(&history_path) {
            let retry_cache = history_path.clone();
            let retry_req = runs_request_path(&rid, &bot_id, is_team_bot);
            runs_body = runs_body
                .child(copy(err.clone(), k).color(crate::theme::danger(k)))
                .child(
                    crate::theme::Button::new(tr("重试"))
                        .compact()
                        .disabled(disabled)
                        .on_press(move |s: &mut State| {
                            s.routines.runs_errors.remove(&retry_cache);
                            s.dispatch(Action::ReadPanel(retry_req.clone()));
                        })
                        .build_beside_chat(s, k)
                        .key(format!("{prefix}-runs-retry-{rid}"))
                        .self_start(),
                );
        } else if let Some(runs) = s
            .panel_cache
            .get(&history_path)
            .and_then(|value| value["runs"].as_array())
        {
            if runs.is_empty() {
                runs_body = runs_body.child(super::super::empty_note(k, "还没有运行过"));
            }
            for (index, run) in runs.iter().enumerate() {
                let raw_status = run["status"].as_str().unwrap_or("");
                let status_text = run_status(raw_status);
                let reply = run["reply"].as_str();
                let run_error = run.str_nonempty("error");
                let duration = run["duration_ms"].as_i64().map(format_duration);
                let jump_bot = bot_id.clone();
                let jump_thread = run.str_nonempty("thread").map(str::to_owned);
                let time_label = run["at"].as_i64().map(|at| match &duration {
                    Some(dur) => format!("{}\u{2003}{dur}", moment(at)),
                    None => moment(at),
                });
                let retry_failed = (raw_status == "failed").then(|| {
                    let retry_bot = bot_id.clone();
                    let retry_rid = rid.clone();
                    let link = super::super::text_link(
                        k,
                        &format!("{prefix}-run-retry-{rid}-{index}"),
                        &tr("重试"),
                        move |s| {
                            dispatch_routine(
                                s,
                                mode,
                                &retry_bot,
                                RoutineChange::Retry(retry_rid.clone()),
                            );
                        },
                    );
                    if disabled {
                        link.disabled(true).opacity(0.45)
                    } else {
                        link
                    }
                });
                let stamp = row()
                    .min_w(0.0)
                    .shrink()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(super::super::badge::badge(
                        status_text,
                        run_tone(raw_status),
                        k,
                    ))
                    .children(time_label.map(|label| muted(label, k).shrink().min_w(0.0)));
                let actions = row()
                    .center_y()
                    .flex_wrap()
                    .min_w(0.0)
                    .shrink()
                    .gap(6.0)
                    .children(retry_failed)
                    .child(
                        super::super::link_capsule(
                            k,
                            &format!("{prefix}-run-jump-{rid}-{index}"),
                            &tr("跳到对话"),
                            k.c.text_accent,
                            None,
                        )
                        .on_press(
                            move |s: &mut State, tx: &mut rune::Tx| {
                                if jump_to_bot(s, &jump_bot, jump_thread.as_deref()) {
                                    super::super::conversation::type_next(s, tx);
                                }
                            },
                        ),
                    );
                let header_row = row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .gap(6.0)
                    .child(stamp)
                    .child(actions);
                let mut record = col()
                    .key(format!("{prefix}-run-{rid}-{index}"))
                    .w_full()
                    .gap(3.0)
                    .child(header_row)
                    .children(
                        run_error.map(|err| copy(err.to_owned(), k).color(crate::theme::danger(k))),
                    );
                if let Some(report) =
                    super::super::report::history(s, k, prefix, run, &runs[index + 1..])
                {
                    record = record.child(report);
                } else {
                    record = record.children(reply.map(|text_body| copy(text_body, k)));
                }
                runs_body = runs_body.child(record);
            }
        } else if !s.ready {
            runs_body = runs_body.child(muted(tr("后台尚未连接。"), k));
        } else {
            runs_body = runs_body.child(crate::view::loading(k));
        }
        card = card.child(
            row()
                .w_full()
                .pl(22.0)
                .pr(10.0)
                .my(8.0)
                .child(el().w(1.0).h_full().fill(crate::theme::separator(k)))
                .child(runs_body.pl(10.0).py(2.0).grow(1.0).min_w(0.0)),
        );
    }

    card
}

const MORE: &str = "routine-more";

fn more_key(mode: CardMode, rid: &str) -> String {
    match mode {
        CardMode::BotDetails => format!("bot-{MORE}-{rid}"),
        CardMode::Center => format!("{MORE}-{rid}"),
    }
}

/// What the card's ··· key opens, over the page.
pub(in crate::view) fn more_menu(
    s: &State,
    k: &Kit,
    routine: &Value,
    mode: CardMode,
) -> Option<[El; 2]> {
    use super::super::panels::routines::{PAGE, PATH, open_edit};
    let rid = routine["id"].as_str()?.to_owned();
    let key = more_key(mode, &rid);
    if !super::super::select_open(s, &key) {
        return None;
    }
    let bot_id = routine["bot_id"].as_str().unwrap_or("").to_owned();
    let name = routine["name"].as_str().unwrap_or("").to_owned();
    let prefix = match mode {
        CardMode::BotDetails => "bot-routine",
        CardMode::Center => "routines",
    };
    let ran_once = routine["schedule"] == "@once" && routine["last_run_at"].is_i64();
    let paused = routine["enabled"] != true && routine["failure_count"].as_u64() >= Some(3);
    let disabled = card_disabled(s, mode, &bot_id);
    let close = |s: &mut State| {
        s.edits.remove(super::super::SELECT_OPEN);
    };
    let (run_rid, run_bot) = (rid.clone(), bot_id.clone());
    let (edit_bot, snapshot) = (bot_id.clone(), routine.clone());
    let delete_id = format!("{prefix}-delete-{rid}");
    let list = super::super::menu::Menu::new(320.0)
        .item(
            format!("{prefix}-run-{rid}"),
            tr("立即运行"),
            move |s: &mut State| {
                close(s);
                dispatch_routine(s, mode, &run_bot, RoutineChange::Run(run_rid.clone()));
            },
        )
        .icon(&super::super::icons::PLAY)
        .disabled(disabled || paused || ran_once)
        .item(
            format!("{prefix}-edit-{rid}"),
            tr("编辑"),
            move |s: &mut State| {
                close(s);
                if card_disabled(s, mode, &edit_bot) {
                    return;
                }
                open_edit(s, &snapshot);
                if mode == CardMode::BotDetails {
                    super::super::panels::open(s, PAGE, Some(PATH));
                }
            },
        )
        .icon(&super::super::panels::icons::PENCIL)
        .disabled(disabled)
        .sep()
        .item(delete_id, tr("删除"), move |s: &mut State| {
            close(s);
            if card_disabled(s, mode, &bot_id) {
                return;
            }
            match mode {
                CardMode::BotDetails => {
                    start_confirm(s, Confirmation::DeleteRoutine(rid.clone(), name.clone()));
                }
                CardMode::Center => {
                    s.routines.confirm_delete = Some((rid.clone(), bot_id.clone(), name.clone()));
                }
            }
        })
        .icon(&super::super::icons::TRASH_2)
        .danger()
        .disabled(disabled);
    Some(super::super::hung_menu(
        s,
        k,
        &key,
        &tr("更多操作"),
        list,
        0.0,
    ))
}

/// The open ··· menu of a card on the Bot's own page.
pub(super) fn menu(s: &State, k: &Kit) -> Option<Vec<El>> {
    let bot = match s.panel {
        None => super::side_target(s)?["id"].as_str()?,
        Some(_) => s.bot_details.bot.as_deref()?,
    };
    for_bot(s, bot)?
        .find_map(|(_, routine)| more_menu(s, k, routine, CardMode::BotDetails))
        .map(Vec::from)
}

fn for_bot<'a>(s: &'a State, bot: &'a str) -> Option<impl Iterator<Item = (&'a str, &'a Value)>> {
    let path = Resource::Routines(bot.into()).path();
    let items = s.panel_cache.get(&path)?["routines"].as_array()?;
    Some(
        items
            .iter()
            .filter_map(move |r| (r["bot_id"] == bot).then_some((r.str_nonempty("id")?, r))),
    )
}

pub(super) fn poll_runs(s: &mut State, bot: &str) {
    if s.routines.runs.is_empty() {
        return;
    }
    let team = s.is_team_bot(bot);
    let paths = for_bot(s, bot)
        .into_iter()
        .flatten()
        .filter(|(id, _)| s.routines.runs.contains(*id))
        .map(|(id, _)| super::super::panels::routines::runs_request_path(id, bot, team))
        .collect::<Vec<_>>();
    for path in paths {
        s.dispatch(Action::ReadPanel(path));
    }
}

pub(super) fn tools(s: &State, k: &Kit, bot: &Value) -> El {
    let create_target = bot["id"].as_str().unwrap_or_default().to_owned();
    row()
        .gap(6.0)
        .center_y()
        .child(
            super::super::panels::quiet_action(
                k,
                "bot-routines-all",
                "全部",
                !s.ready,
                super::super::panels::routines::open,
            )
            .min_h(28.0)
            .h(28.0),
        )
        .child(
            super::super::icon_key::icon_key(
                "bot-routines-new",
                tr("新建"),
                &super::super::icons::PLUS,
                28.0,
                k,
                super::super::icon_key::Look::accent().disabled(locked(s)),
                move |s| super::super::panels::routines::open_create(s, Some(&create_target)),
            )
            .help(tr("新建")),
        )
}

pub(super) fn view(s: &State, k: &Kit, bot: &Value) -> El {
    let id = bot["id"].as_str().unwrap_or_default();
    let path = Resource::Routines(id.into()).path();
    let mut page = col().w_full().gap(5.0).children(error(s, &path, k));
    let Some(items) = for_bot(s, id) else {
        if !s.ready {
            return page;
        }
        if s.bot_details.reading.contains(&path) {
            return page.child(crate::view::loading(k));
        }
        let target = id.to_owned();
        return page.child(
            super::super::icon_button_off(
                "bot-routines-reload",
                tr("重新读取"),
                &super::super::icons::REFRESH,
                super::super::panels::HEADING_KEY,
                k,
                false,
                move |s| super::read_routines(s, &target),
            )
            .self_start(),
        );
    };
    let mut items = items.peekable();
    if items.peek().is_none() {
        return page.child(super::super::empty_note(k, "没有定时任务"));
    }
    for (_, routine) in items {
        page = page.child(routine_card(s, k, routine, CardMode::BotDetails));
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn run_status_distinguishes_queued_running_and_unknown() {
        assert_eq!(run_status("queued"), tr("已排队"));
        assert_eq!(run_status("running"), tr("运行中"));
        assert_eq!(run_status(""), tr("未知"));
        assert_eq!(run_status("completed"), tr("完成"));
        assert!(matches!(
            run_tone(""),
            super::super::super::badge::Tone::Plain
        ));
    }

    #[test]
    fn sidebar_polls_only_expanded_runs_of_the_visible_bot() {
        let mut s = State {
            ready: true,
            panel: Some("bot-settings".into()),
            boot: json!({"team": {}}),
            bots: vec![json!({"id":"a"}), json!({"id":"b", "team":{}})],
            ..State::default()
        };
        s.bot_details.tab = Some(Tab::Routines);
        s.routines.runs.extend(["one".to_owned(), "two".to_owned()]);
        for (bot, expected) in [
            ("a", "/routines/one/runs"),
            ("b", "/routines/two/runs?bot=b"),
        ] {
            s.bot_details.bot = Some(bot.into());
            s.bot_details.next_poll = None;
            s.panel_cache.insert(
                Resource::Routines(bot.into()).path(),
                json!({"routines":[{"id":"one","bot_id":"a"}, {"id":"two","bot_id":"b"}, {"id":"closed","bot_id":bot}]}),
            );
            super::super::poll(&mut s, &mut Tx::default());
            let runs: Vec<_> = s
                .actions
                .iter()
                .filter_map(|a| match a {
                    Action::ReadPanel(path) if path.starts_with("/routines/") => {
                        Some(path.as_str())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(runs, [expected]);
            s.actions.clear();
        }
    }

    #[test]
    fn routine_reload_only_appears_after_the_request_finishes() {
        let mut s = State {
            ready: true,
            fixture: true,
            bots: vec![json!({"id":"a"})],
            ..State::default()
        };
        let path = Resource::Routines("a".into()).path();
        super::super::read_routines(&mut s, "a");
        let mut rt = Runtime::new(
            s,
            |s, _| view(s, &crate::theme::kit(false), &s.bots[0]),
            (320.0, 360.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("bot-routines-reload").is_none());
        rt.update(|s, _| {
            crate::controller::apply_panel(s, path.clone(), Err("offline".into()));
        });
        rt.frame(0.0);
        assert!(rt.find("bot-routines-reload").is_some());
        assert!(rt.find("reading").is_none());
        crate::view::market::tests::tap(&mut rt, "bot-routines-reload");
        assert!(rt.state.bot_details.reading.contains(&path));
        assert!(rt.find("bot-routines-reload").is_none());
    }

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
        state.bot_details.bot = Some("bot-1".into());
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
            |s, _| {
                let k = crate::theme::kit(false);
                el().w_full()
                    .h_full()
                    .child(view(s, &k, &s.bots[0]))
                    .children(menu(s, &k).into_iter().flatten())
            },
            (420.0, 480.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);
        for key in ["bot-routine-more-r-42-trigger", "bot-routine-edit-r-42"] {
            crate::view::market::tests::tap(&mut rt, key);
        }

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

    #[test]
    fn offline_runs_toggle_does_not_open_spinner_and_more_trigger_tracks_expanded() {
        let mut state = State {
            ready: false,
            panel: Some("bot-settings".into()),
            bots: vec![json!({"id": "bot-1", "name": "Ops"})],
            ..State::default()
        };
        state.bot_details.bot = Some("bot-1".into());
        state.bot_details.tab = Some(Tab::Routines);
        state.panel_cache.insert(
            Resource::Routines("bot-1".into()).path(),
            json!({"routines": [{"id": "r-1", "bot_id": "bot-1", "name": "Daily", "schedule": "0 9 * * *", "enabled": true}]}),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                el().w_full()
                    .h_full()
                    .child(view(s, &k, &s.bots[0]))
                    .children(menu(s, &k).into_iter().flatten())
            },
            (420.0, 480.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        crate::view::market::tests::tap(&mut rt, "bot-routine-runs-r-1");
        assert!(!rt.state.routines.runs.contains("r-1"));
        assert!(rt.find("reading").is_none());

        let trigger = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-routine-more-r-1-trigger"))
            .unwrap();
        assert_eq!(trigger.expanded, Some(false));
        crate::view::market::tests::tap(&mut rt, "bot-routine-more-r-1-trigger");
        let trigger = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-routine-more-r-1-trigger"))
            .unwrap();
        assert_eq!(trigger.expanded, Some(true));
    }
}
