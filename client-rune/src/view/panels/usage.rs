//! Transcript usage, subscription limits and today's activity from the workbench API.
use super::super::money::{Currency, compact, count};
use super::{note, tr};
use crate::model::JsonExt;
use crate::model::{
    Action, State, USAGE_BUDGET, USAGE_LIMITS, USAGE_RANGES, USAGE_STORAGE, USAGE_TODAY, UsageUnit,
};
use crate::theme::FocusHalo as _;
use crate::theme::{font, parse, tnum};
use genmubot_client_core::i18n::{t, t_server};
use rune::{Align, Color, El, Side, TextEdit, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::Value;
use std::time::Duration;

mod widget;
pub(crate) use widget::open_widget;
pub(in crate::view) use widget::{widget, widget_mark, widget_rows};

const PROVIDERS: [(&str, &str); 5] = [
    ("codex", "Codex"),
    ("claude", "Claude"),
    ("opencode", "OpenCode"),
    ("antigravity", "Antigravity"),
    ("gemini", "Gemini"),
];
/// Who draws the usage page: the main window from its own state, or the screen edge's card from
/// its copy of it, which hands every choice to the main window.
pub(crate) trait Host: 'static {
    fn usage_state(&self) -> &State;
    fn on_main(&mut self, f: impl FnOnce(&mut State) + Send + 'static);
    fn edit_mut(&mut self, key: &str) -> &mut TextEdit;
    fn is_main(&self) -> bool {
        false
    }
}

impl Host for State {
    fn usage_state(&self) -> &State {
        self
    }
    fn on_main(&mut self, f: impl FnOnce(&mut State) + Send + 'static) {
        f(self)
    }
    fn edit_mut(&mut self, key: &str) -> &mut TextEdit {
        State::edit_mut(self, key)
    }
    fn is_main(&self) -> bool {
        true
    }
}

pub(crate) fn effective_priced(unit: UsageUnit, report: &Value) -> bool {
    if report["priced"] != true {
        return false;
    }
    match unit {
        // Include Antigravity's unpriced activity in the default figure.
        UsageUnit::Auto => !report
            .list("daily")
            .iter()
            .any(|row| row["provider"] == "antigravity"),
        UsageUnit::Cost => true,
        UsageUnit::Tokens => false,
    }
}

fn unpriced_tokens(report: &Value) -> u64 {
    if let Some(n) = report["totals"]["unpriced_tokens"].as_u64() {
        return n;
    }
    report
        .list("models")
        .iter()
        .filter(|m| m["cost"].is_null())
        .map(|m| number(m, "tokens"))
        .sum()
}

/// The top of an axis: the peak rounded up to 1, 1.5, 2, 3, 4, 6 or 8 times a power of ten.
pub fn ceiling(value: f64) -> f64 {
    if value <= 0.0 {
        return 1.0;
    }
    let scale = 10_f64.powf(value.log10().floor());
    [1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 10.0]
        .into_iter()
        .map(|step| step * scale)
        .find(|top| *top >= value)
        .unwrap_or(10.0 * scale)
}

fn number(data: &Value, name: &str) -> u64 {
    data[name].as_u64().unwrap_or_default()
}

pub(crate) fn scan_status(s: &State, k: &Kit, compact: bool) -> Option<El> {
    let report = &s.usage.report;
    (report["scanning"] == true && s.usage.error.is_none() && !s.usage.storage).then(|| {
        let label = t(
            "正在统计 {0} / {1}",
            &[
                &count(number(report, "done")),
                &count(number(report, "total")),
            ],
        );
        row()
            .key("usage-scanning")
            .role("status")
            .label(label.clone())
            .center_y()
            .gap(6.0)
            .child(crate::view::parts::spinner(k, 14.0))
            .children((!compact).then(|| note(&label, k).max_lines(1).truncate()))
            .help(label)
    })
}

pub(crate) fn storage_shown(s: &State) -> bool {
    !s.team()
        .is_some_and(|team| team["user"] != "owner" || team["guest"] == true)
}

/// Shared Usage and Storage page tabs across the sheet, widget header, and edge card.
pub(crate) fn page_tabs<H: Host>(h: &H, k: &Kit, width: f32) -> Option<El> {
    use crate::view::{icons, tabs};
    let s = h.usage_state();
    if !storage_shown(s) {
        return None;
    }
    let strip = "usage-pages";
    let track = if h.is_main() {
        tabs::choices(k, strip, "用量和存储")
    } else {
        tabs::choices_in(k, strip, "用量和存储")
    };
    let tab = |key: &str, name: &str, glyph: &'static rune::Icon, to: bool| {
        let chosen = s.usage.storage == to;
        let choose = move |s: &mut State| s.show_usage_storage(to);
        let iconic = width < SHEET;
        if h.is_main() && width < 300.0 {
            // Show the active page's title on the left when it fits; otherwise keep pure icons.
            let label = tr(name);
            let label_w = rune::text::measure(&label, &[], font(k, 12.0, 600.0), None)
                .0
                .ceil();
            let show_active_label = chosen && (label_w + 152.0 <= width);
            let tab = tabs::held(strip, key, false, choose, |choose| {
                tabs::tab(
                    k,
                    strip,
                    key,
                    &label,
                    Some(glyph),
                    show_active_label,
                    chosen,
                    false,
                    choose,
                )
            });
            let tab = crate::view::icon_key::say_name(tab.help(label.clone()), label);
            crate::view::conversation::goes_on_typing(s, tab)
        } else if h.is_main() {
            tabs::named(
                s,
                k,
                strip,
                key,
                &tr(name),
                glyph,
                iconic,
                chosen,
                false,
                choose,
            )
        } else {
            tabs::tab(
                k,
                strip,
                key,
                &tr(name),
                Some(glyph),
                chosen && !iconic,
                chosen,
                false,
                move |h: &mut H| h.on_main(choose),
            )
            .help(tr(name))
        }
    };
    Some(
        track
            .child(tab("usage-page-usage", "用量", &icons::CHART_COLUMN, false))
            .child(tab("usage-page-storage", "存储", &icons::PIE_CHART, true)),
    )
}

/// Workbench windows share the tab lens. The edge overlay forwards its choices
/// through its own handle instead of acting on its read-only snapshot.
fn choice<H: Host>(
    host: &H,
    k: &Kit,
    strip: &str,
    key: &str,
    name: &str,
    selected: bool,
    choose: impl Fn(&mut State) + Copy + Send + 'static,
) -> El {
    if host.is_main() {
        let tab = crate::view::tabs::choice_on(k, strip, key, name, selected, false, choose);
        crate::view::conversation::goes_on_typing(host.usage_state(), tab)
    } else {
        crate::view::tabs::choice_in(k, strip, key, name, selected, false, move |h: &mut H| {
            h.on_main(choose)
        })
    }
}

