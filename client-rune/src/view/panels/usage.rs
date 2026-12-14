//! Transcript usage, subscription limits and today's activity from the workbench API.
use super::super::money::{Currency, compact, count};
use super::{note, tr};
use crate::model::{
    Action, State, USAGE_BUDGET, USAGE_LIMITS, USAGE_RANGES, USAGE_STORAGE, USAGE_TODAY,
    UsageBreakdown, UsageUnit,
};
use crate::theme::FocusHalo as _;
use crate::theme::{font, parse, tnum};
use chrono::{Datelike, Days, Local, NaiveDate};
use genmubot_client_core::i18n::{t, t_server};
use rune::{Align, Color, El, Side, TextEdit, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::Value;
use std::time::Duration;

const PROVIDERS: [(&str, &str); 5] = [
    ("codex", "Codex"),
    ("claude", "Claude"),
    ("opencode", "OpenCode"),
    ("antigravity", "Antigravity"),
    ("gemini", "Gemini"),
];
const N: usize = PROVIDERS.len();
const PLOT_HEIGHT: f32 = 200.0;
const AXIS_WIDTH: f32 = 52.0;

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

struct Column {
    label: String,
    title: String,
    values: [f64; N],
}

impl Column {
    fn total(&self) -> f64 {
        self.values.iter().sum()
    }
}

fn fixed_range_start(report: &Value, today: NaiveDate) -> Option<NaiveDate> {
    let offset = report["days"].as_u64()?.checked_sub(1)?;
    Some(today.checked_sub_days(Days::new(offset)).unwrap_or(today))
}

fn chart_is_priced(report: &Value) -> bool {
    // Antigravity reports tokens, not billed spend. When it is present, comparing token usage
    // across providers is meaningful; a cost chart would hide Google completely.
    report["priced"] == true
        && !report["daily"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| row["provider"] == "antigravity")
}

pub(crate) fn effective_priced(unit: UsageUnit, report: &Value) -> bool {
    if report["priced"] != true {
        return false;
    }
    match unit {
        UsageUnit::Auto => chart_is_priced(report),
        UsageUnit::Cost => true,
        UsageUnit::Tokens => false,
    }
}

fn unpriced_tokens(report: &Value) -> u64 {
    if let Some(n) = report["totals"]["unpriced_tokens"].as_u64() {
        return n;
    }
    report["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["cost"].is_null())
        .map(|m| number(m, "tokens"))
        .sum()
}

#[cfg_attr(not(test), allow(dead_code))]
fn columns(report: &Value, today: NaiveDate) -> (Vec<Column>, bool) {
    columns_in(report, chart_is_priced(report), today)
}

fn columns_in(report: &Value, priced: bool, today: NaiveDate) -> (Vec<Column>, bool) {
    let rows = report["daily"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let parse_day = |row: &Value| NaiveDate::parse_from_str(row["day"].as_str()?, "%Y-%m-%d").ok();
    let first = fixed_range_start(report, today).unwrap_or_else(|| {
        rows.iter()
            .filter_map(parse_day)
            .filter(|day| *day <= today)
            .min()
            .unwrap_or(today)
    });
    let days = (today - first).num_days() as usize + 1;
    let step = if days > 62 { 7 } else { 1 };
    let count = days.div_ceil(step);
    let short = |day: NaiveDate| format!("{}/{}", day.month(), day.day());
    let mut result = (0..count)
        .map(|i| {
            let end_offset = (count - 1 - i) * step;
            let start_offset = (end_offset + step - 1).min(days - 1);
            let start = first + Days::new((days - 1 - start_offset) as u64);
            let end = first + Days::new((days - 1 - end_offset) as u64);
            let label = short(start);
            let title = if start == end {
                label.clone()
            } else {
                format!("{label} – {}", short(end))
            };
            Column {
                label,
                title,
                values: [0.0; N],
            }
        })
        .collect::<Vec<_>>();
    let measure = if priced { "cost" } else { "tokens" };
    for usage in rows {
        let Some(day) = parse_day(usage).filter(|day| *day >= first && *day <= today) else {
            continue;
        };
        if let Some(provider) = PROVIDERS
            .iter()
            .position(|(id, _)| usage["provider"] == *id)
        {
            let bucket = count - 1 - (today - day).num_days() as usize / step;
            result[bucket].values[provider] += usage[measure].as_f64().unwrap_or_default().max(0.0);
        }
    }
    (result, step > 1)
}

#[derive(Clone, Copy, Default)]
struct DailyUsage {
    recorded: bool,
    value: Option<f64>,
}

/// Codex and Claude always, any other provider once the range recorded it.
fn shown(report: &Value) -> Vec<usize> {
    let rows = report["daily"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    (0..N)
        .filter(|&i| i < 2 || rows.iter().any(|row| row["provider"] == PROVIDERS[i].0))
        .collect()
}

/// Each day that recorded something, newest first, with each provider's figure and the total.
/// Unlike the chart, long ranges stay day by day. A day of another year names its year.
fn daily(
    report: &Value,
    priced: bool,
    today: NaiveDate,
) -> Vec<(String, [Option<f64>; N], Option<f64>)> {
    let first = fixed_range_start(report, today).unwrap_or(NaiveDate::MIN);
    let mut days: std::collections::BTreeMap<NaiveDate, [DailyUsage; N]> = Default::default();
    for row in report["daily"].as_array().into_iter().flatten() {
        let Some(day) = row["day"]
            .as_str()
            .and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok())
            .filter(|day| *day >= first && *day <= today)
        else {
            continue;
        };
        if let Some(provider) = PROVIDERS.iter().position(|(id, _)| row["provider"] == *id) {
            let usage = &mut days.entry(day).or_default()[provider];
            usage.recorded = true;
            if let Some(value) = figure(row, priced) {
                *usage.value.get_or_insert(0.0) += value.max(0.0);
            }
        }
    }
    days.into_iter()
        .rev()
        .filter_map(|(day, values)| {
            // Compute the total before filling cells for providers with no usage.
            let total = values
                .iter()
                .filter_map(|usage| usage.value)
                .reduce(|a, b| a + b);
            if !priced && total.unwrap_or_default() == 0.0 {
                return None;
            }
            let name = if day.year() == today.year() {
                format!("{}/{}", day.month(), day.day())
            } else {
                format!("{}/{}/{}", day.year(), day.month(), day.day())
            };
            let values = values.map(|usage| {
                if usage.recorded {
                    usage.value
                } else {
                    Some(0.0)
                }
            });
            Some((name, values, total))
        })
        .collect()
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

pub(crate) fn scan_status(s: &State, k: &Kit) -> Option<El> {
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
            .child(note(&label, k))
    })
}

pub(crate) fn storage_shown(s: &State) -> bool {
    !s.team().is_some_and(|team| team["user"] != "owner")
}

/// The sheet's two pages as the main window's title-row tabs; a team member has only usage.
pub(crate) fn page_tabs(s: &State, k: &Kit, iconic: bool) -> Option<El> {
    let strip = "usage-pages";
    let storage = s.usage.storage;
    let tab = |key: &str, name: &str, glyph: &'static rune::Icon, chosen: bool, to: bool| {
        crate::view::tabs::named(
            s,
            k,
            strip,
            key,
            &tr(name),
            glyph,
            iconic,
            chosen,
            false,
            move |s: &mut State| s.show_usage_storage(to),
        )
    };
    storage_shown(s).then(|| {
        crate::view::tabs::choices(k, strip, "用量和存储")
            .child(tab(
                "usage-page-usage",
                "用量",
                &crate::view::icons::CHART_COLUMN,
                !storage,
                false,
            ))
            .child(tab(
                "usage-page-storage",
                "存储",
                &crate::view::icons::PIE_CHART,
                storage,
                true,
            ))
    })
}

/// The row under the title: the range and unit filters and the export key. The screen edge's
/// card, whose header cannot hold [`page_tabs`], also switches pages here; with storage shown the
/// main window has no row at all.
pub(crate) fn ranges<H: Host>(h: &H, k: &Kit) -> Option<El> {
    let s = h.usage_state();
    let storage = s.usage.storage && storage_shown(s);
    let page = |key: &str, name: &str, chosen: bool, to: bool| {
        crate::view::tabs::choice_in(k, key, &tr(name), chosen, false, move |h: &mut H| {
            h.on_main(move |s| s.show_usage_storage(to))
        })
        .checked(chosen)
    };
    let mut line = row()
        .w_full()
        .px(20.0)
        .py(6.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .flex_wrap();
    if !h.is_main() && storage_shown(s) {
        line = line.child(
            crate::view::tabs::choices_in(k, "usage-pages", "用量和存储")
                .child(page("usage-page-usage", "用量", !storage, false))
                .child(page("usage-page-storage", "存储", storage, true)),
        );
    }
    if storage {
        return (!h.is_main()).then_some(line);
    }
    let mut controls = row()
        .min_w(0.0)
        .shrink()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            crate::view::tabs::choices_in(k, "usage-ranges", "时间范围")
                .min_w(0.0)
                .scroll_x()
                .children(USAGE_RANGES.iter().map(|&(days, label, _)| {
                    crate::view::tabs::choice_in(
                        k,
                        &format!("usage-range-{days}"),
                        &tr(label),
                        s.usage.days == days,
                        false,
                        move |h: &mut H| h.on_main(move |s| s.read_usage_report(days)),
                    )
                    .checked(s.usage.days == days)
                })),
        );
    if s.usage.report["priced"] == true {
        let priced = effective_priced(s.usage.unit, &s.usage.report);
        controls = controls.child(
            crate::view::tabs::choices_in(k, "usage-unit", "计量单位")
                .child(
                    crate::view::tabs::choice_in(
                        k,
                        "usage-unit-cost",
                        &tr("金额"),
                        priced,
                        false,
                        |h: &mut H| h.on_main(|s| s.usage.unit = UsageUnit::Cost),
                    )
                    .checked(priced),
                )
                .child(
                    crate::view::tabs::choice_in(
                        k,
                        "usage-unit-tokens",
                        &tr("Token"),
                        !priced,
                        false,
                        |h: &mut H| h.on_main(|s| s.usage.unit = UsageUnit::Tokens),
                    )
                    .checked(!priced),
                ),
        );
    }
    let export_label = if s.usage.export_busy {
        tr("导出中…")
    } else {
        tr("导出 CSV")
    };
    controls = controls.child(
        crate::theme::Button::new(export_label)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .disabled(s.usage.export_busy || s.usage.report.is_null())
            .build(k)
            .key("usage-export-csv")
            .on_press(|h: &mut H| {
                h.on_main(|s| {
                    if !s.usage.export_busy && !s.usage.report.is_null() {
                        s.usage.export_busy = true;
                        let days = s.usage.days;
                        s.dispatch(Action::ExportUsageCsv { days });
                    }
                })
            })
            .press_scale(0.96),
    );
    Some(line.child(controls))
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
    let s = h.usage_state();
    let mut body = col().key("usage-report").w_full().gap(20.0);
    if s.usage.storage && storage_shown(s) {
        return storage::<H>(h, k, width);
    }
    // The quota comes first: how much is left matters more than what was spent.
    let board = limits_board(s);
    if !groups(board).is_empty() {
        body = body.child(
            section("usage-limits", "额度", k)
                .child(bubble(limit_list(groups(board), k, width), k)),
        );
    }
    if let Some(error) = &s.usage.error {
        body = body.child(failed::<H>("usage-error", error, k, |s| {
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
        // One column, widened or not: the Breakdown table under the chart, every block the page's
        // width, so a long model name has the room it needs.
        body = body.child(records(h, k, width));
    }
    if s.team().is_none() && !report.is_null() && (h.is_main() || has_budget_limits(s)) {
        body = body.child(budget_card(h, k, width));
    }
    if let Some(computers) = computers(s, k) {
        body = body.child(bubble(computers.padding(BUBBLE), k));
    }
    if let Some(departments) = departments {
        body = body.child(bubble(departments.padding(BUBBLE), k));
    }
    if let Some(today) = today::<H>(s, k) {
        body = body.child(bubble(today.padding(BUBBLE), k));
    }
    body
}

/// A read that failed, and its key to read again.
fn failed<H: Host>(key: &str, error: &str, k: &Kit, retry: fn(&mut State)) -> El {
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
                .build(k)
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

/// By computer, when the owner's other desktops ran Bots too (work computers): each computer's
/// part of the totals, the primary first; one that is away shows when its figures were last read.
fn computers(s: &State, k: &Kit) -> Option<El> {
    let list = s.usage.report["computers"]
        .as_array()
        .filter(|list| list.len() > 1)?;
    let priced = effective_priced(s.usage.unit, &s.usage.report);
    let currency = Currency::new(s);
    let largest = list
        .iter()
        .filter_map(|c| figure(&c["totals"], priced))
        .fold(0.0, f64::max)
        .max(f64::MIN_POSITIVE);
    let now = chrono::Utc::now().timestamp();
    let lines = list
        .iter()
        .enumerate()
        .map(|(i, computer)| {
            let mut name = match computer["name"].as_str() {
                Some(name) => name.to_owned(),
                None => tr("主服务器"),
            };
            if let Some(at) = computer["at"].as_i64().filter(|at| now - at > 300)
                && let Some(at) = chrono::DateTime::from_timestamp(at, 0)
            {
                let at = at.with_timezone(&Local).format("%m-%d %H:%M").to_string();
                name = t("{0}（{1} 的数据）", &[&name, &at]);
            }
            let value = figure(&computer["totals"], priced);
            let mut cells = vec![name];
            if priced {
                cells.push(value.map_or_else(|| "—".into(), |v| currency.amount(v, 2)));
            }
            cells.push(compact(number(&computer["totals"], "tokens") as f64));
            Line {
                key: format!("usage-computer-{i}"),
                rank: None,
                provider: None,
                cells,
                bar: Some(((value.unwrap_or(0.0) / largest) as f32, k.c.text_accent)),
            }
        })
        .collect();
    let headers: &[&str] = if priced {
        &["电脑", "费用", "Token"]
    } else {
        &["电脑", "Token"]
    };
    Some(section("usage-computers", "按电脑", k).child(table(headers, lines, k)))
}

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
        rank: None,
        provider: None,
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
    let mut out = section("usage-departments", "按部门", k);
    if scanning {
        out = out.child(note("正在统计", k).key("usage-departments-scanning"));
    }
    Some(out.child(table(&["部门", "Token"], lines, k)))
}

/// What the chosen range recorded: the total and each provider beside the chart, the tokens,
/// the cost by kind of token, and a breakdown by model or by day.
/// The total, the chart, the Breakdown table under it and the folded tokens.
fn records<H: Host>(h: &H, k: &Kit, width: f32) -> El {
    let s = h.usage_state();
    let report = &s.usage.report;
    let totals = &report["totals"];
    let currency = Currency::new(s);
    let priced = effective_priced(s.usage.unit, report);
    let mut details = col().w_full().gap(20.0);
    if number(report, "days") != u64::from(s.usage.days) {
        details = details.opacity(0.55);
    }
    let (days, weekly) = columns_in(report, priced, Local::now().date_naive());
    let inner = width - 2.0 * BUBBLE;
    details = details.child(bubble(
        col()
            .key("usage-overview")
            .w_full()
            .gap(20.0)
            .padding(BUBBLE)
            .child(overview(s, priced, &currency, k, inner))
            .child(chart(h, &days, weekly, priced, &currency, k, inner)),
        k,
    ));
    // The tokens and what each kind cost fold away: the total and the chart say enough.
    let open = s.usage.tokens_open;
    let mut more = col().key("usage-more").w_full().gap(12.0).child(
        crate::view::quiet_disclosure(k, "usage-more-toggle", tr("Token"), open)
            .on_press(|h: &mut H| h.on_main(|s| s.usage.tokens_open = !s.usage.tokens_open)),
    );
    if open {
        more = more.child(tokens(totals, priced, &currency, k));
        if priced && let Some(kinds) = cost_kinds(totals, &currency, k) {
            more = more.child(kinds);
        }
    }
    details.child(bubble(
        col()
            .w_full()
            .gap(16.0)
            .padding(BUBBLE)
            .child(breakdown(h, priced, &currency, k))
            .child(more),
        k,
    ))
}

/// `.usage-section`: a SectionHeading 12pt over its content.
fn section(key: &str, title: &str, k: &Kit) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(super::heading_with(k, title, None))
}

/// What a report row counts: its cost when the range is priced, its tokens otherwise.
fn figure(row: &Value, priced: bool) -> Option<f64> {
    if priced {
        row["cost"].as_f64()
    } else {
        Some(number(row, "tokens") as f64)
    }
}

/// The range's total, large, and under it each provider's part of it.
fn overview(s: &State, priced: bool, currency: &Currency<'_>, k: &Kit, width: f32) -> El {
    let report = &s.usage.report;
    let totals = &report["totals"];
    let models = report["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let count_label = |requests, runs| match (requests, runs) {
        (0, runs) if runs > 0 => t("{0} 次运行", &[&count(runs)]),
        (requests, 0) => t("{0} 次请求", &[&count(requests)]),
        (requests, runs) => format!(
            "{} · {}",
            t("{0} 次请求", &[&count(requests)]),
            t("{0} 次运行", &[&count(runs)])
        ),
    };
    let show = |value: f64| {
        if priced {
            currency.amount(value, 2)
        } else {
            compact(value)
        }
    };
    let whole = figure(totals, priced).unwrap_or_default();
    let mut lines = Vec::new();
    for (i, (id, name)) in PROVIDERS.iter().enumerate() {
        let mine: Vec<&Value> = models.iter().filter(|m| m["provider"] == *id).collect();
        if mine.is_empty() {
            continue;
        }
        let value = mine
            .iter()
            .filter_map(|m| figure(m, priced))
            .reduce(|a, b| a + b);
        let requests = mine.iter().map(|m| number(m, "requests")).sum();
        let runs = mine.iter().map(|m| number(m, "runs")).sum();
        let display = if *id == "antigravity" {
            let tokens: u64 = mine.iter().map(|m| number(m, "tokens")).sum();
            format!("{} Token", compact(tokens as f64))
        } else {
            value.map_or_else(|| "—".to_owned(), show)
        };
        lines.push(
            row().key(format!("usage-provider-{id}")).w_full().child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        el().size(8.0, 8.0)
                            .radius(crate::theme::radius::PILL)
                            .fill(provider_color(s, i, k))
                            .a11y_hidden(),
                    )
                    .child(super::providers::provider_mark(id, k).a11y_hidden())
                    .child(text(*name).font(font(k, 14.0, 500.0)).color(k.c.text_base))
                    .child(
                        note(&count_label(requests, runs), k)
                            .grow(1.0)
                            .min_w(0.0)
                            .max_lines(1),
                    )
                    .child(
                        text(display)
                            .font(tnum(font(k, 14.0, 600.0)))
                            .color(k.c.text_base),
                    ),
            ),
        );
    }
    let requests = count_label(number(totals, "requests"), number(totals, "runs"));
    // Bots on a vendor's key are paid by the call: that part apart from a subscription's, which
    // is only what the same tokens would have cost.
    let api = &report["api"];
    let split = (number(api, "requests") > 0 || number(api, "runs") > 0).then(|| {
        // A model with no price leaves the amount unknown: a dash, never a free $0.
        let paid = figure(api, priced);
        let plan = paid.map(|paid| (whole - paid).max(0.0));
        let (api_ink, plan_ink) = (k.c.text_accent, k.c.text_accent.alpha(0.3));
        let part = |key: &str, label: &str, value: Option<f64>, ink: Color| {
            row()
                .key(key)
                .gap(6.0)
                .center_y()
                .child(
                    el().size(8.0, 8.0)
                        .radius(crate::theme::radius::PILL)
                        .fill(ink)
                        .a11y_hidden(),
                )
                .child(note(&tr(label), k))
                .child(
                    text(value.map_or_else(|| "—".to_owned(), show))
                        .font(tnum(font(k, 14.0, 600.0)))
                        .color(k.c.text_base),
                )
        };
        let mut split = col().w_full().gap(8.0);
        // Use each part's share so small totals fill the available width too.
        if let (Some(paid), Some(plan)) = (paid, plan)
            && let total = paid + plan
            && total > 0.0
        {
            let share = |key: &str, value: f64, ink: Color| {
                el().key(key)
                    .w(0.0)
                    .grow((value / total) as f32)
                    .h(6.0)
                    .radius(crate::theme::radius::PILL)
                    .fill(ink)
            };
            split = split.child(
                row()
                    .key("usage-split")
                    .w_full()
                    .max_w(PROVIDERS_BESIDE + 120.0)
                    .gap(2.0)
                    .a11y_hidden()
                    .children((paid > 0.0).then(|| share("usage-split-api", paid, api_ink)))
                    .children((plan > 0.0).then(|| share("usage-split-plan", plan, plan_ink))),
            );
        }
        // Whose keys the paid part went to. A vendor's models the price list does not have are
        // missing from its amount, which says how many tokens that leaves out.
        let vendors = report["vendors"].as_array().into_iter().flatten();
        let vendors = vendors.enumerate().map(|(i, vendor)| -> El {
            let unpriced = number(vendor, "unpriced");
            row()
                .key(format!("usage-vendor-{i}"))
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(note(&vendor_name(report, &vendor["vendor"]), k))
                .child(
                    text(figure(vendor, priced).map_or_else(|| "—".to_owned(), show))
                        .font(tnum(font(k, 12.0, 500.0)))
                        .color(k.c.text_base),
                )
                .children(
                    (priced && unpriced > 0)
                        .then(|| note(&t("{0} Token 未计价", &[&compact(unpriced as f64)]), k)),
                )
        });
        let vendors: Vec<El> = vendors.collect();
        split
            .child(
                row()
                    .gap(16.0)
                    .flex_wrap()
                    .child(part("usage-api", "API 实际花费", paid, api_ink))
                    .child(part("usage-plan", "订阅折算", plan, plan_ink)),
            )
            .children((!vendors.is_empty()).then(|| {
                col()
                    .key("usage-vendors")
                    .gap(4.0)
                    .pl(14.0)
                    .children(vendors)
            }))
    });
    // The total with its count of requests beside it, and unpriced token disclosure when priced.
    let unpriced = if priced { unpriced_tokens(report) } else { 0 };
    let unpriced_note = (unpriced > 0).then(|| {
        note(&t("另含 {0} 未计价 Token", &[&compact(unpriced as f64)]), k)
            .key("usage-unpriced-note")
            .mt(4.0)
    });
    let total = col()
        .min_w(0.0)
        .child(
            row()
                .gap(10.0)
                .items_end()
                .child(
                    text(show(whole))
                        .font(tnum(font(k, 32.0, 600.0)))
                        .color(k.c.text_base),
                )
                .child(note(&requests, k).pb(6.0)),
        )
        .children(unpriced_note)
        .children(split.map(|split| split.mt(12.0)));
    // Each provider beside the total, or under it where the page is a phone's.
    let providers = col().gap(8.0).children(lines);
    if width >= PROVIDERS_BESIDE + 160.0 {
        row()
            .key("usage-summary")
            .w_full()
            .gap(16.0)
            .center_y()
            .child(total.grow(1.0))
            .child(providers.w(PROVIDERS_BESIDE))
    } else {
        col()
            .key("usage-summary")
            .w_full()
            .gap(12.0)
            .child(total)
            .child(providers.w_full())
    }
}

/// What the vendor of a line paid on a key is called: its name where the report has one, else
/// whether it is a vendor since deleted or one nothing could tell.
fn vendor_name(report: &Value, vendor: &Value) -> String {
    let Some(id) = vendor.as_str().filter(|id| !id.is_empty()) else {
        return tr("未知供应商");
    };
    let mut vendors = report["vendors"].as_array().into_iter().flatten();
    vendors
        .find(|row| row["vendor"] == id)
        .and_then(|row| row["name"].as_str())
        .map_or_else(|| tr("已删除的供应商"), str::to_owned)
}

/// How wide the providers' lines are beside the total.
const PROVIDERS_BESIDE: f32 = 240.0;

/// The range's tokens as the cache saw them, and what reading from it saved.
fn tokens(totals: &Value, priced: bool, currency: &Currency<'_>, k: &Kit) -> El {
    let mut cells = vec![
        ("Token 合计", compact(number(totals, "tokens") as f64)),
        ("缓存读入", compact(number(totals, "cached") as f64)),
        (
            "未缓存输入",
            compact(number(totals, "input").saturating_add(number(totals, "cache_write")) as f64),
        ),
        ("输出", compact(number(totals, "output") as f64)),
    ];
    if priced && let Some(saved) = totals["saved"].as_f64() {
        cells.push(("缓存省下", currency.amount(saved, 2)));
    }
    row()
        .key("usage-tokens")
        .w_full()
        .flex_wrap()
        .gap(24.0)
        .children(cells.into_iter().map(|(label, value)| {
            col().gap(4.0).min_w(96.0).child(note(label, k)).child(
                text(value)
                    .font(tnum(font(k, 20.0, 500.0)))
                    .color(k.c.text_base),
            )
        }))
}

/// The range's cost by kind of token: one bar in four greys, each kind's amount under it.
fn cost_kinds(totals: &Value, currency: &Currency<'_>, k: &Kit) -> Option<El> {
    let costs = &totals["costs"];
    let kinds = [
        ("输入", "input", 0.55),
        ("缓存读", "cache_read", 0.3),
        ("缓存写", "cache_write", 0.75),
        ("输出", "output", 0.95),
    ]
    .map(|(label, key, ink)| {
        (
            label,
            costs[key].as_f64().unwrap_or_default().max(0.0),
            k.c.text_base.alpha(ink),
        )
    });
    let whole: f64 = kinds.iter().map(|(_, value, _)| value).sum();
    if whole <= 0.0 {
        return None;
    }
    let bar = row().w_full().h(6.0).gap(2.0).a11y_hidden().children(
        kinds
            .iter()
            .filter(|(_, value, _)| *value > 0.0)
            .map(|(_, value, ink)| {
                el().h_full()
                    .grow((value / whole) as f32)
                    .min_w(2.0)
                    .radius(crate::theme::radius::PILL)
                    .fill(*ink)
            }),
    );
    let legend = row()
        .w_full()
        .flex_wrap()
        .gap(16.0)
        .children(kinds.iter().map(|(label, value, ink)| {
            row()
                .gap(6.0)
                .center_y()
                .child(
                    el().size(8.0, 8.0)
                        .radius(crate::theme::radius::XS)
                        .fill(*ink)
                        .a11y_hidden(),
                )
                .child(note(label, k))
                .child(
                    text(currency.amount(*value, 2))
                        .font(tnum(font(k, 12.0, 500.0)))
                        .color(k.c.text_base),
                )
        }));
    Some(
        section("usage-kinds", "按类型的费用", k)
            .child(bar)
            .child(legend),
    )
}

/// Each model ranked by what it cost, a line under its name as long as its share, or each day,
/// or each Bot.
fn breakdown<H: Host>(h: &H, priced: bool, currency: &Currency<'_>, k: &Kit) -> El {
    let s = h.usage_state();
    let mode = s.usage.breakdown;
    let switch = crate::view::tabs::choices_in(k, "usage-breakdown", "明细")
        .child(crate::view::tabs::choice_in(
            k,
            "usage-by-model",
            &tr("按模型"),
            mode == UsageBreakdown::Models,
            false,
            |h: &mut H| h.on_main(|s| s.usage.breakdown = UsageBreakdown::Models),
        ))
        .child(crate::view::tabs::choice_in(
            k,
            "usage-by-day",
            &tr("按天"),
            mode == UsageBreakdown::Daily,
            false,
            |h: &mut H| h.on_main(|s| s.usage.breakdown = UsageBreakdown::Daily),
        ))
        .child(crate::view::tabs::choice_in(
            k,
            "usage-by-bot",
            &tr("按 Bot"),
            mode == UsageBreakdown::Bots,
            false,
            |h: &mut H| h.on_main(|s| s.usage.breakdown = UsageBreakdown::Bots),
        ));
    let show = |value: Option<f64>| match value {
        Some(value) if priced => currency.amount(value, 2),
        Some(value) => count(value as u64),
        None => "—".to_owned(),
    };
    let content = match mode {
        UsageBreakdown::Daily => {
            let shown = shown(&s.usage.report);
            let lines = daily(&s.usage.report, priced, Local::now().date_naive())
                .into_iter()
                .map(|(day, values, total)| Line {
                    key: format!("usage-date-{day}"),
                    rank: None,
                    provider: None,
                    cells: std::iter::once(day)
                        .chain(shown.iter().map(|&i| show(values[i])))
                        .chain([show(total)])
                        .collect(),
                    bar: None,
                })
                .collect();
            let headers: Vec<&str> = std::iter::once("日期")
                .chain(shown.iter().map(|&i| PROVIDERS[i].1))
                .chain(["合计"])
                .collect();
            table(&headers, lines, k)
        }
        UsageBreakdown::Models => {
            let models = s.usage.report["models"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let whole: f64 = models.iter().filter_map(|m| figure(m, priced)).sum();
            let lines = models
                .iter()
                .enumerate()
                .map(|(i, model)| {
                    let value = figure(model, priced);
                    let share = value.map_or(0.0, |v| if whole > 0.0 { v / whole } else { 0.0 });
                    let provider = model["provider"].as_str();
                    let color = provider
                        .and_then(|id| PROVIDERS.iter().position(|(p, _)| *p == id))
                        .map_or(k.c.text_muted, |i| provider_color(s, i, k));
                    let name = model["model"].as_str().unwrap_or("—");
                    // The same model on each vendor's key and on a subscription are lines of their own.
                    let mut cells = vec![if model["api"] == true {
                        let vendor = vendor_name(&s.usage.report, &model["vendor"]);
                        format!("{name} · {vendor}")
                    } else {
                        name.to_owned()
                    }];
                    if priced {
                        cells.push(value.map_or_else(|| "—".into(), |v| currency.amount(v, 2)));
                    }
                    cells.push(format!("{:.1}%", share * 100.0));
                    cells.push(compact(number(model, "tokens") as f64));
                    Line {
                        key: format!("usage-model-{i}"),
                        rank: Some(i + 1),
                        provider: provider.map(str::to_owned),
                        cells,
                        bar: Some((share as f32, color)),
                    }
                })
                .collect();
            let headers: &[&str] = if priced {
                &["模型", "费用", "占比", "Token"]
            } else {
                &["模型", "占比", "Token"]
            };
            table(headers, lines, k)
        }
        UsageBreakdown::Bots => {
            let bots = s.usage.report["per_bot"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if bots.is_empty() {
                note("这段时间还没有 Bot 运行记录。", k).key("usage-bots-empty")
            } else {
                let whole: f64 = bots.iter().filter_map(|b| figure(b, priced)).sum();
                let lines = bots
                    .iter()
                    .enumerate()
                    .map(|(i, bot)| {
                        let value = figure(bot, priced);
                        let share =
                            value.map_or(0.0, |v| if whole > 0.0 { v / whole } else { 0.0 });
                        let name = bot["bot_name"]
                            .as_str()
                            .filter(|name| !name.is_empty())
                            .or_else(|| bot["bot_id"].as_str())
                            .unwrap_or("Bot");
                        let runs = t("{0} 次", &[&count(number(bot, "runs"))]);
                        let tokens = compact(number(bot, "tokens") as f64);
                        let mut cells = vec![name.to_owned(), runs];
                        if priced {
                            let unpriced = number(bot, "unpriced_tokens");
                            let cost_cell = match bot["cost"].as_f64() {
                                Some(cost) if cost > 0.0 && unpriced > 0 => {
                                    format!(
                                        "{} (+{})",
                                        currency.amount(cost, 2),
                                        compact(unpriced as f64)
                                    )
                                }
                                Some(cost) if cost > 0.0 || unpriced == 0 => {
                                    currency.amount(cost, 2)
                                }
                                _ if unpriced > 0 => {
                                    t("{0} Token 未计价", &[&compact(unpriced as f64)])
                                }
                                _ => "—".to_owned(),
                            };
                            cells.push(cost_cell);
                        }
                        cells.push(tokens);
                        Line {
                            key: format!("usage-bot-{i}"),
                            rank: Some(i + 1),
                            provider: None,
                            cells,
                            bar: Some((share as f32, k.c.text_accent)),
                        }
                    })
                    .collect();
                let headers: &[&str] = if priced {
                    &["Bot", "运行", "费用", "Token"]
                } else {
                    &["Bot", "运行", "Token"]
                };
                marked_table(headers, lines, k, |i| {
                    let bot = &bots[i];
                    Some(usage_face::<H>(
                        s,
                        k,
                        bot["bot_id"].as_str()?,
                        bot["bot_name"].as_str().unwrap_or("Bot"),
                    ))
                })
            }
        }
    };
    col()
        .key("usage-models")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(super::heading_with(k, "明细", Some(switch)))
        .child(content)
}

const BUDGET_DAILY_KEY: &str = "usage-budget-daily";
const BUDGET_MONTHLY_KEY: &str = "usage-budget-monthly";
const BUDGET_WARN_KEY: &str = "usage-budget-warn";

fn budget_data(s: &State) -> Option<&Value> {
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
    col()
        .grow(1.0)
        .min_w(120.0)
        .gap(4.0)
        .child(text(title).font(font(k, 12.0, 500.0)).color(k.c.text_weak))
        .child(crate::theme::well(k, input, current.focused).key(format!("field-{key}")))
}

fn has_budget_limits(s: &State) -> bool {
    budget_data(s).is_some_and(|b| {
        b["daily_usd"].as_f64().is_some_and(|v| v > 0.0)
            || b["monthly_usd"].as_f64().is_some_and(|v| v > 0.0)
    })
}

fn budget_card<H: Host>(h: &H, k: &Kit, width: f32) -> El {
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
            .build(k)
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

    let mut card = col()
        .key("usage-budget")
        .w_full()
        .gap(12.0)
        .padding(BUBBLE)
        .child(super::heading_with(k, "预算与预警", action));

    if alert == "exceeded" {
        card = card.child(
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
        card = card.child(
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
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .justify_between()
                    .center_y()
                    .child(text(&label).font(font(k, 13.0, 500.0)).color(k.c.text_base))
                    .child(text(&figure).font(tnum(font(k, 12.0, 500.0))).color(
                        if pct >= warn_percent {
                            color
                        } else {
                            k.c.text_weak
                        },
                    )),
            )
            .child(crate::view::parts::progress(
                k,
                (pct as f32 / 100.0).clamp(0.0, 1.0),
                color,
                format!("{label} {figure}"),
            ))
    };

    if let Some(limit) = daily_limit {
        card = card.child(progress_row(
            "usage-budget-daily",
            "每日预算",
            daily_spent,
            limit,
            daily_pct,
        ));
    }
    if let Some(limit) = monthly_limit {
        card = card.child(progress_row(
            "usage-budget-monthly",
            "每月预算",
            monthly_spent,
            limit,
            monthly_pct,
        ));
    }
    if !has_budget && !editing {
        card =
            card.child(note("未设置花费预算，可按日或按月开启提醒。", k).key("usage-budget-empty"));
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
        let fields = if width - 2.0 * BUBBLE < 3.0 * 120.0 + 2.0 * 10.0 {
            crate::view::divided(k, fields.into_iter().collect()).gap(4.5)
        } else {
            row().w_full().gap(10.0).children(fields)
        };
        let save_label = if s.usage.budget_busy {
            tr("保存中…")
        } else {
            tr("保存")
        };
        let save_btn = crate::theme::Button::new(save_label)
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Small)
            .disabled(s.usage.budget_busy || s.busy)
            .build(k)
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
            .build(k)
            .key("usage-budget-cancel")
            .on_press(|h: &mut H| {
                h.on_main(|s| {
                    s.usage.budget_editing = false;
                    s.usage.budget_error = None;
                })
            })
            .press_scale(0.96);
        let mut form = col()
            .key("usage-budget-form")
            .w_full()
            .gap(4.5)
            .child(fields);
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
        form = form
            .child(crate::theme::hairline(k))
            .child(row().gap(8.0).child(save_btn).child(cancel_btn));
        card = card.child(form);
    }

    bubble(card, k)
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
    let mut card = col().key("usage-today").w_full().min_w(0.0).gap(10.0);
    if let Some(total) = total {
        let count = format!("{} Token", count(total));
        let reveal = if rows.len() <= 3 {
            "usage-today".to_string()
        } else {
            format!("usage-today-{}", rows[2]["id"].as_str()?)
        };
        let button = row()
            .key("usage-today-toggle")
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
        card = card.child(super::heading_with(k, "今天", None));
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
                rank: None,
                provider: None,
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
    Some(card.child(marked_table(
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

fn provider_color(s: &State, index: usize, k: &Kit) -> Color {
    groups(limits_board(s))
        .iter()
        .find(|group| group["provider"] == PROVIDERS[index].0)
        .and_then(|group| group["color"].as_str())
        .and_then(parse)
        .unwrap_or_else(|| match index {
            0 => k.c.bg_accent,
            1 => parse("#d97757").unwrap(),
            3 => parse("#4285F4").unwrap(),
            4 => parse(crate::theme::palette::SKY_500).unwrap(),
            _ => parse(crate::theme::palette::SLATE_600).unwrap(),
        })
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
        .children(
            group["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, value)| {
                    let (left, low) = left_of(value, k);
                    let label = value["label"].as_str().unwrap_or("");
                    let remaining = t("剩 {0}%", &[&left.to_string()]);
                    // When it resets rides on the window's own line, not one of its own.
                    let label = match value["reset"].as_str().filter(|reset| !reset.is_empty()) {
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
                }),
        )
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
    let mut list = col().key("usage-limit-list").w_full().px(BUBBLE);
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
            .children(
                window["reset"]
                    .as_str()
                    .filter(|reset| !reset.is_empty())
                    .map(|reset| {
                        text(reset)
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .max_lines(1)
                            .shrink()
                    }),
            );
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
        list = list.child(line.key(format!("usage-limit-{id}-{i}")).w_full().py(14.0));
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
        page = page.child(failed::<H>("usage-storage-error", error, k, |s| {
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
            let bytes = report["kinds"]
                .as_array()
                .into_iter()
                .flatten()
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

pub(super) fn peek(s: &State, k: &Kit) -> Option<El> {
    if !s.usage.peek || s.panel.is_some() {
        return None;
    }
    let board = limits_board(s)?;
    let values = groups(Some(board));
    let empty_msg = board["empty"].as_str().unwrap_or("").trim();
    if values.is_empty() && empty_msg.is_empty() {
        return None;
    }
    // A hover card: 260 wide, 14 in, 16 between groups, centred 16pt above its key.
    let mut contents = col().gap(16.0).padding(14.0).w(260.0);
    if values.is_empty() {
        contents = contents.child(note(empty_msg, k));
    } else {
        contents = contents.children(values.iter().map(|group| limit_group(group, k).w_full()));
    }
    Some(
        crate::theme::surface(contents, s, k, 9)
            .key("usage-peek")
            .role("tooltip")
            .anchored("usage-entry", Side::Top, Align::Center, 16.0),
    )
}

pub(in crate::view) fn hover(s: &mut State, hovered: bool, tx: &mut rune::Tx) {
    s.usage.peek = hovered;
    if hovered && s.ready && s.panel.is_none() {
        s.dispatch(Action::ReadPanel(USAGE_LIMITS.into()));
        tx.wake_after(Duration::ZERO);
    }
}

struct Line {
    key: String,
    /// The row's place, for a ranked table.
    rank: Option<usize>,
    provider: Option<String>,
    cells: Vec<String>,
    /// The row's share of the whole, drawn under its name in this colour.
    bar: Option<(f32, Color)>,
}

/// A table with no frame: a 12pt muted header over rows split by hairlines, the first column
/// named and the rest right-aligned in tabular figures. A ranked table leads with each row's
/// place.
fn table(headers: &[&str], lines: Vec<Line>, k: &Kit) -> El {
    marked_table(headers, lines, k, |_| None)
}

fn marked_table(
    headers: &[&str],
    lines: Vec<Line>,
    k: &Kit,
    mut face: impl FnMut(usize) -> Option<El>,
) -> El {
    let ranked = lines.iter().any(|line| line.rank.is_some());
    let headers: Vec<String> = headers.iter().map(|header| tr(header)).collect();
    col()
        .role("table")
        .w_full()
        .child(table_row(&headers, true, ranked, None, None, None, k))
        .children(lines.into_iter().enumerate().map(|(i, line)| {
            let mark = face(i).or_else(|| {
                line.provider
                    .as_deref()
                    .map(|provider| super::providers::provider_mark(provider, k).a11y_hidden())
            });
            col()
                .key(line.key)
                .w_full()
                .child(crate::theme::hairline(k).a11y_hidden())
                .child(table_row(
                    &line.cells,
                    false,
                    ranked,
                    line.rank,
                    mark,
                    line.bar.map(|(value, color)| (value, color, i)),
                    k,
                ))
        }))
}

fn table_row(
    cells: &[String],
    header: bool,
    ranked: bool,
    rank: Option<usize>,
    mut mark: Option<El>,
    bar: Option<(f32, Color, usize)>,
    k: &Kit,
) -> El {
    let mut line = row()
        .role("row")
        .w_full()
        .min_h(if header {
            28.0
        } else if bar.is_some() {
            44.0
        } else {
            36.0
        })
        .center_y();
    if !header {
        line = line.hover(crate::theme::hover_fill(k));
    }
    if ranked {
        let place = if header {
            "#".to_owned()
        } else {
            rank.map(|rank| rank.to_string()).unwrap_or_default()
        };
        line = line.child(
            text(place)
                .w(28.0)
                .pl(4.0)
                .font(tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_muted)
                .a11y_hidden(),
        );
    }
    line.children(cells.iter().enumerate().map(|(i, value)| {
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
        // Words too long for their column end in "…" inside it: without shrink() they ran over
        // the cells beside them.
        let words = text(value)
            .font(tnum(font(k, size, weight)))
            .color(ink)
            .max_lines(1)
            .shrink();
        if i > 0 {
            return row()
                .role(role)
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .justify_end()
                .center_y()
                .child(words);
        }
        let mut name = row().gap(6.0).center_y().min_w(0.0);
        if let Some(mark) = mark.take() {
            name = name.child(mark);
        }
        let mut cell = col()
            .role(role)
            .grow(2.0)
            .min_w(0.0)
            .px(4.0)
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
        cell
    }))
}

fn chart<H: Host>(
    h: &H,
    rows: &[Column],
    weekly: bool,
    priced: bool,
    currency: &Currency<'_>,
    k: &Kit,
    width: f32,
) -> El {
    let s = h.usage_state();
    let colors: [Color; N] = std::array::from_fn(|i| provider_color(s, i, k));
    let shown = shown(&s.usage.report);
    let short = |value: f64| {
        if priced {
            currency.brief(value)
        } else {
            compact(value)
        }
    };
    let title = t(
        "每{0}{1}",
        &[
            &tr(if weekly { "周" } else { "天" }),
            &if priced {
                tr("费用")
            } else {
                " Token".into()
            },
        ],
    );
    let peak = rows.iter().map(Column::total).fold(0.0_f64, f64::max);
    let top = ceiling(peak);
    let plot_width = (width - AXIS_WIDTH).max(1.0);
    let center = |i: usize| AXIS_WIDTH + (i as f32 + 0.5) * plot_width / rows.len().max(1) as f32;
    let mut plot = el().key("usage-plot").w_full().h(PLOT_HEIGHT + 42.0);
    for (i, share) in [1.0, 0.5, 0.0].into_iter().enumerate() {
        let y = (1.0 - share as f32) * PLOT_HEIGHT + 18.0;
        plot = plot.child(
            text(short(top * share))
                .key(format!("axis-{i}"))
                .absolute(0.0, y - 7.0)
                .w(AXIS_WIDTH - 8.0)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .a11y_hidden(),
        );
        plot = plot.child(
            el().pin(Some(AXIS_WIDTH), Some(y), Some(0.0), None)
                .h(0.5)
                .fill(k.c.border_muted),
        );
    }
    let gap = (plot_width / (rows.len().max(1) * 2) as f32).min(2.0);
    let bars = row()
        .pin(Some(AXIS_WIDTH), Some(18.0), Some(0.0), None)
        .h(PLOT_HEIGHT)
        .gap(gap)
        .children(rows.iter().enumerate().map(|(i, value)| {
            let label = [value.title.clone(), short(value.total())]
                .into_iter()
                .chain(
                    shown
                        .iter()
                        .map(|&i| format!("{} {}", PROVIDERS[i].1, short(value.values[i]))),
                )
                .collect::<Vec<_>>()
                .join(" · ");
            let column = col()
                .key(format!("usage-bar-{i}"))
                .role("button")
                .label(label)
                .focusable(true)
                .focus_halo(k, crate::theme::radius::MD)
                .h_full()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .justify_end()
                .on_hover_change(move |h: &mut H, hovered, _| {
                    h.on_main(move |s| {
                        if hovered || s.usage.active_bar == Some(i) {
                            s.usage.active_bar = hovered.then_some(i);
                        }
                    })
                })
                .on_press(move |h: &mut H| h.on_main(move |s| s.usage.active_bar = Some(i)));
            if value.total() > 0.0 {
                let stack = col()
                    .w_full()
                    .max_w(24.0)
                    .radius(crate::theme::radius::XS)
                    .clip_rounded(crate::theme::radius::XS)
                    .children(
                        (0..N)
                            .rev()
                            .filter(|&series| value.values[series] > 0.0)
                            .map(|series| {
                                let height = (value.values[series] / top * PLOT_HEIGHT as f64)
                                    .max(1.0) as f32;
                                el().w_full().h(height).fill(colors[series])
                            }),
                    );
                column.child(stack)
            } else {
                column
            }
        }));
    plot = plot.child(bars);
    let every = rows.len().div_ceil(4).max(1);
    for (i, value) in rows
        .iter()
        .enumerate()
        .filter(|(i, _)| (rows.len() - 1 - i).is_multiple_of(every))
    {
        let x = (center(i) - 17.0).clamp(AXIS_WIDTH, (width - 35.0).max(AXIS_WIDTH));
        plot = plot.child(
            text(&value.label)
                .absolute(x, PLOT_HEIGHT + 25.0)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .a11y_hidden(),
        );
    }
    if let Some(i) = s.usage.active_bar.filter(|i| *i < rows.len()) {
        let value = &rows[i];
        let x = (center(i) - 40.0).clamp(AXIS_WIDTH, (width - 143.0).max(AXIS_WIDTH));
        let tip = crate::view::parts::tooltip(
            k,
            col()
                .gap(2.0)
                .child(note(&value.title, k))
                .child(
                    text(short(value.total()))
                        .font(tnum(font(k, 12.0, 600.0)))
                        .color(k.c.text_base),
                )
                .children(shown.iter().map(|&i| {
                    let name = PROVIDERS[i].1;
                    series_label(&format!("{name} {}", short(value.values[i])), colors[i], k)
                })),
        )
        .key("usage-chart-tip")
        .absolute(x, 18.0)
        .w(140.0)
        .a11y_hidden();
        plot = plot.child(tip);
    } else if peak > 0.0
        && let Some(i) = rows.iter().position(|row| row.total() == peak)
    {
        let x = (center(i) - 16.0).clamp(AXIS_WIDTH, (width - 54.0).max(AXIS_WIDTH));
        plot = plot.child(
            text(short(peak))
                .absolute(x, 3.0 + PLOT_HEIGHT * (1.0 - (peak / top) as f32))
                .font(tnum(font(k, 12.0, 600.0)))
                .color(k.c.text_base)
                .a11y_hidden(),
        );
    }
    let legend = row().gap(10.0).children(
        shown
            .iter()
            .map(|&i| series_label(PROVIDERS[i].1, colors[i], k)),
    );
    col()
        .key("usage-chart")
        .w_full()
        .gap(12.0)
        .child(super::heading_with(k, &title, Some(legend)))
        .child(plot)
}

fn series_label(name: &str, color: Color, k: &Kit) -> El {
    row()
        .gap(5.0)
        .center_y()
        .child(
            el().size(9.0, 9.0)
                .radius(crate::theme::radius::XS)
                .fill(color)
                .a11y_hidden(),
        )
        .child(note(name, k))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn usage_groups_long_calendar_ranges_from_today_and_keeps_provider_order() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let (rows, weekly) = columns(
            &json!({"days": 0, "priced": true, "daily": [
                {"day": "2026-08-31", "provider": "codex", "tokens": 12345, "cost": 2.0},
                {"day": "2026-11-03", "provider": "claude", "tokens": 8, "cost": 1.25},
                {"day": "2026-11-06", "provider": "codex", "tokens": 9, "cost": null},
                {"day": "2026-11-06", "provider": "codex", "tokens": 3, "cost": 3.0},
                {"day": "2026-11-07", "provider": "codex", "tokens": 3, "cost": 99.0}
            ]}),
            today,
        );
        assert!(weekly);
        assert_eq!(rows.first().unwrap().values, [2.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(rows.last().unwrap().title, "10/31 – 11/6");
        assert_eq!(rows.last().unwrap().values, [3.0, 1.25, 0.0, 0.0, 0.0]);
        assert_eq!(ceiling(4.25), 6.0);

        let (rows, weekly) = columns(
            &json!({"days": 7, "priced": false, "daily": [
                {"day": "2026-11-06", "provider": "claude", "tokens": 800, "cost": 88.0}
            ]}),
            today,
        );
        assert!(!weekly);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].title, "10/31");
        assert_eq!(rows[6].values, [0.0, 800.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn the_daily_breakdown_keeps_days_apart_in_long_ranges() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let mut report = json!({"days": 0, "daily": [
            {"day": "2025-08-31", "provider": "codex", "tokens": 100, "cost": 2.0},
            {"day": "2026-11-02", "provider": "codex", "tokens": 0, "cost": 0.0},
            {"day": "2026-11-03", "provider": "claude", "tokens": 31, "cost": 1.25},
            {"day": "2026-11-03", "provider": "codex", "tokens": 30, "cost": 0.25},
            {"day": "2026-11-04", "provider": "codex", "tokens": 40, "cost": 0.5},
            {"day": "2026-11-04", "provider": "claude", "tokens": 41, "cost": null},
            {"day": "2026-11-05", "provider": "claude", "tokens": 51, "cost": null},
            {"day": "2026-11-05", "provider": "codex", "tokens": 50, "cost": 0.0},
            {"day": "2026-11-06", "provider": "codex", "tokens": 60, "cost": null},
            {"day": "2026-11-07", "provider": "codex", "tokens": 70, "cost": 99.0}
        ]});
        let days = daily(&report, true, today);
        assert_eq!(
            days,
            [
                (
                    "11/6".to_owned(),
                    [None, Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                    None
                ),
                (
                    "11/5".to_owned(),
                    [Some(0.0), None, Some(0.0), Some(0.0), Some(0.0)],
                    Some(0.0)
                ),
                (
                    "11/4".to_owned(),
                    [Some(0.5), None, Some(0.0), Some(0.0), Some(0.0)],
                    Some(0.5)
                ),
                (
                    "11/3".to_owned(),
                    [Some(0.25), Some(1.25), Some(0.0), Some(0.0), Some(0.0)],
                    Some(1.5)
                ),
                (
                    "11/2".to_owned(),
                    [Some(0.0), Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                    Some(0.0)
                ),
                (
                    "2025/8/31".to_owned(),
                    [Some(2.0), Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                    Some(2.0)
                ),
            ]
        );
        report["days"] = json!(7);
        assert_eq!(daily(&report, true, today), days[..5]);
        assert_eq!(
            daily(&report, false, today),
            [
                (
                    "11/6".to_owned(),
                    [Some(60.0), Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                    Some(60.0)
                ),
                (
                    "11/5".to_owned(),
                    [Some(50.0), Some(51.0), Some(0.0), Some(0.0), Some(0.0)],
                    Some(101.0)
                ),
                (
                    "11/4".to_owned(),
                    [Some(40.0), Some(41.0), Some(0.0), Some(0.0), Some(0.0)],
                    Some(81.0)
                ),
                (
                    "11/3".to_owned(),
                    [Some(30.0), Some(31.0), Some(0.0), Some(0.0), Some(0.0)],
                    Some(61.0)
                ),
            ]
        );
    }

    #[test]
    fn opencode_joins_the_chart_and_table_once_it_has_records() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let report = json!({"days": 7, "priced": true, "daily": [
            {"day": "2026-11-06", "provider": "opencode", "tokens": 9, "cost": null},
            {"day": "2026-11-06", "provider": "codex", "tokens": 3, "cost": 1.0}
        ]});
        assert_eq!(shown(&report), [0, 1, 2]);
        assert_eq!(shown(&json!({"daily": []})), [0, 1]);
        assert_eq!(
            daily(&report, true, today),
            [(
                "11/6".to_owned(),
                [Some(1.0), Some(0.0), None, Some(0.0), Some(0.0)],
                Some(1.0)
            )]
        );
        assert_eq!(
            columns(&report, today).0[6].values,
            [1.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn gemini_priced_usage_stays_in_cost_mode_without_forcing_token_fallback() {
        let today = Local::now().date_naive();
        let day = today.to_string();
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.usage.report = json!({
            "days": 7,
            "priced": true,
            "totals": {"requests": 3, "runs": 2, "tokens": 4200, "cost": 1.85},
            "daily": [
                {"day": day, "provider": "gemini", "tokens": 4200, "cost": 1.85}
            ],
            "models": [
                {"provider": "gemini", "model": "gemini-2.5-pro", "requests": 3, "runs": 2, "tokens": 4200, "cost": 1.85}
            ]
        });
        assert!(chart_is_priced(&state.usage.report));
        assert!(effective_priced(UsageUnit::Auto, &state.usage.report));
        assert_eq!(shown(&state.usage.report), [0, 1, 4]);
        assert_eq!(
            columns(&state.usage.report, today).0[6].values,
            [0.0, 0.0, 0.0, 0.0, 1.85]
        );
        assert_eq!(
            daily(&state.usage.report, true, today),
            [(
                format!("{}/{}", today.month(), today.day()),
                [Some(0.0), Some(0.0), Some(0.0), Some(0.0), Some(1.85)],
                Some(1.85)
            )]
        );

        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .children(ranges(s, &k))
                    .child(panel(s, &k, 680.0))
            },
            (720.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("usage-provider-gemini").is_some());
        let gemini_texts: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains("/usage-provider-gemini/"))
            .filter_map(|e| e.text)
            .collect();
        assert!(
            gemini_texts.iter().any(|t| t == "Gemini"),
            "{gemini_texts:?}"
        );
        assert!(
            gemini_texts.iter().any(|t| t == "$1.85"),
            "{gemini_texts:?}"
        );
        assert!(
            !gemini_texts.iter().any(|t| t.contains("Token")),
            "{gemini_texts:?}"
        );
    }

    #[test]
    fn provider_overview_distinguishes_unknown_cost_from_zero() {
        let mut state = State::default();
        state.usage.report = json!({
            "priced": true,
            "totals": {"cost": 2.0, "requests": 3, "tokens": 400},
            "models": [
                {"provider": "codex", "model": "priced", "cost": 2.0, "requests": 1, "tokens": 100},
                {"provider": "claude", "model": "unknown", "cost": null, "requests": 2, "tokens": 300}
            ]
        });
        let mut rt = Runtime::new(
            state,
            |state, _| {
                overview(
                    state,
                    true,
                    &Currency::new(state),
                    &crate::theme::kit(false),
                    400.0,
                )
            },
            (400.0, 300.0),
            Env::new(false, 1.0),
        );
        let provider_text = |rt: &Runtime<State>, provider: &str| {
            let path = format!("/usage-provider-{provider}/");
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains(&path))
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        rt.frame(0.0);
        let codex = provider_text(&rt, "codex");
        assert!(codex.iter().any(|line| line == "$2.00"), "{codex:?}");
        let claude = provider_text(&rt, "claude");
        assert!(claude.iter().any(|line| line == "—"), "{claude:?}");

        rt.update(|state, _| state.usage.report["models"][1]["cost"] = json!(0.0));
        rt.frame(0.0);
        let claude = provider_text(&rt, "claude");
        assert!(claude.iter().any(|line| line == "$0.00"), "{claude:?}");
    }

    #[test]
    fn what_was_paid_by_the_call_stands_apart_from_a_subscriptions_conversion() {
        let mut state = State::default();
        state.usage.report = json!({
            "priced": true,
            "totals": {"cost": 5.0, "requests": 3, "tokens": 400},
            "api": {"cost": 2.0, "requests": 0, "tokens": 0},
            "models": []
        });
        let mut rt = Runtime::new(
            state,
            |state, _| {
                overview(
                    state,
                    true,
                    &Currency::new(state),
                    &crate::theme::kit(false),
                    400.0,
                )
            },
            (400.0, 300.0),
            Env::new(false, 1.0),
        );
        let texts = |rt: &Runtime<State>, key: &str| {
            let path = format!("/{key}/");
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains(&path))
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        rt.frame(0.0);
        assert!(
            texts(&rt, "usage-api").is_empty(),
            "no Bot on a key: one figure"
        );
        rt.update(|state, _| state.usage.report["api"]["requests"] = json!(1));
        rt.frame(0.0);
        assert!(texts(&rt, "usage-api").iter().any(|t| t == "$2.00"));
        assert!(texts(&rt, "usage-plan").iter().any(|t| t == "$3.00"));
        assert!(rt.find("usage-split").is_some());
        rt.update(|state, _| state.usage.report["api"]["cost"] = Value::Null);
        rt.frame(0.0);
        assert!(texts(&rt, "usage-api").iter().any(|t| t == "—"));
        assert!(texts(&rt, "usage-plan").iter().any(|t| t == "—"));
        assert!(rt.find("usage-split").is_none());
    }

    #[test]
    fn what_was_paid_by_the_call_is_told_apart_by_vendor() {
        let mut state = State::default();
        state.usage.report = json!({
            "priced": true,
            "totals": {"cost": 5.0, "requests": 6, "tokens": 900},
            "api": {"cost": 2.0, "requests": 4, "tokens": 500},
            "vendors": [
                {"vendor": "deepseek", "name": "DeepSeek", "cost": 1.5, "tokens": 200, "unpriced": 0},
                {"vendor": "gone", "cost": 0.5, "tokens": 150, "unpriced": 1200},
                {"vendor": "", "cost": null, "tokens": 150, "unpriced": 150}
            ],
            "models": [
                {"provider": "claude", "model": "deepseek-v4", "api": true, "vendor": "deepseek", "cost": 1.5, "tokens": 200},
                {"provider": "claude", "model": "glm-9", "api": true, "vendor": "gone", "cost": 0.5, "tokens": 150},
                {"provider": "claude", "model": "kimi-k3", "api": true, "vendor": "", "cost": null, "tokens": 150},
                {"provider": "claude", "model": "claude-opus", "api": false, "vendor": null, "cost": 3.0, "tokens": 400}
            ]
        });
        let mut rt = Runtime::new(
            state,
            |state, _| {
                let (currency, k) = (Currency::new(state), crate::theme::kit(false));
                col()
                    .child(overview(state, true, &currency, &k, 400.0))
                    .child(breakdown(state, true, &currency, &k))
            },
            (600.0, 600.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts = |key: &str| {
            let path = format!("/{key}/");
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains(&path))
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        let (deleted, unknown) = (tr("已删除的供应商"), tr("未知供应商"));
        assert_eq!(texts("usage-vendor-0"), ["DeepSeek", "$1.50"]);
        // A vendor since deleted keeps its line, and says what its amount leaves out.
        let unpriced = t("{0} Token 未计价", &[&compact(1200.0)]);
        assert_eq!(
            texts("usage-vendor-1"),
            [deleted.as_str(), "$0.50", unpriced.as_str()]
        );
        // No price at all is a dash, never a free $0.
        assert_eq!(texts("usage-vendor-2")[..2], [unknown.as_str(), "—"]);
        let model = |i: usize| texts(&format!("usage-model-{i}"));
        assert!(model(0).contains(&"deepseek-v4 · DeepSeek".to_owned()));
        assert!(model(1).contains(&format!("glm-9 · {deleted}")));
        assert!(model(2).contains(&format!("kimi-k3 · {unknown}")));
        assert!(model(3).contains(&"claude-opus".to_owned()));
    }

    #[test]
    fn gemini_api_spend_with_runs_and_zero_requests_shows_split_and_vendors() {
        let mut state = State::default();
        state.usage.report = json!({
            "priced": true,
            "totals": {"cost": 3.25, "requests": 0, "runs": 3, "tokens": 6000},
            "api": {"cost": 3.25, "requests": 0, "runs": 3, "tokens": 6000},
            "vendors": [
                {"vendor": "google", "name": "Google", "cost": 2.0, "tokens": 4000, "unpriced": 0},
                {"vendor": "vertex", "name": "Google Vertex AI", "cost": 1.25, "tokens": 2000, "unpriced": 0}
            ],
            "models": [
                {"provider": "gemini", "model": "gemini-2.5-pro", "api": true, "vendor": "google", "runs": 2, "cost": 2.0, "tokens": 4000},
                {"provider": "gemini", "model": "gemini-2.5-flash", "api": true, "vendor": "vertex", "runs": 1, "cost": 1.25, "tokens": 2000}
            ]
        });
        let mut rt = Runtime::new(
            state,
            |state, _| {
                let (currency, k) = (Currency::new(state), crate::theme::kit(false));
                overview(state, true, &currency, &k, 400.0)
            },
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts = |key: &str| {
            let path = format!("/{key}/");
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains(&path))
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        assert!(texts("usage-api").iter().any(|t| t == "$3.25"));
        assert!(texts("usage-plan").iter().any(|t| t == "$0.00"));
        assert!(rt.find("usage-split").is_some());
        assert!(rt.find("usage-vendors").is_some());
        assert_eq!(texts("usage-vendor-0"), ["Google", "$2.00"]);
        assert_eq!(texts("usage-vendor-1"), ["Google Vertex AI", "$1.25"]);
    }

    #[test]
    fn api_bridge_runs_only_spend_for_claude_and_codex_shows_split_and_vendors() {
        let mut state = State::default();
        state.usage.report = json!({
            "priced": true,
            "totals": {"cost": 4.5, "requests": 0, "runs": 2, "tokens": 8000},
            "api": {"cost": 4.5, "requests": 0, "runs": 2, "tokens": 8000},
            "vendors": [
                {"vendor": "anthropic", "name": "Anthropic", "cost": 3.0, "tokens": 5000, "unpriced": 0},
                {"vendor": "openai", "name": "OpenAI", "cost": 1.5, "tokens": 3000, "unpriced": 0}
            ],
            "models": [
                {"provider": "claude", "model": "claude-sonnet-4-6", "api": true, "vendor": "anthropic", "requests": 0, "runs": 1, "cost": 3.0, "tokens": 5000},
                {"provider": "codex", "model": "gpt-5.4", "api": true, "vendor": "openai", "requests": 0, "runs": 1, "cost": 1.5, "tokens": 3000}
            ]
        });
        let mut rt = Runtime::new(
            state,
            |state, _| {
                let (currency, k) = (Currency::new(state), crate::theme::kit(false));
                overview(state, true, &currency, &k, 400.0)
            },
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts = |key: &str| {
            let path = format!("/{key}/");
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting && e.path.contains(&path))
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        assert!(texts("usage-api").iter().any(|t| t == "$4.50"));
        assert!(texts("usage-plan").iter().any(|t| t == "$0.00"));
        assert!(rt.find("usage-split").is_some());
        assert!(rt.find("usage-split-api").is_some());
        assert!(rt.find("usage-vendors").is_some());
        assert_eq!(texts("usage-vendor-0"), ["Anthropic", "$3.00"]);
        assert_eq!(texts("usage-vendor-1"), ["OpenAI", "$1.50"]);
        assert!(rt.find("usage-provider-claude").is_some());
        assert!(rt.find("usage-provider-codex").is_some());
        assert!(texts("usage-provider-claude").iter().any(|t| t == "$3.00"));
        assert!(texts("usage-provider-codex").iter().any(|t| t == "$1.50"));
    }

    #[test]
    fn small_costs_fill_the_usage_split_in_proportion() {
        let mut state = State::default();
        state.usage.report = json!({
            "priced": true,
            "totals": {"cost": 0.0004, "requests": 3},
            "api": {"cost": 0.0001, "requests": 1}
        });
        let mut rt = Runtime::new(
            state,
            |state, _| {
                overview(
                    state,
                    true,
                    &Currency::new(state),
                    &crate::theme::kit(false),
                    400.0,
                )
            },
            (400.0, 300.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let width = |key| rt.presented(key).unwrap().0[2];
        let available = width("usage-split") - 2.0;
        let paid = width("usage-split-api");
        let plan = width("usage-split-plan");
        assert!(available > 0.0);
        assert!(
            (paid + plan - available).abs() < 0.5,
            "available {available}, parts {paid} and {plan}"
        );
        assert!(
            (paid / (paid + plan) - 0.25).abs() < 0.01,
            "expected one quarter for API cost, parts {paid} and {plan}"
        );
    }

    #[test]
    fn long_words_stay_inside_their_own_column() {
        let lines = vec![Line {
            key: "long".into(),
            rank: Some(1),
            provider: Some("claude".into()),
            cells: vec![
                "claude-opus-5-5-with-a-very-long-name · API".into(),
                "一个很长很长很长很长很长很长很长很长很长很长很长的状态".into(),
                "28".into(),
                "1.1M".into(),
            ],
            bar: Some((0.9, crate::theme::parse("#d97757").unwrap())),
        }];
        let mut rt = Runtime::new(
            lines,
            |lines, _| {
                let lines = lines
                    .iter()
                    .map(|line| Line {
                        key: line.key.clone(),
                        rank: line.rank,
                        provider: line.provider.clone(),
                        cells: line.cells.clone(),
                        bar: line.bar,
                    })
                    .collect();
                table(
                    &["模型", "状态", "运行", "Token"],
                    lines,
                    &crate::theme::kit(false),
                )
            },
            (460.0, 300.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let mut words: Vec<[f32; 4]> = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains("/long/") && e.text.is_some())
            .map(|e| e.rect)
            .collect();
        words.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(words.len(), 5, "{words:?}");
        for pair in words.windows(2) {
            assert!(pair[0][0] + pair[0][2] <= pair[1][0] + 0.5, "{words:?}");
        }
        assert!(words.iter().all(|w| w[0] + w[2] <= 460.5), "{words:?}");
    }

    #[test]
    fn usage_currency_uses_owner_rates_and_yen_displays_whole_amounts() {
        let mut s = State {
            boot: json!({"currency": "JPY", "rates": {"USD": 1, "CNY": 7.2, "JPY": 155}}),
            ..State::default()
        };
        assert_eq!(Currency::new(&s).amount(12.0, 2), "¥1,860");
        s.boot["currency"] = json!("CNY");
        assert_eq!(Currency::new(&s).amount(12.0, 2), "¥86.40");
        s.boot["currency"] = json!("USD");
        assert_eq!(Currency::new(&s).amount(12.0, 2), "$12.00");
        assert_eq!(compact(1_000_000.0), "1M");
        assert_eq!(count(12_345_678), "12,345,678");
    }

    #[test]
    fn a_members_usage_from_saved_turns_labels_the_count_as_runs() {
        let day = Local::now().date_naive().to_string();
        let mut state = State {
            fixture: true,
            ready: true,
            panel: Some("usage".into()),
            boot: json!({"team":{"user":"tanaka","admin":false}}),
            ..State::default()
        };
        state.usage.report = json!({
            "days":30,"source":"runs","priced":false,
            "totals":{"requests":0,"runs":2,"tokens":1200},
            "daily":[{"day":day,"provider":"codex","tokens":1200}],
            "models":[{"provider":"codex","model":"company-model","requests":0,"runs":2,"tokens":1200}],
        });
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        assert!(rt.find("usage-models").is_some());
        assert!(rt.find("usage-departments").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(t("{0} 次运行", &["2"]).as_str()))
        );
    }

    #[test]
    fn antigravity_usage_shows_in_the_sidebar_and_keeps_unknown_bot_usage_unknown() {
        let date = Local::now().date_naive();
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.panel_cache.insert(
            USAGE_LIMITS.into(),
            json!({
                "groups":[{"id":"antigravity:0","name":"Antigravity · Gemini",
                    "provider":"antigravity","color":"#4285F4",
                    "rows":[{"label":"5 小时","left":23,"reset":"10 分钟后重置"}]}],
                "bars":[{"provider":"antigravity","left":23,"color":"#4285F4"}]
            }),
        );
        state.panel_cache.insert(USAGE_TODAY.into(), json!({"bots":[
            {"id":"agy","name":"Measured Bot","provider":"antigravity","tokens":282,"tokens_known":true},
            {"id":"old","name":"Old Bot","provider":"antigravity","tokens":0,"tokens_known":false}
        ]}));
        state.usage.peek = true;
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("usage-peek").is_some());
        // The sidebar groups windows under a shared card, unlike the full-width limits table.
        assert!(rt.find("usage-limit-antigravity:0").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|element| element.text.as_deref() == Some(t("剩 {0}%", &["23"]).as_str()))
        );

        rt.update(|s, _| {
            s.usage.peek = false;
            s.open_usage();
            s.usage.report = json!({"days":30,"priced":true,
                "totals":{"requests":1,"runs":1,"tokens":382,"cost":0.4},
                "daily":[
                    {"day":date.to_string(),"provider":"codex","tokens":100,"cost":0.4},
                    {"day":date.to_string(),"provider":"antigravity","tokens":282,"cost":null}
                ],
                "models":[
                    {"provider":"codex","model":"codex-fixture","requests":1,"tokens":100,"cost":0.4},
                    {"provider":"antigravity","model":"gemini-fixture","runs":1,"tokens":282,"cost":null}
                ]
            });
        });
        rt.frame(0.0);
        assert!(rt.find("usage-provider-antigravity").is_some());
        assert!(rt.find("usage-today-agy").is_some());
        assert!(rt.find("usage-today-old").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("282 Token"))
        );
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("—")));
        assert!(!chart_is_priced(&rt.state.usage.report));
        assert_eq!(
            columns(&rt.state.usage.report, date)
                .0
                .last()
                .unwrap()
                .values[3],
            282.0
        );
    }

    #[test]
    fn today_moves_each_face_to_its_own_row_and_keeps_incomplete_totals_open() {
        for width in [320.0, 390.0, 860.0] {
            for reduced in [false, true] {
                let mut state = State {
                    fixture: true,
                    ready: true,
                    ..State::default()
                };
                state.panel_cache.insert(
                    USAGE_TODAY.into(),
                    json!({"bots":[
                        {"id":"a","name":"Alpha","tokens":1200,"runs":2},
                        {"id":"b","name":"Beta","tokens":300,"runs":1},
                        {"id":"c","name":"Charlie","tokens":0,"runs":0}
                    ]}),
                );
                let mut rt = Runtime::new(
                    state,
                    |s, cx| {
                        s.motion.observe(390.0, false, cx.is_reduced_motion());
                        today::<State>(s, &crate::theme::kit(false)).unwrap()
                    },
                    (width, 500.0),
                    Env::new(false, 1.0),
                );
                rt.set_system_reduced_motion(reduced);
                rt.frame(0.0);
                let start = rt.presented("usage-today-avatar-b").unwrap().0;
                assert!(rt.find("usage-today-b").is_none());
                let toggle = "usage-today-toggle";
                tap(&mut rt, toggle);
                rt.frame(0.06);
                let during = rt.presented("usage-today-avatar-b").unwrap().0;
                rt.settle_all();
                rt.frame(0.0);
                let end = rt.presented("usage-today-avatar-b").unwrap().0;
                assert!(end[1] > start[1]);
                if reduced {
                    assert_eq!(during, end);
                } else {
                    assert!(
                        start[1] < during[1] && during[1] < end[1],
                        "{start:?} -> {during:?} -> {end:?}"
                    );
                }
                for id in ["a", "b", "c"] {
                    let [x, y, w, h] = rt.presented(&format!("usage-today-{id}")).unwrap().0;
                    let [ax, ay, aw, ah] =
                        rt.presented(&format!("usage-today-avatar-{id}")).unwrap().0;
                    assert!(
                        ax >= x
                            && ax + aw <= x + w
                            && ay >= y
                            && ay + ah <= y + h
                            && x + w <= width
                    );
                }
                tap(&mut rt, toggle);
                assert!(rt.find("usage-today-b").is_none());
                rt.update(|s, _| {
                    s.panel_cache.get_mut(USAGE_TODAY).unwrap()["bots"][1]["tokens"] = Value::Null;
                });
                rt.frame(0.0);
                assert!(rt.find(toggle).is_none());
                assert!(rt.find("usage-today-b").is_some());
            }
        }
    }

    #[test]
    fn opening_today_at_the_bottom_reveals_the_rows_without_another_swipe() {
        for size in [(320.0, 640.0), (390.0, 844.0), (1180.0, 800.0)] {
            let mut state = State::default();
            crate::fixtures::usage(&mut state);
            let mut rt = Runtime::new(state, crate::view::view, size, Env::new(false, 1.0));
            rt.frame(0.0);
            rt.update(|_, tx| tx.scroll_into_view("usage-today"));
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find("usage-today-meter").is_some());
            tap(&mut rt, "usage-today-toggle");
            rt.settle_all();
            rt.frame(0.0);
            for key in [
                "usage-today-toggle",
                "usage-today-review",
                "usage-today-idle",
            ] {
                let [x, y, w, h] = rt.presented(key).unwrap().0;
                assert!(
                    x >= 0.0 && y > 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5,
                    "{size:?} {key} at {x},{y} {w}x{h}"
                );
            }
            tap(&mut rt, "usage-today-toggle");
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find("usage-today-review").is_none());
            assert!(rt.find("usage-today-meter").is_some());
        }
    }

    #[test]
    fn usage_shows_ranges_today_limits_and_chart_from_the_native_owner_bar() {
        let day = Local::now().date_naive().to_string();
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.panel_cache.insert(USAGE_TODAY.into(), json!({"bots": [{"id": "alpha", "name": "合成助手", "waiting": 1, "runs": 2, "tokens": 12000}]}));
        state.panel_cache.insert(USAGE_LIMITS.into(), json!({"groups": [{"id": "codex", "name": "Codex", "provider": "codex", "color": "#10A37F", "rows": [{"label": "5 小时", "left": 15, "reset": "10 分钟后重置"}]}]}));
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        tap(&mut rt, "usage-entry");
        assert!(rt.find("usage-loading").is_some());
        for expected in ["/usage?days=30", USAGE_LIMITS, USAGE_TODAY] {
            assert!(
                rt.state.actions.iter().any(|action| {
                    matches!(action, Action::ReadPanel(path) if path == expected)
                })
            );
        }
        rt.update(move |state, _| {
            state.usage.report = json!({"days": 30, "priced": false,
                "totals": {"requests": 1, "tokens": 2500, "input": 1000, "cached": 500},
                "daily": [{"day": day, "provider": "codex", "tokens": 2500}],
                "models": [{"provider": "codex", "model": "fixture-model", "requests": 1, "tokens": 2500, "cost": null}],
                "computers": [{"id": null, "totals": {"tokens": 2000}},
                    {"id": "mac-1", "name": "Studio", "at": 0, "totals": {"tokens": 500}}]});
            state.usage.pending = false;
        });
        rt.frame(0.0);
        assert!(rt.find("usage-today-alpha").is_some());
        assert!(rt.find("usage-computer-0").is_some());
        assert!(rt.find("usage-computer-1").is_some());
        assert!(rt.find("usage-limit-codex-0").is_some());
        assert!(rt.find("usage-models").is_some());
        assert!(rt.find("usage-provider-codex").is_some());
        assert!(rt.find("usage-provider-claude").is_none());
        // The breakdown ranks the models, and by day lists each day that recorded something.
        assert!(rt.find("usage-model-0").is_some());
        rt.update_if(|_, tx| {
            tx.scroll_into_view("usage-by-day");
            false
        });
        rt.frame(0.0);
        tap(&mut rt, "usage-by-day");
        assert_eq!(rt.state.usage.breakdown, UsageBreakdown::Daily);
        assert!(rt.find("usage-model-0").is_none());
        let today = Local::now().date_naive();
        assert!(
            rt.find(&format!("usage-date-{}/{}", today.month(), today.day()))
                .is_some()
        );
        rt.update_if(|_, tx| {
            tx.scroll_into_view("usage-bar-29");
            false
        });
        rt.frame(0.0);
        tap(&mut rt, "usage-bar-29");
        assert_eq!(rt.state.usage.active_bar, Some(29));
        assert!(rt.find("usage-chart-tip").is_some());

        rt.update(|state, _| state.usage.report["scanning"] = json!(true));
        rt.frame(0.0);
        assert!(rt.find("usage-scanning").is_some());
        rt.update(|state, tx| {
            state.usage.error = Some("请求超时".into());
            tx.scroll_into_view("usage-error-retry");
        });
        rt.frame(0.0);
        assert!(rt.find("usage-scanning").is_none());
        assert!(rt.find("usage-models").is_some());
        tap(&mut rt, "usage-error-retry");
        assert!(rt.state.usage.error.is_none());
        assert!(
            matches!(rt.state.actions.last(), Some(Action::ReadPanel(path)) if path == "/usage?days=30")
        );

        tap(&mut rt, "usage-range-7");
        assert_eq!(rt.state.usage.days, 7);
        assert!(
            matches!(rt.state.actions.last(), Some(Action::ReadPanel(path)) if path == "/usage?days=7")
        );
    }

    #[test]
    fn unit_toggle_switches_cost_and_tokens_consistently_and_discloses_unpriced_tokens() {
        let day = Local::now().date_naive().to_string();
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.usage.report = json!({
            "days": 30,
            "priced": true,
            "totals": {"requests": 2, "runs": 1, "tokens": 3500, "cost": 2.5, "unpriced_tokens": 2500},
            "daily": [
                {"day": day, "provider": "codex", "tokens": 1000, "cost": 2.5},
                {"day": day, "provider": "antigravity", "tokens": 2500, "cost": null}
            ],
            "models": [
                {"provider": "codex", "model": "gpt-5", "requests": 2, "tokens": 1000, "cost": 2.5},
                {"provider": "antigravity", "model": "gemini-3", "runs": 1, "tokens": 2500, "cost": null}
            ]
        });
        assert!(!effective_priced(UsageUnit::Auto, &state.usage.report));
        assert!(effective_priced(UsageUnit::Cost, &state.usage.report));
        assert!(!effective_priced(UsageUnit::Tokens, &state.usage.report));

        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .children(ranges(s, &k))
                    .child(panel(s, &k, 680.0))
            },
            (720.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        // Auto with antigravity defaults to Token mode, hiding the priced unpriced-token note.
        assert!(rt.find("usage-unit").is_some());
        assert!(rt.find("usage-unpriced-note").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("3.5K"))
        );

        // Switching to Cost updates headline, chart, and discloses unpriced tokens.
        tap(&mut rt, "usage-unit-cost");
        assert_eq!(rt.state.usage.unit, UsageUnit::Cost);
        assert!(rt.find("usage-unpriced-note").is_some());
        let expected_note = t("另含 {0} 未计价 Token", &["2.5K"]);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("$2.50"))
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(expected_note.as_str()))
        );

        // Switching explicitly to Tokens flips headline & chart back and hides the cost note.
        tap(&mut rt, "usage-unit-tokens");
        assert_eq!(rt.state.usage.unit, UsageUnit::Tokens);
        assert!(rt.find("usage-unpriced-note").is_none());

        // When the report is unpriced, the Cost/Token toggle is hidden.
        rt.update(|s, _| s.usage.report["priced"] = json!(false));
        rt.frame(0.0);
        assert!(rt.find("usage-unit").is_none());
        assert!(!effective_priced(UsageUnit::Cost, &rt.state.usage.report));
    }

    #[test]
    fn per_bot_breakdown_tab_renders_bot_rows_and_empty_state() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.usage.report = json!({
            "days": 30,
            "priced": true,
            "totals": {"requests": 7, "runs": 7, "tokens": 5200, "cost": 1.5},
            "per_bot": [
                {"bot_id": "b1", "bot_name": "研究员", "runs": 5, "tokens": 4000, "cost": 1.5, "unpriced_tokens": 0},
                {"bot_id": "b2", "bot_name": "免费助手", "runs": 2, "tokens": 1200, "cost": null, "unpriced_tokens": 1200}
            ]
        });
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                breakdown(s, true, &Currency::new(s), &k)
            },
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "usage-by-bot");
        assert_eq!(rt.state.usage.breakdown, UsageBreakdown::Bots);
        assert!(rt.find("usage-bot-0").is_some());
        assert!(rt.find("usage-bot-1").is_some());
        let expected_runs = t("{0} 次", &["5"]);
        let expected_unpriced = t("{0} Token 未计价", &["1.2K"]);
        let all_text: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(all_text.contains(&"研究员".to_owned()), "{all_text:?}");
        assert!(all_text.contains(&expected_runs), "{all_text:?}");
        assert!(all_text.contains(&"$1.50".to_owned()), "{all_text:?}");
        assert!(all_text.contains(&expected_unpriced), "{all_text:?}");

        rt.update(|s, _| s.usage.report["per_bot"] = json!([]));
        rt.frame(0.0);
        assert!(rt.find("usage-bots-empty").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(tr("这段时间还没有 Bot 运行记录。").as_str()))
        );
    }

    #[test]
    fn budget_card_renders_alerts_progress_and_inline_editor() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.usage.report = json!({
            "days": 30,
            "priced": true,
            "totals": {"requests": 1, "runs": 1, "tokens": 100, "cost": 8.5},
            "budget": {
                "daily_usd": 10.0,
                "monthly_usd": 150.0,
                "warn_percent": 80,
                "daily_spent_usd": 8.5,
                "monthly_spent_usd": 82.1,
                "daily_percent": 85,
                "monthly_percent": 55,
                "alert": "warning"
            }
        });
        let mut rt = Runtime::new(
            state,
            |s, _| budget_card(s, &crate::theme::kit(false), 600.0),
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("usage-budget-alert").is_some());
        assert!(rt.find("usage-budget-daily").is_some());
        assert!(rt.find("usage-budget-monthly").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(tr("已接近设定的花费预算").as_str()))
        );

        rt.update(|s, _| s.usage.report["budget"]["alert"] = json!("exceeded"));
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(tr("已超出设定的花费预算").as_str()))
        );

        tap(&mut rt, "usage-budget-edit");
        assert!(rt.state.usage.budget_editing);
        assert!(rt.find("usage-budget-form").is_some());
        assert!(
            rt.find("usage-budget-edit").is_none(),
            "header edit button should hide while editing to avoid duplicate Cancel"
        );
        assert!(rt.find("usage-budget-cancel").is_some());
        tap(&mut rt, "usage-budget-cancel");
        assert!(!rt.state.usage.budget_editing);
        assert!(rt.find("usage-budget-edit").is_some());

        tap(&mut rt, "usage-budget-edit");
        assert!(rt.state.usage.budget_editing);
        assert!(rt.find("usage-budget-form").is_some());
        let expected_daily_title = format!("{} (USD)", tr("每日预算"));
        let expected_monthly_title = format!("{} (USD)", tr("每月预算"));
        let editor_text: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            editor_text.contains(&expected_daily_title),
            "expected USD unit in daily budget label: {editor_text:?}"
        );
        assert!(
            editor_text.contains(&expected_monthly_title),
            "expected USD unit in monthly budget label: {editor_text:?}"
        );

        // Validation error on invalid amount.
        rt.update(|s, _| {
            s.edits.insert(BUDGET_DAILY_KEY.into(), TextEdit::new("-5"));
        });
        rt.frame(0.0);
        tap(&mut rt, "usage-budget-save");
        assert!(rt.state.usage.budget_error.is_some());
        assert!(rt.find("usage-budget-error").is_some());

        // Valid save dispatches Action::SaveUsageBudget.
        rt.update(|s, _| {
            s.edits.insert(BUDGET_DAILY_KEY.into(), TextEdit::new("15"));
            s.edits
                .insert(BUDGET_MONTHLY_KEY.into(), TextEdit::new("200"));
            s.edits.insert(BUDGET_WARN_KEY.into(), TextEdit::new("85"));
        });
        rt.frame(0.0);
        tap(&mut rt, "usage-budget-save");
        assert!(rt.state.usage.budget_busy);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::SaveUsageBudget {
                daily_usd: Some(d),
                monthly_usd: Some(m),
                warn_percent: 85
            }) if (*d - 15.0).abs() < 1e-6 && (*m - 200.0).abs() < 1e-6
        ));
    }

    #[test]
    fn csv_export_button_dispatches_export_action() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.usage.days = 30;
        state.usage.report = json!({
            "days": 30,
            "priced": true,
            "totals": {"requests": 1, "runs": 0, "tokens": 100, "cost": 0.1}
        });
        let mut rt = Runtime::new(
            state,
            |s, _| ranges(s, &crate::theme::kit(false)).unwrap(),
            (800.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("usage-export-csv").is_some());
        tap(&mut rt, "usage-export-csv");
        assert!(rt.state.usage.export_busy);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ExportUsageCsv { days: 30 })
        ));
    }

    #[test]
    fn format_budget_input_preserves_small_positive_values_without_rounding_to_zero() {
        for small in [0.004, 0.005, 0.0005, 0.0099] {
            let formatted = format_budget_input(Some(small), "USD");
            assert_ne!(formatted, "0");
            assert!(!formatted.is_empty());
            let parsed = parse_optional_budget(&formatted)
                .expect("formatted small budget must parse back cleanly")
                .expect("small budget must remain Some");
            assert!((parsed - small).abs() < 1e-12, "{small} -> {formatted}");
        }
        assert_eq!(format_budget_input(Some(0.01), "USD"), "0.01");
        assert_eq!(format_budget_input(Some(0.5), "USD"), "0.5");
        assert_eq!(format_budget_input(Some(10.0), "USD"), "10");
        assert_eq!(format_budget_input(Some(10.25), "CNY"), "10.25");
        assert_eq!(format_budget_input(Some(1553.4), "JPY"), "1553");
        assert_eq!(format_budget_input(Some(1553.6), "JPY"), "1554");
        assert_eq!(format_budget_input(Some(0.25), "JPY"), "0.25");
        assert_eq!(format_budget_input(Some(0.0), "USD"), "");
        assert_eq!(format_budget_input(Some(-1.0), "USD"), "");
        assert_eq!(format_budget_input(None, "JPY"), "");
    }

    #[test]
    fn budget_card_localizes_cny_and_jpy_prefill_validates_usd_bounds_and_dispatches_usd() {
        let mut cny_state = State {
            fixture: true,
            ready: true,
            boot: json!({
                "currency": "CNY",
                "rates": {"USD": 1.0, "JPY": 155.34, "CNY": 7.25}
            }),
            ..State::default()
        };
        cny_state.usage.report = json!({
            "days": 30,
            "priced": true,
            "totals": {"requests": 1, "runs": 1, "tokens": 100, "cost": 5.0},
            "budget": {
                "daily_usd": 10.0,
                "monthly_usd": 100.0,
                "warn_percent": 80,
                "daily_spent_usd": 5.0,
                "monthly_spent_usd": 20.0,
                "daily_percent": 50,
                "monthly_percent": 20,
                "alert": "none"
            }
        });
        let mut rt = Runtime::new(
            cny_state,
            |s, _| budget_card(s, &crate::theme::kit(false), 600.0),
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "usage-budget-edit");
        assert_eq!(rt.state.edit(BUDGET_DAILY_KEY).text, "72.5");
        assert_eq!(rt.state.edit(BUDGET_MONTHLY_KEY).text, "725");
        let editor_text: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(editor_text.contains(&format!("{} (CNY)", tr("每日预算"))));
        assert!(editor_text.contains(&format!("{} (CNY)", tr("每月预算"))));

        // Reject values exceeding $1,000,000 USD equivalent client-side.
        rt.update(|s, _| {
            s.edits
                .insert(BUDGET_DAILY_KEY.into(), TextEdit::new("8000000"));
        });
        rt.frame(0.0);
        tap(&mut rt, "usage-budget-save");
        assert!(rt.state.usage.budget_error.is_some());
        assert!(!rt.state.usage.budget_busy);
        assert!(rt.state.actions.is_empty());

        // Reject tiny local values that underflow local_to_usd to 0.0.
        rt.update(|s, _| {
            s.edits
                .insert(BUDGET_DAILY_KEY.into(), TextEdit::new("1e-324"));
        });
        rt.frame(0.0);
        tap(&mut rt, "usage-budget-save");
        assert!(rt.state.usage.budget_error.is_some());
        assert!(rt.state.actions.is_empty());

        // Valid CNY amounts convert back to USD before dispatching SaveUsageBudget.
        rt.update(|s, _| {
            s.edits
                .insert(BUDGET_DAILY_KEY.into(), TextEdit::new("145"));
            s.edits
                .insert(BUDGET_MONTHLY_KEY.into(), TextEdit::new("725"));
            s.edits.insert(BUDGET_WARN_KEY.into(), TextEdit::new("75"));
        });
        rt.frame(0.0);
        tap(&mut rt, "usage-budget-save");
        assert!(rt.state.usage.budget_busy);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::SaveUsageBudget {
                daily_usd: Some(d),
                monthly_usd: Some(m),
                warn_percent: 75
            }) if (*d - 20.0).abs() < 1e-6 && (*m - 100.0).abs() < 1e-6
        ));

        // JPY pre-fill rounds to 0 decimals matching Currency::format_amount without drift.
        let mut jpy_state = State {
            fixture: true,
            ready: true,
            boot: json!({
                "currency": "JPY",
                "rates": {"USD": 1.0, "JPY": 155.34, "CNY": 7.25}
            }),
            ..State::default()
        };
        jpy_state.usage.report = json!({
            "days": 30,
            "priced": true,
            "totals": {"requests": 1, "runs": 1, "tokens": 100, "cost": 5.0},
            "budget": {
                "daily_usd": 10.0,
                "monthly_usd": 100.0,
                "warn_percent": 80,
                "daily_spent_usd": 5.0,
                "monthly_spent_usd": 20.0,
                "daily_percent": 50,
                "monthly_percent": 20,
                "alert": "none"
            }
        });
        let mut jpy_rt = Runtime::new(
            jpy_state,
            |s, _| budget_card(s, &crate::theme::kit(false), 600.0),
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        jpy_rt.frame(0.0);
        tap(&mut jpy_rt, "usage-budget-edit");
        assert_eq!(jpy_rt.state.edit(BUDGET_DAILY_KEY).text, "1553");
        assert_eq!(jpy_rt.state.edit(BUDGET_MONTHLY_KEY).text, "15534");
        let jpy_text: Vec<String> = jpy_rt
            .elements()
            .into_iter()
            .filter_map(|e| e.text)
            .collect();
        assert!(jpy_text.contains(&format!("{} (JPY)", tr("每日预算"))));
        assert!(jpy_text.contains(&format!("{} (JPY)", tr("每月预算"))));
    }

    #[test]
    fn storage_backup_renders_link_on_desktop_without_space_folder_read_and_inline_on_mobile() {
        // Desktop renders storage_backup_link and opens storage::PAGE with path: None. What the
        // page reads when it opens is the build's hooks' to say.
        let desktop = State {
            fixture: true,
            ready: true,
            panel: Some("usage".into()),
            ..State::default()
        };
        let mut desktop_rt = Runtime::new(
            desktop,
            |s, _| storage_backup_for(s, &crate::theme::kit(false), false),
            (360.0, 240.0),
            Env::new(false, 1.0),
        );
        desktop_rt.frame(0.0);
        assert!(desktop_rt.find("usage-storage-backup-link").is_some());
        assert!(desktop_rt.find("backup-section").is_none());
        tap(&mut desktop_rt, "usage-open-storage");
        assert_eq!(
            desktop_rt.state.panel.as_deref(),
            Some(super::super::storage::PAGE)
        );

        // Mobile keeps rendering backup_section_in inline.
        let mobile = State {
            fixture: true,
            ready: true,
            panel: Some("usage".into()),
            ..State::default()
        };
        let mut mobile_rt = Runtime::new(
            mobile,
            |s, _| storage_backup_for(s, &crate::theme::kit(false), true),
            (360.0, 400.0),
            Env::new(false, 1.0),
        );
        mobile_rt.frame(0.0);
        assert!(mobile_rt.find("backup-section").is_some());
        assert!(mobile_rt.find("usage-storage-backup-link").is_none());
    }

    #[test]
    fn limit_list_fits_long_russian_remaining_percentage_without_clipping() {
        fn ru_remaining_template() -> String {
            let ru_path =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shared/locales/ru.json");
            let ru: Value = serde_json::from_slice(&std::fs::read(&ru_path).unwrap()).unwrap();
            ru["ui"]["剩 {0}%"]
                .as_str()
                .expect("missing Russian translation for remaining percentage")
                .to_owned()
        }

        let expected = ru_remaining_template().replace("{0}", "100");
        let k = crate::theme::kit(false);
        let figure_font = tnum(font(&k, 13.0, 500.0));
        let (measured_w, measured_h) = rune::text::measure(&expected, &[], figure_font, None);

        let mut rt = Runtime::new(
            State::default(),
            |_, _| {
                let groups = vec![json!({
                    "id": "codex",
                    "name": "Codex",
                    "provider": "codex",
                    "rows": [
                        {"label": "5h", "used": 0, "left": 100}
                    ]
                })];
                let k = crate::theme::kit(false);
                let template = ru_remaining_template();
                limit_list_with(&groups, &k, 520.0, |pct| template.replace("{0}", pct))
            },
            (520.0, 200.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let label_el = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(expected.as_str()))
            .unwrap_or_else(|| panic!("missing Russian remaining label {expected:?}"));
        assert!(
            label_el.rect[2] + 0.5 >= measured_w,
            "remaining label {expected:?} clipped: rect_w={} < measured_w={measured_w}",
            label_el.rect[2]
        );
        assert!(
            label_el.rect[3] <= measured_h * 1.5,
            "remaining label {expected:?} wrapped onto multiple lines: rect_h={} vs measured_h={measured_h}",
            label_el.rect[3]
        );
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    /// A team whose departments used tokens, through the edition's usage hook.
    struct Departments;
    impl crate::hooks::SessionHooks for Departments {}
    impl crate::hooks::NavigationHooks for Departments {}
    impl crate::hooks::RuntimeHooks for Departments {}
    impl crate::hooks::DecoratorHooks for Departments {
        fn department_usage(&self, _s: &State) -> Option<crate::hooks::DepartmentUsage> {
            Some((vec![(0, "Sales".into(), 3_700_000)], 0, false))
        }
    }
    impl crate::hooks::ClientHooks for Departments {
        fn session(&self) -> &dyn crate::hooks::SessionHooks {
            self
        }
        fn navigation(&self) -> &dyn crate::hooks::NavigationHooks {
            self
        }
        fn decorators(&self) -> &dyn crate::hooks::DecoratorHooks {
            self
        }
        fn runtime(&self) -> &dyn crate::hooks::RuntimeHooks {
            self
        }
    }

    #[test]
    fn an_empty_own_report_says_nothing_above_the_departments_that_used_tokens() {
        let render = |hooks: Option<std::sync::Arc<dyn crate::hooks::ClientHooks>>| {
            let mut state = State::default();
            if let Some(hooks) = hooks {
                state.hooks = hooks;
            }
            state.usage.report = json!({"totals": {"requests": 0, "runs": 0}});
            let mut rt = Runtime::new(
                state,
                |s, _| panel(s, &crate::theme::kit(false), 480.0),
                (520.0, 900.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            (
                rt.find("usage-empty").is_some(),
                rt.find("usage-departments").is_some(),
            )
        };
        assert_eq!(render(None), (true, false));
        assert_eq!(
            render(Some(std::sync::Arc::new(Departments))),
            (false, true)
        );
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

        /// Chart axis `ceiling(peak)` is always finite, strictly positive, and `>= peak`,
        /// and `format_budget_input` never collapses any positive budget down to `"0"` and
        /// round-trips through `parse_optional_budget`.
        #[test]
        fn usage_chart_ceiling_bounds_peak_and_budget_formatting_round_trips(
            peak in 0.0f64..1e9,
            budget in 0.0001f64..100_000.0,
        ) {
            let top = ceiling(peak);
            proptest::prop_assert!(top.is_finite() && top > 0.0);
            proptest::prop_assert!(top >= peak);

            let formatted = format_budget_input(Some(budget), "USD");
            proptest::prop_assert!(!formatted.is_empty() && formatted != "0");
            let parsed = parse_optional_budget(&formatted)
                .expect("formatted budget parses")
                .expect("positive budget stays Some");
            proptest::prop_assert!((parsed - budget).abs() <= 0.01);
        }
    }
}