/// Keep the range, unit and export on one line. The unit key reserves the wider
/// of its two labels so changing units never moves the neighboring actions.
pub(crate) fn ranges<H: Host>(h: &H, k: &Kit, width: f32) -> Option<El> {
    use crate::view::{icon_key, icons, tabs};
    let s = h.usage_state();
    if s.usage.storage && storage_shown(s) {
        return None;
    }
    let labels = USAGE_RANGES.map(|(_, name, _)| tr(name));
    let natural = tabs::text_width(k, labels.iter().map(String::as_str));
    let mut room = width - 28.0 - 8.0;
    let unit = (s.usage.report["priced"] == true).then(|| {
        let priced = effective_priced(s.usage.unit, &s.usage.report);
        let cost = tr("金额");
        let tokens = tr("Token");
        room -= 8.0;
        let both = tabs::text_width(k, [cost.as_str(), tokens.as_str()].into_iter());
        if width >= 400.0 && natural + both <= room {
            room -= both;
            return tabs::choices_in(k, "usage-unit", "计量单位")
                .child(choice(
                    h,
                    k,
                    "usage-unit",
                    "usage-unit-cost",
                    &cost,
                    priced,
                    |s| s.usage.unit = UsageUnit::Cost,
                ))
                .child(choice(
                    h,
                    k,
                    "usage-unit",
                    "usage-unit-tokens",
                    &tokens,
                    !priced,
                    |s| s.usage.unit = UsageUnit::Tokens,
                ));
        }
        let (label, target, next) = if priced {
            (cost, tokens, UsageUnit::Tokens)
        } else {
            (tokens, cost, UsageUnit::Cost)
        };
        let measure = |name| {
            rune::text::measure(name, &[], font(k, 12.0, 600.0), None)
                .0
                .ceil()
        };
        let text_width = measure(&label).max(measure(&target)) + 16.0;
        let arrows = room - text_width - 18.0 >= natural - 36.0;
        let key_width = text_width + if arrows { 18.0 } else { 0.0 };
        room -= key_width;
        let name = format!("{} · {}", tr("计量单位"), label);
        crate::theme::Button::new(label.clone())
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label_with(move |style, ink| {
                row()
                    .center_y()
                    .gap(4.0)
                    .child(text(label).font(style).color(ink).max_lines(1).truncate())
                    .children(arrows.then(|| rune::icon(&icons::REPEAT, 14.0).color(ink)))
            })
            .build_beside_chat(s, k)
            .key("usage-unit")
            .label(name)
            .help(target)
            .px(8.0)
            .min_h(28.0)
            .size(key_width, 28.0)
            .on_press(move |h: &mut H| h.on_main(move |s| s.usage.unit = next))
    });
    // At the smallest sizes keep all three dates reachable even with long translations.
    let compact_dates = natural - room > 48.0;
    let names = if compact_dates {
        ["7", "30", &labels[2]]
    } else {
        labels.each_ref().map(String::as_str)
    };
    let needed = if compact_dates {
        tabs::text_width(k, names.into_iter())
    } else {
        natural
    };
    let pad = (12.0 - (needed - room).max(0.0) / (2 * labels.len()) as f32).clamp(3.0, 12.0);
    let dates = tabs::choices_in(k, "usage-ranges", "时间范围")
        .min_w(0.0)
        .shrink()
        .scroll_x()
        .children(
            USAGE_RANGES
                .into_iter()
                .zip(names)
                .map(|((days, name, _), label)| {
                    let button = choice(
                        h,
                        k,
                        "usage-ranges",
                        &format!("usage-range-{days}"),
                        label,
                        s.usage.days == days,
                        move |s| s.read_usage_report(days),
                    )
                    .px(pad);
                    if compact_dates && days != 0 {
                        button.label(tr(name)).help(tr(name))
                    } else {
                        button
                    }
                }),
        );
    let export_label = tr(if s.usage.export_busy {
        "导出中…"
    } else {
        "导出 CSV"
    });
    let export = icon_key::icon_key_in(
        "usage-export-csv",
        export_label.clone(),
        &icons::DOWNLOAD,
        28.0,
        k,
        icon_key::Look::default().disabled(s.usage.export_busy || s.usage.report.is_null()),
        |h: &mut H| {
            h.on_main(|s| {
                if !s.usage.export_busy && !s.usage.report.is_null() {
                    s.usage.export_busy = true;
                    let days = s.usage.days;
                    s.dispatch(Action::ExportUsageCsv { days });
                }
            })
        },
        |base| {
            let base = base.help(export_label.clone());
            if h.is_main() {
                icon_key::say_name(base, export_label)
            } else {
                base
            }
        },
    );
    Some(
        row()
            .key("usage-toolbar")
            .w_full()
            .py(6.0)
            .gap(8.0)
            .center_y()
            .justify_between()
            .child(dates)
            .child(row().gap(8.0).center_y().children(unit).child(export)),
    )
}

/// How wide the usage sheet is, in the main window and as the screen edge's card.
pub(crate) const SHEET: f32 = 520.0;
/// The widened sheet.
pub(crate) const WIDE: f32 = 960.0;

pub(crate) fn sheet(s: &State) -> f32 {
    if s.usage.wide { WIDE } else { SHEET }
}

/// The key left of the close key that widens the sheet or narrows it back: its name and glyph.
pub(crate) fn wide_key(s: &State) -> (String, &'static rune::Icon) {
    if s.usage.wide {
        (tr("变窄"), &crate::view::icons::MINIMIZE2)
    } else {
        (tr("加宽"), &crate::view::icons::MAXIMIZE2)
    }
}

pub(crate) fn toggle_wide<H: Host>(h: &mut H) {
    h.on_main(|s| s.usage.wide = !s.usage.wide);
}

pub(crate) fn panel<H: Host>(h: &H, k: &Kit, width: f32) -> El {
    panel_with_computer(h, k, width, None)
}

pub(crate) fn panel_with_computer<H: Host>(h: &H, k: &Kit, width: f32, computer: Option<El>) -> El {
    report(h, k, width, limits_board(h.usage_state()), computer, None)
}

fn report<H: Host>(
    h: &H,
    k: &Kit,
    width: f32,
    board: Option<&Value>,
    computer: Option<El>,
    controls: Option<El>,
) -> El {
    let s = h.usage_state();
    if s.usage.storage && storage_shown(s) {
        return storage::<H>(h, k, width);
    }
    // Quotas belong to the selected computer. Ranges and units affect the workbench report only.
    let mut body = col().key("usage-report").w_full().gap(12.0);
    let quota_groups = groups(board);
    let quota_error = board
        .and_then(|b| b["error"].as_str())
        .map(str::trim)
        .filter(|e| !e.is_empty());
    if !quota_groups.is_empty() || computer.is_some() {
        body = body.child(
            col()
                .key("usage-limits")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.0)
                        .child(
                            super::general::label("额度", k)
                                .role("heading")
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .children(computer),
                )
                .children(if !quota_groups.is_empty() {
                    Some(bubble(limit_list(quota_groups, k, width), k))
                } else {
                    quota_error.map(|err| bubble(note(err, k), k))
                }),
        );
    }
    body = body.children(controls);
    if let Some(error) = &s.usage.error {
        body = body.child(failed::<H>(s, "usage-error", error, k, |s| {
            s.read_usage_report(s.usage.days)
        }));
    }
    let report = &s.usage.report;
    let totals = &report["totals"];
    let departments = departments(s, k);
    if report.is_null() {
        if s.usage.error.is_none() {
            body = body.child(
                row()
                    .key("usage-loading")
                    .role("status")
                    .label(tr("正在读取"))
                    .w_full()
                    .center()
                    .gap(8.0)
                    .py(16.0)
                    .child(crate::view::parts::spinner(k, 16.0))
                    .child(note("正在读取", k)),
            );
        }
    } else if number(totals, "requests") == 0 && number(totals, "runs") == 0 {
        // This workbench's own report is empty; the team's departments below say what was used,
        // so "none" above them would read as the whole team's.
        if departments.is_none() || report["scanning"] == true {
            body = body.child(
                crate::theme::raise_on(k, col(), crate::theme::face_fill(k))
                    .key("usage-empty")
                    .w_full()
                    .radius(crate::theme::radius::MD)
                    .py(28.0)
                    .center()
                    .child(note(
                        if report["scanning"] == true {
                            "正在读取本地记录"
                        } else {
                            "这段时间没有用量记录"
                        },
                        k,
                    )),
            );
        }
    } else {
        body = body.child(records(h, k, width));
    }
    if s.team().is_none() && !report.is_null() && (h.is_main() || has_budget_limits(s)) {
        body = body.child(budget_card(h, k));
    }
    if let Some(departments) = departments {
        body = body.child(bubble(departments, k));
    }
    if let Some(today) = today::<H>(s, k) {
        body = body.child(bubble(today, k));
    }
    body
}

/// A read that failed, and its key to read again.
fn failed<H: Host>(s: &State, key: &str, error: &str, k: &Kit, retry: fn(&mut State)) -> El {
    row()
        .key(key)
        .role("alert")
        .w_full()
        .gap(8.0)
        .padding(10.0)
        .radius(crate::theme::radius::MD)
        .fill(k.c.danger.bg)
        .center_y()
        .child(
            text(genmubot_client_core::i18n::t_server(error))
                .font(font(k, 13.0, 400.0))
                .color(crate::theme::danger(k))
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(
            crate::theme::Button::new(tr("重新读取"))
                .control_size(ControlSize::Small)
                .build_beside_chat(s, k)
                .key(format!("{key}-retry"))
                .on_press(move |h: &mut H| h.on_main(retry))
                .press_scale(0.96),
        )
}

/// A block's own solid card, matching the rest of Settings (`theme::card`).
pub(super) fn bubble(el: El, k: &Kit) -> El {
    crate::theme::card(k).child(el)
}

/// Inside a [`bubble`].
pub(super) const BUBBLE: f32 = 16.0;

/// By department, for a team's admin or department head: each department's tokens over the
/// range, its sub-departments' included and set in under it, a line as long as its share of the
/// largest; then the people in no department.
fn departments(s: &State, k: &Kit) -> Option<El> {
    let (departments, rest, scanning) = s.hooks.decorators().department_usage(s)?;
    let largest = departments
        .iter()
        .map(|(_, _, tokens)| *tokens)
        .chain([rest])
        .max()
        .unwrap_or_default()
        .max(1);
    let line = |key: String, depth: usize, name: String, tokens: u64| Line {
        key,
        // Each level sits in by a wide space, as on the chart.
        cells: vec![
            format!("{}{name}", "\u{3000}".repeat(depth)),
            compact(tokens as f64),
        ],
        bar: Some((tokens as f32 / largest as f32, k.c.text_accent)),
    };
    let mut lines: Vec<Line> = departments
        .into_iter()
        .enumerate()
        .map(|(i, (depth, name, tokens))| {
            line(format!("usage-department-{i}"), depth, name, tokens)
        })
        .collect();
    if rest > 0 {
        lines.push(line("usage-department-rest".into(), 0, tr("未分配"), rest));
    }
    if lines.is_empty() {
        return None;
    }
    let mut out = col().key("usage-departments").w_full().label(tr("按部门"));
    if scanning {
        out = out.child(
            note("正在统计", k)
                .key("usage-departments-scanning")
                .padding(10.0),
        );
    }
    Some(out.child(table(&["部门", "Token"], lines, k)))
}

fn records<H: Host>(h: &H, k: &Kit, width: f32) -> El {
    let s = h.usage_state();
    let report = &s.usage.report;
    let priced = effective_priced(s.usage.unit, report);
    let mut details = col().w_full().gap(12.0);
    if number(report, "days") != u64::from(s.usage.days) {
        details = details.opacity(0.55);
    }
    details
        .child(overview(s, priced, &Currency::new(s), k, width))
        .children(bot_usage::<H>(s, k))
}

/// The report's total cost includes subscription equivalents. Only the API
/// portion represents spend. Never present the combined amount as a bill.
fn overview(s: &State, priced: bool, currency: &Currency<'_>, k: &Kit, width: f32) -> El {
    let report = &s.usage.report;
    let totals = &report["totals"];
    let api = &report["api"];
    let line = |key: &str, label: String, value: String| {
        super::settings_line()
            .key(key)
            .py(3.0)
            .gap(12.0)
            .child(
                text(label)
                    .font(super::general::label_font(k))
                    .color(k.c.text_base)
                    .key(format!("{key}-label"))
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .child(
                text(value)
                    .key(format!("{key}-value"))
                    .font(tnum(font(k, 13.0, 400.0)))
                    .color(k.c.text_muted)
                    .max_w(width * 0.5)
                    .align(rune::Align::End)
                    .wrap_anywhere(),
            )
    };
    let mut lines = Vec::new();
    if priced {
        let money = |cost: Option<f64>| cost.map_or_else(|| "—".into(), |v| currency.amount(v, 2));
        let has_api = number(api, "requests") > 0 || number(api, "runs") > 0;
        if has_api {
            lines.push(line(
                "usage-api",
                tr("API 实际花费"),
                money(api["cost"].as_f64()),
            ));
            // One vendor would repeat the figure directly above.
            let vendors = report.list("vendors");
            if vendors.len() > 1 {
                let rows = vendors.iter().enumerate().map(|(i, vendor)| {
                    let name = match vendor["vendor"].as_nonempty_str() {
                        None => tr("未知供应商"),
                        Some(_) => vendor
                            .str_nonempty("name")
                            .map_or_else(|| tr("已删除的供应商"), str::to_owned),
                    };
                    let unpriced = number(vendor, "unpriced");
                    let key = format!("usage-vendor-{i}");
                    col()
                        .key(key.as_str())
                        .w_full()
                        .child(line(
                            &format!("{key}-cost"),
                            name,
                            money(vendor["cost"].as_f64()),
                        ))
                        .children((unpriced > 0).then(|| {
                            note(&t("{0} Token 未计价", &[&compact(unpriced as f64)]), k)
                                .px(10.0)
                                .pb(6.0)
                        }))
                });
                lines.push(crate::view::divided(k, rows.collect()).key("usage-vendors"));
            }
        }
        if !has_api
            || ["requests", "runs", "tokens"]
                .iter()
                .any(|key| number(totals, key) > number(api, key))
        {
            // A missing price in one category must not turn that category into
            // zero or hide a known amount in the other.
            let models = report.list("models");
            let estimate = if models.iter().any(|m| m["api"] == false) {
                models
                    .iter()
                    .filter(|m| m["api"] == false)
                    .filter_map(|m| m["cost"].as_f64())
                    .reduce(|a, b| a + b)
            } else if has_api {
                totals["cost"]
                    .as_f64()
                    .zip(api["cost"].as_f64())
                    .map(|(total, paid)| (total - paid).max(0.0))
            } else {
                totals["cost"].as_f64()
            };
            lines.push(line("usage-plan", tr("订阅折算"), money(estimate)));
        }
    }
    lines.push(line(
        "usage-total",
        tr("Token 合计"),
        compact(number(totals, "tokens") as f64),
    ));
    if priced {
        let unpriced = unpriced_tokens(report);
        if unpriced > 0 {
            lines.push(line(
                "usage-unpriced",
                tr("未计价 Token"),
                compact(unpriced as f64),
            ));
        }
    }
    let requests = number(totals, "requests");
    let runs = number(totals, "runs");
    if requests > 0 || runs == 0 {
        lines.push(line("usage-requests", tr("请求次数"), count(requests)));
    }
    if runs > 0 {
        lines.push(line("usage-runs", tr("运行次数"), count(runs)));
    }
    super::list(k, lines).key("usage-overview")
}

fn bot_usage<H: Host>(s: &State, k: &Kit) -> Option<El> {
    let bots = s.usage.report.list("per_bot");
    if bots.is_empty() {
        return None;
    }
    // Per-Bot costs combine subscription estimates and paid calls. Use the
    // directly measured runs and tokens, even when the overview shows spend.
    let lines = bots
        .iter()
        .enumerate()
        .map(|(i, bot)| {
            let name = bot
                .str_nonempty("bot_name")
                .or_else(|| bot["bot_id"].as_str())
                .unwrap_or("Bot");
            Line {
                key: format!("usage-bot-{i}"),
                cells: vec![
                    name.to_owned(),
                    count(number(bot, "runs")),
                    compact(number(bot, "tokens") as f64),
                ],
                bar: None,
            }
        })
        .collect();
    Some(
        crate::theme::card(k)
            .key("usage-bots")
            .label(tr("按 Bot"))
            .child(marked_table(&["Bot", "运行", "Token"], lines, k, |i| {
                let bot = &bots[i];
                Some(usage_face::<H>(
                    s,
                    k,
                    bot["bot_id"].as_str()?,
                    bot["bot_name"].as_str().unwrap_or("Bot"),
                ))
            })),
    )
}

const BUDGET_DAILY_KEY: &str = "usage-budget-daily";
const BUDGET_MONTHLY_KEY: &str = "usage-budget-monthly";
const BUDGET_WARN_KEY: &str = "usage-budget-warn";

pub(crate) fn budget_data(s: &State) -> Option<&Value> {
    Some(&s.usage.report["budget"])
        .filter(|value| value.is_object())
        .or_else(|| {
            s.panel_cache
                .get(USAGE_BUDGET)
                .filter(|value| value.is_object())
        })
}

const MAX_BUDGET_USD: f64 = 1_000_000.0;

fn format_budget_input(value: Option<f64>, currency_code: &str) -> String {
    match value {
        Some(v) if v.is_finite() && v > 0.0 => {
            if currency_code == "JPY" {
                if v < 0.5 {
                    v.to_string()
                } else {
                    format!("{:.0}", v.round())
                }
            } else if v < 0.01 {
                v.to_string()
            } else {
                let s = format!("{v:.2}");
                s.strip_suffix(".00")
                    .or_else(|| s.strip_suffix('0'))
                    .unwrap_or(&s)
                    .to_owned()
            }
        }
        _ => String::new(),
    }
}

fn parse_optional_budget(raw: &str) -> Result<Option<f64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed: f64 = trimmed
        .parse()
        .map_err(|_| tr("请输入有效的金额（大于 0）"))?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err(tr("请输入有效的金额（大于 0）"));
    }
    Ok(Some(parsed))
}

fn parse_optional_budget_usd(raw: &str, currency: &Currency<'_>) -> Result<Option<f64>, String> {
    let Some(local) = parse_optional_budget(raw)? else {
        return Ok(None);
    };
    let usd = currency.local_to_usd(local);
    if !usd.is_finite() || usd <= 0.0 {
        return Err(tr("请输入有效的金额（大于 0）"));
    }
    if usd > MAX_BUDGET_USD {
        return Err(t(
            "预算金额不能超过 {0}",
            &[&currency.amount(MAX_BUDGET_USD, 0)],
        ));
    }
    Ok(Some(usd))
}

fn parse_warn_percent(raw: &str) -> Result<u8, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(80);
    }
    let parsed: u8 = trimmed
        .parse()
        .map_err(|_| tr("预警阈值需在 10% 到 100% 之间"))?;
    if !(10..=100).contains(&parsed) {
        return Err(tr("预警阈值需在 10% 到 100% 之间"));
    }
    Ok(parsed)
}

fn budget_input<H: Host>(
    s: &State,
    k: &Kit,
    key: &'static str,
    title: String,
    placeholder: String,
) -> El {
    let current = s.edit(key);
    let input = TextInput::new(&current)
        .label(title.clone())
        .placeholder(placeholder)
        .width(None)
        .height(32.0)
        .on_edit(move |h: &mut H| h.edit_mut(key))
        .plain()
        .build(k);
    super::settings_line()
        .py(4.0)
        .gap(12.0)
        .child(
            text(title)
                .font(super::general::label_font(k))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(
            crate::theme::well(k, input, current.focused)
                .key(format!("field-{key}"))
                .grow(1.0)
                .min_w(96.0)
                .max_w(220.0),
        )
}

pub(crate) fn has_budget_limits(s: &State) -> bool {
    budget_data(s).is_some_and(|b| {
        b["daily_usd"].as_f64().is_some_and(|v| v > 0.0)
            || b["monthly_usd"].as_f64().is_some_and(|v| v > 0.0)
    })
}

fn budget_card<H: Host>(h: &H, k: &Kit) -> El {
    let s = h.usage_state();
    let budget = budget_data(s);
    let currency = Currency::new(s);
    let daily_limit = budget
        .and_then(|b| b["daily_usd"].as_f64())
        .filter(|&v| v > 0.0);
    let monthly_limit = budget
        .and_then(|b| b["monthly_usd"].as_f64())
        .filter(|&v| v > 0.0);
    let warn_percent = budget
        .and_then(|b| b["warn_percent"].as_u64())
        .map(|v| v.clamp(1, 100))
        .unwrap_or(80);
    let daily_spent = budget
        .and_then(|b| b["daily_spent_usd"].as_f64())
        .unwrap_or(0.0)
        .max(0.0);
    let monthly_spent = budget
        .and_then(|b| b["monthly_spent_usd"].as_f64())
        .unwrap_or(0.0)
        .max(0.0);
    let daily_pct = budget
        .and_then(|b| b["daily_percent"].as_u64())
        .unwrap_or_else(|| {
            daily_limit.map_or(0, |limit| ((daily_spent / limit) * 100.0).round() as u64)
        });
    let monthly_pct = budget
        .and_then(|b| b["monthly_percent"].as_u64())
        .unwrap_or_else(|| {
            monthly_limit.map_or(0, |limit| ((monthly_spent / limit) * 100.0).round() as u64)
        });
    let alert = budget.and_then(|b| b["alert"].as_str()).unwrap_or("none");
    let has_budget = daily_limit.is_some() || monthly_limit.is_some();
    let editing = s.usage.budget_editing && h.is_main();

    let action = (h.is_main() && !editing).then(|| {
        let label = if has_budget {
            tr("编辑")
        } else {
            tr("设置预算")
        };
        let init_daily = format_budget_input(
            daily_limit.map(|v| currency.usd_to_local(v)),
            currency.code(),
        );
        let init_monthly = format_budget_input(
            monthly_limit.map(|v| currency.usd_to_local(v)),
            currency.code(),
        );
        let init_warn = warn_percent.to_string();
        crate::theme::Button::new(label)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Mini)
            .disabled(s.usage.budget_busy)
            .build_beside_chat(s, k)
            .key("usage-budget-edit")
            .on_press(move |h: &mut H| {
                let d = init_daily.clone();
                let m = init_monthly.clone();
                let w = init_warn.clone();
                h.on_main(move |s| {
                    s.edits.insert(BUDGET_DAILY_KEY.into(), TextEdit::new(&d));
                    s.edits.insert(BUDGET_MONTHLY_KEY.into(), TextEdit::new(&m));
                    s.edits.insert(BUDGET_WARN_KEY.into(), TextEdit::new(&w));
                    s.usage.budget_error = None;
                    s.usage.budget_editing = true;
                })
            })
            .press_scale(0.96)
    });

    let mut rows = vec![
        super::settings_line()
            .key("usage-budget-row")
            .py(3.0)
            .gap(8.0)
            .child(
                super::general::label("预算与预警", k)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .children(action),
    ];

    if alert == "exceeded" {
        rows.push(
            row()
                .key("usage-budget-alert")
                .role("alert")
                .w_full()
                .gap(6.0)
                .px(10.0)
                .py(6.0)
                .radius(crate::theme::radius::MD)
                .fill(k.c.danger.bg)
                .center_y()
                .child(
                    rune::icon(&crate::view::icons::CIRCLE_ALERT, 16.0)
                        .color(crate::theme::danger(k))
                        .a11y_hidden(),
                )
                .child(
                    text(tr("已超出设定的花费预算"))
                        .font(font(k, 12.0, 500.0))
                        .color(crate::theme::danger(k))
                        .wrap_anywhere(),
                ),
        );
    } else if alert == "warning" {
        rows.push(
            crate::view::notice::caution(k, tr("已接近设定的花费预算")).key("usage-budget-alert"),
        );
    }

    let progress_row = |key: &str, title: &str, spent: f64, limit: f64, pct: u64| {
        let color = if pct >= 100 {
            crate::theme::danger(k)
        } else if pct >= warn_percent {
            k.c.warning.fg
        } else {
            k.c.bg_accent
        };
        let label = tr(title);
        let figure = format!(
            "{} / {} · {}%",
            currency.amount(spent, 2),
            currency.amount(limit, 2),
            pct
        );
        col()
            .key(key)
            .w_full()
            .px(10.0)
            .py(6.0)
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .flex_wrap()
                    .justify_between()
                    .center_y()
                    .child(text(&label).font(font(k, 13.0, 500.0)).color(k.c.text_base))
                    .child(
                        text(&figure)
                            .wrap_anywhere()
                            .min_w(0.0)
                            .shrink()
                            .font(tnum(font(k, 13.0, 400.0)))
                            .color(if pct >= warn_percent {
                                color
                            } else {
                                k.c.text_weak
                            }),
                    ),
            )
            .child(crate::view::parts::progress(
                k,
                (pct as f32 / 100.0).clamp(0.0, 1.0),
                color,
                format!("{label} {figure}"),
            ))
    };

    if let Some(limit) = daily_limit {
        rows.push(progress_row(
            "usage-budget-daily",
            "每日预算",
            daily_spent,
            limit,
            daily_pct,
        ));
    }
    if let Some(limit) = monthly_limit {
        rows.push(progress_row(
            "usage-budget-monthly",
            "每月预算",
            monthly_spent,
            limit,
            monthly_pct,
        ));
    }

    if editing {
        let code = currency.code();
        let fields = [
            budget_input::<H>(
                s,
                k,
                BUDGET_DAILY_KEY,
                format!("{} ({code})", tr("每日预算")),
                t("每日上限（{0}）", &[code]),
            ),
            budget_input::<H>(
                s,
                k,
                BUDGET_MONTHLY_KEY,
                format!("{} ({code})", tr("每月预算")),
                t("每月上限（{0}）", &[code]),
            ),
            budget_input::<H>(s, k, BUDGET_WARN_KEY, tr("预警阈值 (%)"), "80".into()),
        ];
        let fields = crate::view::divided(k, fields.into_iter().collect());
        let save_label = if s.usage.budget_busy {
            tr("保存中…")
        } else {
            tr("保存")
        };
        let save_btn = crate::theme::Button::new(save_label)
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Small)
            .disabled(s.usage.budget_busy || s.busy)
            .build_beside_chat(s, k)
            .key("usage-budget-save")
            .on_press(|h: &mut H| {
                h.on_main(|s| {
                    if s.usage.budget_busy || s.busy {
                        return;
                    }
                    let save_currency = Currency::new(s);
                    let daily_raw = s.edit(BUDGET_DAILY_KEY).text.clone();
                    let monthly_raw = s.edit(BUDGET_MONTHLY_KEY).text.clone();
                    let warn_raw = s.edit(BUDGET_WARN_KEY).text.clone();
                    let daily_usd = match parse_optional_budget_usd(&daily_raw, &save_currency) {
                        Ok(value) => value,
                        Err(err) => {
                            s.usage.budget_error = Some(err);
                            return;
                        }
                    };
                    let monthly_usd = match parse_optional_budget_usd(&monthly_raw, &save_currency)
                    {
                        Ok(value) => value,
                        Err(err) => {
                            s.usage.budget_error = Some(err);
                            return;
                        }
                    };
                    let warn_percent = match parse_warn_percent(&warn_raw) {
                        Ok(value) => value,
                        Err(err) => {
                            s.usage.budget_error = Some(err);
                            return;
                        }
                    };
                    s.usage.budget_error = None;
                    s.usage.budget_busy = true;
                    s.dispatch(Action::SaveUsageBudget {
                        daily_usd,
                        monthly_usd,
                        warn_percent,
                    });
                })
            })
            .press_scale(0.96);
        let cancel_btn = crate::theme::Button::new(tr("取消"))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .disabled(s.usage.budget_busy)
            .build_beside_chat(s, k)
            .key("usage-budget-cancel")
            .on_press(|h: &mut H| {
                h.on_main(|s| {
                    s.usage.budget_editing = false;
                    s.usage.budget_error = None;
                })
            })
            .press_scale(0.96);
        let mut form = col().key("usage-budget-form").w_full().child(fields);
        if let Some(error) = &s.usage.budget_error {
            form = form.child(
                row()
                    .key("usage-budget-error")
                    .role("alert")
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .radius(crate::theme::radius::MD)
                    .fill(k.c.danger.bg)
                    .child(
                        text(t_server(error))
                            .font(font(k, 12.0, 400.0))
                            .color(crate::theme::danger(k))
                            .wrap_anywhere(),
                    ),
            );
        }
        form = form.child(crate::theme::hairline(k)).child(
            row()
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .justify_end()
                .flex_wrap()
                .child(cancel_btn)
                .child(save_btn),
        );
        rows.push(form);
    }
    super::list(k, rows).key("usage-budget")
}

fn usage_face<H: Host>(s: &State, k: &Kit, id: &str, name: &str) -> El {
    let size = 22.0;
    let face = match s.bots.iter().find(|b| b["id"] == id) {
        Some(bot) => crate::art::avatar_in::<H>(s, bot, size, k.dark),
        None => row()
            .size(size, size)
            .center()
            .radius(size * 0.5)
            .fill(crate::theme::well_fill(k))
            .child(
                text(name.chars().next().unwrap_or('B').to_string())
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_accent),
            ),
    };
    face.a11y_hidden()
}

fn today<H: Host>(s: &State, k: &Kit) -> Option<El> {
    let rows = s.panel_cache.get(USAGE_TODAY)?["bots"].as_array()?;
    if rows.is_empty() {
        return None;
    }
    // Never present a partial sum as the day's total. Keep the original detail
    // visible if a provider cannot report its count, or if there is just one Bot.
    let antigravity = |bot: &Value| {
        bot["provider"] == "antigravity"
            || s.bots
                .iter()
                .any(|b| b["id"] == bot["id"] && b["provider"] == "antigravity")
    };
    let measured = |bot: &Value| {
        bot["id"].as_str()?;
        let value = bot["tokens"].as_u64()?;
        let unknown = value == 0 && bot["tokens_known"] != true && antigravity(bot);
        (!unknown).then_some(value)
    };
    let total = rows
        .iter()
        .try_fold(0_u64, |sum, bot| sum.checked_add(measured(bot)?))
        .filter(|_| rows.len() > 1);
    let open = total.is_none() || s.usage.today_open;
    // Keep the summary and the first three faces in the same order. The
    // remaining Bots share one segment, even on a very large account.
    let tone = |i: usize| k.c.bg_accent.alpha([1.0, 0.72, 0.50, 0.30][i.min(3)]);
    let face = |bot: &Value| {
        let id = bot["id"].as_str()?;
        Some(
            usage_face::<H>(s, k, id, bot["name"].as_str().unwrap_or("Bot"))
                .key(format!("usage-today-avatar-{id}"))
                .matched(format!("usage-today-face-{id}"))
                .matched_motion(rune::Curve::tween(0.23, rune::Easing::EASE_OUT)),
        )
    };
    let mut card = col().key("usage-today").w_full().min_w(0.0);
    if let Some(total) = total {
        let count = format!("{} Token", count(total));
        let reveal = if rows.len() <= 3 {
            "usage-today".to_string()
        } else {
            format!("usage-today-{}", rows[2]["id"].as_str()?)
        };
        let button = crate::view::conversation::goes_on_typing(s, row())
            .key("usage-today-toggle")
            .px(10.0)
            .py(6.0)
            .role("button")
            .label(format!("{} · {count} · {}", tr("今天"), tr("按 Bot")))
            .expanded(open)
            .focusable(true)
            .w_full()
            .min_h(36.0)
            .center_y()
            .gap(8.0)
            .radius(crate::theme::radius::SM)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::SM)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        text(tr("今天"))
                            .font(font(k, 12.0, 500.0))
                            .color(k.c.text_weak),
                    )
                    .child(
                        text(count)
                            .font(tnum(font(k, 15.0, 600.0)))
                            .color(k.c.text_base)
                            .wrap_anywhere(),
                    ),
            )
            .children((!open).then(|| {
                row().children(rows.iter().take(3).filter_map(face).map(|el| el.ml(-5.0)))
            }))
            .child(
                text(tr("按 Bot"))
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_weak),
            )
            .child(crate::view::disclosure_chevron(k, open))
            .on_press(move |h: &mut H, tx: &mut rune::Tx| {
                if !h.usage_state().usage.today_open {
                    tx.scroll_into_view(reveal.clone());
                }
                h.on_main(|s| s.usage.today_open = !s.usage.today_open)
            });
        card = card.child(button);
        if !open {
            if total > 0 {
                let mut parts = [0_u64; 4];
                for (i, bot) in rows.iter().enumerate() {
                    parts[i.min(3)] += number(bot, "tokens");
                }
                card = card.child(
                    row()
                        .key("usage-today-meter")
                        .w_full()
                        .px(10.0)
                        .mb(8.0)
                        .h(5.0)
                        .gap(2.0)
                        .a11y_hidden()
                        .children(parts.into_iter().enumerate().filter(|(_, n)| *n > 0).map(
                            |(i, n)| {
                                el().key(format!("usage-today-segment-{i}"))
                                    .grow(n as f32)
                                    .h_full()
                                    .frame_motion(rune::Curve::tween(0.22, rune::Easing::EASE_OUT))
                                    .radius(crate::theme::radius::PILL)
                                    .fill(tone(i))
                            },
                        )),
                );
            }
            return Some(card);
        }
    } else {
        card = card
            .child(super::settings_line().child(super::general::label("今天", k).role("heading")));
    }
    let data = rows
        .iter()
        .enumerate()
        .filter_map(|(i, bot)| {
            let id = bot["id"].as_str()?;
            let doing = if number(bot, "waiting") > 0 {
                tr("需要你")
            } else if bot["doing"].as_str().is_some_and(|doing| !doing.is_empty()) {
                // What it is doing is a line from the run, too long for this column.
                tr("运行中")
            } else if number(bot, "queued") > 0 {
                t("排队 {0} 条", &[&number(bot, "queued").to_string()])
            } else {
                tr("空闲")
            };
            let value = number(bot, "tokens");
            let tokens = compact(value as f64);
            let tokens = if measured(bot).is_none() {
                "—".into()
            } else if antigravity(bot) {
                tokens
            } else if let Some(cap) = bot["cap"].as_u64().filter(|cap| *cap > 0) {
                format!("{tokens} / {}", compact(cap as f64))
            } else {
                tokens
            };
            Some(Line {
                key: format!("usage-today-{id}"),
                cells: vec![
                    bot["name"].as_str().unwrap_or("Bot").to_owned(),
                    doing,
                    count(number(bot, "runs")),
                    tokens,
                ],
                bar: total
                    .filter(|&sum| sum > 0)
                    .map(|sum| (value as f32 / sum as f32, tone(i))),
            })
        })
        .collect();
    let mut faces = rows.iter().filter_map(face);
    Some(card.child(crate::theme::hairline(k)).child(marked_table(
        &["Bot", "状态", "运行", "Token"],
        data,
        k,
        |_| faces.next(),
    )))
}

fn limits_board(s: &State) -> Option<&Value> {
    s.panel_cache.get(USAGE_LIMITS)
}

fn groups(board: Option<&Value>) -> &[Value] {
    board
        .and_then(|value| value["groups"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// A limit group: the account's name 13/600, then each window: its label in ink-2 with what is
/// left in ink 500 (warning or danger only once low), a 6pt bar in the account's colour, and
/// when it resets.
fn limit_group(group: &Value, k: &Kit) -> El {
    let name = group["name"].as_str().unwrap_or("");
    let color = group["color"]
        .as_str()
        .and_then(parse)
        .unwrap_or(k.c.bg_accent);
    col()
        .key(format!(
            "usage-limit-{}",
            group["id"].as_str().unwrap_or("")
        ))
        .gap(8.0)
        .child(text(name).font(font(k, 13.0, 600.0)).color(k.c.text_base))
        .children(group.list("rows").iter().enumerate().map(|(i, value)| {
            let (left, low) = left_of(value, k);
            let label = value["label"].as_str().unwrap_or("");
            let remaining = t("剩 {0}%", &[&left.to_string()]);
            // When it resets rides on the window's own line, not one of its own.
            let label = match value.str_nonempty("reset") {
                Some(reset) => format!("{label} · {reset}"),
                None => label.to_owned(),
            };
            col()
                .key(format!("window-{i}"))
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .justify_between()
                        .child(
                            text(&label)
                                .font(font(k, 12.0, 400.0))
                                .color(k.c.text_weak)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap_anywhere(),
                        )
                        .child(
                            text(&remaining)
                                .font(tnum(font(k, 12.0, 500.0)))
                                .color(low.unwrap_or(k.c.text_base)),
                        ),
                )
                .child(crate::view::parts::progress(
                    k,
                    left as f32 / 100.0,
                    low.unwrap_or(color),
                    format!("{name} {label}"),
                ))
        }))
}

/// What is left of a window, 0 to 100, and the ink it takes once low.
fn left_of(window: &Value, k: &Kit) -> (i64, Option<Color>) {
    let left = window["left"].as_i64().unwrap_or_default().clamp(0, 100);
    let low = if left <= 10 {
        Some(crate::theme::danger(k))
    } else if left <= 25 {
        Some(k.c.warning.fg)
    } else {
        None
    };
    (left, low)
}

/// Limits as claude.ai's usage page lists it, in one card: each window a row of the account's
/// mark and name (with the window's when it has several) over when it resets, a bar in the
/// account's colour across the middle, and what is left, split by hairlines. Only the figure
/// turns warning or danger once low. Narrower than a phone's row, the bar goes under.
fn limit_list(groups: &[Value], k: &Kit, width: f32) -> El {
    limit_list_with(groups, k, width, |pct| t("剩 {0}%", &[pct]))
}

fn limit_list_with(
    groups: &[Value],
    k: &Kit,
    width: f32,
    remaining: impl Fn(&str) -> String,
) -> El {
    let stacked = width < 452.0;
    let figure_font = tnum(font(k, 13.0, 500.0));
    let figure_min_w = rune::text::measure(&remaining("100"), &[], figure_font, None)
        .0
        .ceil()
        .max(64.0);
    let mut list = col().key("usage-limit-list").w_full();
    let windows = groups.iter().flat_map(|group| {
        let rows = group["rows"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        rows.iter()
            .enumerate()
            .map(move |(i, window)| (group, rows.len() > 1, i, window))
    });
    for (n, (group, several, i, window)) in windows.enumerate() {
        let id = group["id"].as_str().unwrap_or("");
        let name = group["name"].as_str().unwrap_or("");
        let label = window["label"].as_str().unwrap_or("");
        let color = group["color"]
            .as_str()
            .and_then(parse)
            .unwrap_or(k.c.bg_accent);
        let (left, low) = left_of(window, k);
        let title = if several {
            format!("{name} · {label}")
        } else {
            name.to_owned()
        };
        let mut mark = row().gap(6.0).center_y().min_w(0.0);
        if let Some(provider) = group["provider"].as_str() {
            mark = mark.child(super::providers::provider_mark(provider, k).a11y_hidden());
        }
        let heading = col()
            .gap(2.0)
            .min_w(0.0)
            .child(
                mark.child(
                    text(&title)
                        .font(font(k, 13.0, 500.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .shrink(),
                ),
            )
            .children(window.str_nonempty("reset").map(|reset| {
                text(reset)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .max_lines(1)
                    .shrink()
            }));
        let figure = row().min_w(figure_min_w).justify_end().child(
            text(remaining(&left.to_string()))
                .font(figure_font)
                .color(low.unwrap_or(k.c.text_base))
                .max_lines(1),
        );
        let bar =
            crate::view::parts::progress(k, left as f32 / 100.0, color, format!("{name} {label}"));
        let line = if stacked {
            col()
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .center_y()
                        .child(heading.grow(1.0))
                        .child(figure),
                )
                .child(bar)
        } else {
            row()
                .gap(16.0)
                .center_y()
                .child(heading.w(170.0))
                .child(el().grow(1.0).min_w(0.0).child(bar))
                .child(figure)
        };
        if n > 0 {
            list = list.child(crate::theme::hairline(k).a11y_hidden());
        }
        list = list.child(
            line.key(format!("usage-limit-{id}-{i}"))
                .w_full()
                .px(10.0)
                .py(8.0),
        );
    }
    list
}

const STORAGE_KINDS: [(&str, &str, &str); 6] = {
    use crate::theme::palette::*;
    [
        ("bots", "Bot 文件夹", CORAL_500),
        ("space", "我的资料", SKY_500),
        ("chats", "对话和设置", INDIGO_400),
        ("usage", "用量记录", AMBER_400),
        ("backups", "数据备份", SAGE_500),
        ("other", "其他", SLATE_600),
    ]
};

/// Storage, as Claude's settings show it: how much Genmubot's data takes, large, with what the
/// disk has left, one bar split by kind, and each kind's size under it.
fn storage<H: Host>(h: &H, k: &Kit, width: f32) -> El {
    let s = h.usage_state();
    let mut page = col().key("usage-storage").w_full().gap(20.0);
    // A scan that failed, or ran past its time, says so over the last figures it had, if any.
    if let Some(error) = &s.usage.storage_error {
        page = page.child(failed::<H>(s, "usage-storage-error", error, k, |s| {
            s.show_usage_storage(true)
        }));
    }
    let Some(report) = s.panel_cache.get(USAGE_STORAGE) else {
        if s.usage.storage_error.is_none() {
            page = page.child(
                row()
                    .key("usage-storage-loading")
                    .role("status")
                    .label(tr("正在统计"))
                    .w_full()
                    .center()
                    .gap(8.0)
                    .py(16.0)
                    .child(crate::view::parts::spinner(k, 16.0))
                    .child(note("正在统计", k)),
            );
        }
        if s.team().is_none() && h.is_main() {
            page = page.child(storage_backup_for(
                h,
                k,
                cfg!(any(target_os = "ios", target_os = "android")),
            ));
        }
        return page;
    };
    let size = crate::view::composer_attachments::file_size;
    let kinds: Vec<(&str, &str, Color, u64)> = STORAGE_KINDS
        .iter()
        .map(|&(id, name, color)| {
            let bytes = report
                .list("kinds")
                .iter()
                .find(|kind| kind["id"] == id)
                .and_then(|kind| kind["bytes"].as_u64())
                .unwrap_or_default();
            (id, name, parse(color).unwrap_or(k.c.text_muted), bytes)
        })
        .collect();
    let total: u64 = kinds.iter().map(|kind| kind.3).sum();
    let mut summary = row().w_full().gap(12.0).justify_between().child(
        text(size(total))
            .key("usage-storage-total")
            .font(tnum(font(k, 32.0, 600.0)))
            .color(k.c.text_base),
    );
    if let Some(free) = report["free"].as_u64() {
        summary = summary.child(
            text(t("磁盘还剩 {0}", &[&size(free)]))
                .key("usage-storage-free")
                .font(tnum(font(k, 13.0, 400.0)))
                .color(k.c.text_muted),
        );
    }
    // Each kind its share of the bar; one too small to see still shows as a sliver.
    let shown: Vec<_> = kinds.iter().filter(|kind| kind.3 > 0).collect();
    let gaps = shown.len().saturating_sub(1) as f32 * 2.0;
    let bar = row()
        .key("usage-storage-bar")
        .role("img")
        .label(tr("存储占用"))
        .w_full()
        .h(10.0)
        .gap(2.0)
        .clip_rounded(crate::theme::radius::PILL)
        .radius(crate::theme::radius::PILL)
        .fill(crate::theme::well_fill(k))
        .children(shown.iter().map(|&&(_, _, color, bytes)| {
            let share = bytes as f32 / total.max(1) as f32;
            el().h_full()
                .w(((width - 2.0 * BUBBLE - gaps) * share).max(3.0))
                .shrink()
                .fill(color)
        }));
    let list = col().w_full().children(kinds.iter().enumerate().map(
        |(i, &(id, name, color, bytes))| {
            col()
                .key(format!("usage-storage-{id}"))
                .w_full()
                .children((i > 0).then(|| crate::theme::hairline(k).a11y_hidden()))
                .child(
                    row()
                        .w_full()
                        .min_h(36.0)
                        .gap(10.0)
                        .center_y()
                        .child(
                            el().w(8.0)
                                .h(8.0)
                                .radius(crate::theme::radius::PILL)
                                .fill(color)
                                .a11y_hidden(),
                        )
                        .child(
                            text(tr(name))
                                .font(font(k, 13.0, 400.0))
                                .color(k.c.text_base)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            text(size(bytes))
                                .font(tnum(font(k, 13.0, 400.0)))
                                .color(k.c.text_weak),
                        ),
                )
        },
    ));
    page = page.child(bubble(
        col()
            .w_full()
            .gap(16.0)
            .padding(BUBBLE)
            .child(summary)
            .child(bar)
            .child(list),
        k,
    ));
    if s.team().is_none() && h.is_main() {
        page = page.child(storage_backup_for(
            h,
            k,
            cfg!(any(target_os = "ios", target_os = "android")),
        ));
    }
    page
}

fn storage_backup_for<H: Host>(h: &H, k: &Kit, mobile: bool) -> El {
    if mobile {
        super::storage::backup_section_in(h, k)
    } else {
        storage_backup_link::<H>(k)
    }
}

fn storage_backup_link<H: Host>(k: &Kit) -> El {
    bubble(
        row()
            .key("usage-storage-backup-link")
            .w_full()
            .padding(BUBBLE)
            .gap(12.0)
            .center_y()
            .flex_wrap()
            .child(
                col()
                    .grow(1.0)
                    .min_w(160.0)
                    .gap(2.0)
                    .child(
                        text(tr("本地数据备份与存放位置"))
                            .font(font(k, 13.0, 500.0))
                            .color(k.c.text_base)
                            .wrap_anywhere(),
                    )
                    .child(
                        text(t(
                            "在「{0} › {1}」管理文件夹路径与本地备份。",
                            &[&tr("设置"), &tr("存放位置")],
                        ))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .wrap_anywhere(),
                    ),
            )
            .child(
                crate::theme::Button::new(tr("前往设置"))
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .build(k)
                    .key("usage-open-storage")
                    .on_press(|h: &mut H| {
                        h.on_main(|s| {
                            super::open(s, super::storage::PAGE, None);
                        });
                    }),
            ),
        k,
    )
}

// Allow the pointer to cross the gap between the shortcut and its card in either direction.
pub(in crate::view) const PEEK_LEAVE: Duration = Duration::from_millis(120);

pub(super) fn peek(s: &State, k: &Kit) -> Option<El> {
    if !s.usage.peek || s.panel.is_some() {
        return None;
    }
    let (board, _) = widget::source(s);
    let board = board?;
    let values: Vec<&Value> = groups(Some(board))
        .iter()
        .filter(|group| {
            if s.usage_edge_hidden.is_empty() {
                return true;
            }
            let id = group["id"].as_str().unwrap_or_default();
            let provider = id.split_once(':').map_or(id, |(p, _)| p);
            !s.usage_edge_hidden
                .iter()
                .any(|entry| entry == provider || entry == id)
        })
        .collect();
    let empty_msg = board["empty"].as_str().unwrap_or("").trim();
    if values.is_empty() && empty_msg.is_empty() {
        return None;
    }
    // Keep the other shortcuts visible while the usage card is open.
    let (side, gap) = if !s.island_dock.collapsed && !super::super::island_dock::narrow(s) {
        (Side::Right, 8.0)
    } else {
        (Side::Top, 16.0)
    };
    let mut contents = col()
        .gap(16.0)
        .min_h(0.0)
        .shrink()
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });
    if values.is_empty() {
        contents = contents.child(note(empty_msg, k));
    } else {
        contents = contents.children(values.iter().map(|group| limit_group(group, k).w_full()));
    }
    let card = col()
        .w(260.0)
        .min_h(0.0)
        .padding(14.0)
        .child(crate::view::parts::scrollbar(k, contents));
    Some(
        crate::theme::surface(card, s, k, 9)
            .key("usage-peek")
            .role("tooltip")
            .hover_delays(Duration::ZERO, PEEK_LEAVE)
            .on_hover_change(|s: &mut State, inside, tx| {
                if !inside && !tx.is_hovered("usage-entry") {
                    s.usage.peek = false;
                    tx.animated();
                }
            })
            .anchored_fit("usage-entry", side, Align::Center, gap),
    )
}

pub(in crate::view) fn hover(s: &mut State, hovered: bool, tx: &mut rune::Tx) {
    s.usage.peek = hovered || tx.is_hovered("usage-peek");
    if hovered && s.ready && s.panel.is_none() {
        if s.moves_bots() && !s.panel_cache.contains_key("/computers") {
            s.dispatch(Action::ReadPanel("/computers".into()));
        }
        s.dispatch(Action::ReadPanel(s.edge_limits()));
        tx.wake_after(Duration::ZERO);
    }
}

struct Line {
    key: String,
    cells: Vec<String>,
    /// The row's share of the whole, drawn under its name in this colour.
    bar: Option<(f32, Color)>,
}

/// Header and body share the same column widths and rules. Numeric cells can wrap a limit.
fn table(headers: &[&str], lines: Vec<Line>, k: &Kit) -> El {
    marked_table(headers, lines, k, |_| None)
}

fn marked_table(
    headers: &[&str],
    lines: Vec<Line>,
    k: &Kit,
    mut face: impl FnMut(usize) -> Option<El>,
) -> El {
    let headers: Vec<String> = headers.iter().map(|header| tr(header)).collect();
    col()
        .role("table")
        .w_full()
        .child(table_row(&headers, true, None, None, k))
        .children(lines.into_iter().enumerate().map(|(i, line)| {
            col()
                .key(line.key)
                .w_full()
                .child(crate::theme::hairline(k).a11y_hidden())
                .child(table_row(
                    &line.cells,
                    false,
                    face(i),
                    line.bar.map(|(value, color)| (value, color, i)),
                    k,
                ))
        }))
}

fn table_row(
    cells: &[String],
    header: bool,
    mut mark: Option<El>,
    bar: Option<(f32, Color, usize)>,
    k: &Kit,
) -> El {
    let mut line = super::settings_line()
        .role("row")
        .min_h(if header {
            28.0
        } else if bar.is_some() {
            super::MOBILE_ROW
        } else {
            32.0
        })
        .gap(4.0);
    if !header {
        line = line.hover(crate::theme::hover_fill(k));
    }
    for (i, value) in cells.iter().enumerate() {
        if i > 0 {
            line = line.child(crate::theme::column_rule(k, 0.0));
        }
        let role = if header {
            "columnheader"
        } else if i == 0 {
            "rowheader"
        } else {
            "cell"
        };
        let (size, weight, ink) = if header {
            (12.0, 400.0, k.c.text_muted)
        } else if i == 0 {
            (13.0, 500.0, k.c.text_base)
        } else {
            (13.0, 400.0, k.c.text_base)
        };
        let words = text(value)
            .font(tnum(font(k, size, weight)))
            .color(ink)
            .shrink();
        if i > 0 {
            // Only the live status is prose. Preserve every digit in numeric columns.
            let words = if !header && cells.len() == 4 && i == 1 {
                words.max_lines(1).help(value.clone())
            } else {
                words.wrap_anywhere()
            };
            line = line.child(
                row()
                    .role(role)
                    .grow(1.0)
                    .min_w(0.0)
                    .justify_end()
                    .center_y()
                    .child(words.w_full().align(rune::Align::End)),
            );
            continue;
        }
        let words = if header {
            words.wrap_anywhere()
        } else {
            words.max_lines(1).help(value.clone())
        };
        let mut name = row().gap(6.0).center_y().min_w(0.0);
        if let Some(mark) = mark.take() {
            name = name.child(mark);
        }
        let mut cell = col()
            .role(role)
            .grow(2.0)
            .min_w(0.0)
            .gap(6.0)
            .justify_center()
            .child(name.child(words));
        if let Some((share, color, index)) = bar {
            cell = cell.child(
                el().h(2.0)
                    .w_frac(share.clamp(0.0, 1.0))
                    .key("usage-share")
                    .frame_motion(rune::Curve::tween(0.22, rune::Easing::EASE_OUT))
                    .transition(rune::Transition::asymmetric(
                        rune::Transition::reveal(rune::Edge::Leading),
                        rune::Transition::none(),
                    ))
                    .transition_motion(
                        rune::Curve::tween(0.17, rune::Easing::EASE_OUT),
                        rune::Anim::INSTANT,
                    )
                    .enter_delay(index.min(4) as f32 * 0.015)
                    .radius(crate::theme::radius::PILL)
                    .fill(color)
                    .a11y_hidden(),
            );
        }
        line = line.child(cell);
    }
    line
}

#[cfg(test)]
mod tests;
