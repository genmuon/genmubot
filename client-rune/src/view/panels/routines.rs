//! Global Automation Center and reusable Visual Schedule Builder.
use std::collections::{HashMap, HashSet};

use chrono::{Local, NaiveDate, TimeZone};
use genmubot_client_core::i18n::{t, t_server};
use rune::{El, TextEdit, col, el, icon, row, text};
use rune_kit::{Kit, TextArea, TextInput};
use serde_json::{Value, json};

use crate::model::{Action, RoutineChange, State};
use crate::theme::{FocusHalo as _, font, line, tr};
use crate::view::{badge, bot_details::routines as shared, confirm_dialog, copy, icons, tabs};

pub(crate) const PAGE: &str = "routines";
pub(crate) const PATH: &str = "/routines";
const BOT_PICKER_KEY: &str = "routines-form-bot";

pub(crate) fn runs_path(id: &str) -> String {
    format!("{PATH}/{}/runs", crate::composition::encode(id))
}

pub(crate) fn runs_request_path(id: &str, bot_id: &str, include_bot: bool) -> String {
    if include_bot && !bot_id.is_empty() {
        format!(
            "{PATH}/{}/runs?bot={}",
            crate::composition::encode(id),
            crate::composition::encode(bot_id)
        )
    } else {
        runs_path(id)
    }
}

pub(crate) fn runs_cache_path(path: &str) -> &str {
    path.split_once('?').map_or(path, |(base, _)| base)
}

pub(crate) fn reads_runs(path: &str) -> bool {
    let base = runs_cache_path(path);
    base.strip_prefix("/routines/")
        .and_then(|tail| tail.strip_suffix("/runs"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

pub(crate) fn reads_bot_routines(path: &str) -> bool {
    path.strip_prefix("/bots/")
        .and_then(|tail| tail.strip_suffix("/routines"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Enabled,
    Failing,
    Paused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScheduleMode {
    #[default]
    Daily,
    Workdays,
    Weekly,
    Hourly,
    Once,
    Watch,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleSpec {
    Cron(String),
    At(String),
    Watch(String),
}

#[derive(Clone, Debug)]
pub struct RoutineForm {
    pub editing_id: Option<String>,
    pub bot_id: String,
    pub bot_locked: bool,
    pub name: TextEdit,
    pub mode: ScheduleMode,
    pub time: TextEdit,
    /// Cron weekday: 0 = Sun, 1 = Mon .. 6 = Sat.
    pub weekday: u8,
    pub date: TextEdit,
    pub watch_path: TextEdit,
    pub custom_cron: TextEdit,
    pub prompt: TextEdit,
    pub quiet: bool,
}

#[derive(Default)]
pub struct RoutinesState {
    pub filter: Filter,
    pub runs: HashSet<String>,
    pub runs_errors: HashMap<String, String>,
    pub confirm_delete: Option<(String, String, String)>,
    pub form: Option<RoutineForm>,
}

impl RoutineForm {
    pub fn new(bot_id: String, bot_locked: bool) -> Self {
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        Self {
            editing_id: None,
            bot_id,
            bot_locked,
            name: TextEdit::new(""),
            mode: ScheduleMode::Daily,
            time: TextEdit::new("09:00"),
            weekday: 1,
            date: TextEdit::new(&today),
            watch_path: TextEdit::new("mine/"),
            custom_cron: TextEdit::new("0 9 * * *"),
            prompt: TextEdit::new(""),
            quiet: false,
        }
    }

    pub fn from_routine(routine: &Value) -> Self {
        let bot_id = routine["bot_id"].as_str().unwrap_or("").to_owned();
        let mut form = Self::new(bot_id, true);
        form.editing_id = routine["id"].as_str().map(str::to_owned);
        form.name = TextEdit::new(routine["name"].as_str().unwrap_or(""));
        form.prompt = TextEdit::new(routine["prompt"].as_str().unwrap_or(""));
        form.quiet = routine["quiet"] == true;

        if let Some(watch) = routine["watch"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
        {
            form.mode = ScheduleMode::Watch;
            form.watch_path = TextEdit::new(watch);
            return form;
        }

        let raw_schedule = routine["schedule"].as_str().unwrap_or("").trim();
        if raw_schedule == "@once" {
            form.mode = ScheduleMode::Once;
            if let Some(ts) = routine["next_run_at"].as_i64()
                && let Some(dt) = chrono::DateTime::from_timestamp(ts, 0)
            {
                let local = dt.with_timezone(&Local);
                form.date = TextEdit::new(local.format("%Y-%m-%d").to_string());
                form.time = TextEdit::new(local.format("%H:%M").to_string());
            }
            return form;
        }

        if raw_schedule == "0 * * * *" {
            form.mode = ScheduleMode::Hourly;
            return form;
        }

        let fields: Vec<&str> = raw_schedule.split_whitespace().collect();
        if fields.len() == 5 {
            let [m, h, dom, mon, dow] = [fields[0], fields[1], fields[2], fields[3], fields[4]];
            if dom == "*"
                && mon == "*"
                && let (Ok(minute), Ok(hour)) = (m.parse::<u32>(), h.parse::<u32>())
                && hour < 24
                && minute < 60
            {
                let clock = format!("{hour:02}:{minute:02}");
                if dow == "*" {
                    form.mode = ScheduleMode::Daily;
                    form.time = TextEdit::new(&clock);
                    return form;
                }
                if dow == "1-5" {
                    form.mode = ScheduleMode::Workdays;
                    form.time = TextEdit::new(&clock);
                    return form;
                }
                if dow.len() == 1
                    && let Ok(day) = dow.parse::<u8>()
                    && day <= 7
                {
                    form.mode = ScheduleMode::Weekly;
                    form.weekday = day % 7;
                    form.time = TextEdit::new(&clock);
                    return form;
                }
            }
        }

        form.mode = ScheduleMode::Custom;
        form.custom_cron = TextEdit::new(raw_schedule);
        form
    }

    /// Generates the schedule spec (`schedule`, `at`, or `watch`) for the current preset.
    pub fn build_schedule(&self) -> Result<ScheduleSpec, String> {
        match self.mode {
            ScheduleMode::Daily => {
                let (h, m) = parse_hh_mm(&self.time.text)?;
                Ok(ScheduleSpec::Cron(format!("{m} {h} * * *")))
            }
            ScheduleMode::Workdays => {
                let (h, m) = parse_hh_mm(&self.time.text)?;
                Ok(ScheduleSpec::Cron(format!("{m} {h} * * 1-5")))
            }
            ScheduleMode::Weekly => {
                let (h, m) = parse_hh_mm(&self.time.text)?;
                let day = self.weekday % 7;
                Ok(ScheduleSpec::Cron(format!("{m} {h} * * {day}")))
            }
            ScheduleMode::Hourly => Ok(ScheduleSpec::Cron("0 * * * *".into())),
            ScheduleMode::Once => {
                let date = NaiveDate::parse_from_str(self.date.text.trim(), "%Y-%m-%d")
                    .map_err(|_| tr("请输入有效的日期（YYYY-MM-DD）"))?;
                let (h, m) = parse_hh_mm(&self.time.text)?;
                Ok(ScheduleSpec::At(format!(
                    "{} {:02}:{:02}",
                    date.format("%Y-%m-%d"),
                    h,
                    m
                )))
            }
            ScheduleMode::Watch => {
                let path = self.watch_path.text.trim();
                let valid_prefix = path == "mine" || path.starts_with("mine/");
                let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
                let has_bad_segment = path.contains('\\')
                    || segments.iter().any(|seg| matches!(*seg, "." | ".."))
                    || (segments.len() >= 2 && segments[0] == "mine" && segments[1] == "bots");
                if !valid_prefix || has_bad_segment {
                    return Err(t_server("只能盯我的资料里的内容"));
                }
                Ok(ScheduleSpec::Watch(path.to_owned()))
            }
            ScheduleMode::Custom => {
                let cron = self.custom_cron.text.trim();
                if !valid_cron(cron) {
                    return Err(tr("请输入标准 5 段 Cron 表达式"));
                }
                Ok(ScheduleSpec::Cron(cron.to_owned()))
            }
        }
    }

    pub fn preview(&self) -> Result<String, String> {
        match self.build_schedule()? {
            ScheduleSpec::Cron(cron) => Ok(shared::schedule(&cron)),
            ScheduleSpec::At(at) => {
                let formatted = chrono::NaiveDateTime::parse_from_str(&at, "%Y-%m-%d %H:%M")
                    .ok()
                    .and_then(|ndt| Local.from_local_datetime(&ndt).earliest())
                    .map(|dt| shared::moment(dt.timestamp()))
                    .unwrap_or(at);
                Ok(t("一次 · {0}", &[&formatted]))
            }
            ScheduleSpec::Watch(path) => Ok(shared::watch_label(&path)),
        }
    }

    pub fn build_body(&self) -> Result<Value, String> {
        if self.bot_id.trim().is_empty() {
            return Err(tr("请选择一个 Bot"));
        }
        let name = self.name.text.trim();
        if name.is_empty() {
            return Err(tr("请输入任务名称"));
        }
        let prompt = self.prompt.text.trim();
        if prompt.is_empty() {
            return Err(tr("请输入任务内容"));
        }
        let spec = self.build_schedule()?;
        let mut body = if self.editing_id.is_some() {
            json!({
                "name": name,
                "prompt": prompt,
                "quiet": self.quiet,
            })
        } else {
            json!({
                "bot_id": self.bot_id,
                "name": name,
                "prompt": prompt,
                "quiet": self.quiet,
            })
        };
        match spec {
            ScheduleSpec::Cron(cron) => body["schedule"] = cron.into(),
            ScheduleSpec::At(at) => body["at"] = at.into(),
            ScheduleSpec::Watch(watch) => body["watch"] = watch.into(),
        }
        Ok(body)
    }
}

fn parse_hh_mm(raw: &str) -> Result<(u32, u32), String> {
    let trimmed = raw.trim();
    let Some((h_str, m_str)) = trimmed.split_once(':') else {
        return Err(tr("请输入有效时间（HH:MM）"));
    };
    if h_str.is_empty()
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(tr("请输入有效时间（HH:MM）"));
    }
    let hour: u32 = h_str.parse().map_err(|_| tr("请输入有效时间（HH:MM）"))?;
    let minute: u32 = m_str.parse().map_err(|_| tr("请输入有效时间（HH:MM）"))?;
    if hour > 23 || minute > 59 {
        return Err(tr("请输入有效时间（HH:MM）"));
    }
    Ok((hour, minute))
}

fn valid_cron_field(text: &str, low: u32, high: u32) -> bool {
    if text.is_empty() {
        return false;
    }
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let Ok(step) = step.parse::<u32>() else {
                    return false;
                };
                (range, step)
            }
            None => (part, 1),
        };
        let (start, end) = if range == "*" {
            (low, high)
        } else if let Some((a, b)) = range.split_once('-') {
            let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>()) else {
                return false;
            };
            (a, b)
        } else {
            let Ok(single) = range.parse::<u32>() else {
                return false;
            };
            (single, if part.contains('/') { high } else { single })
        };
        if step == 0 || start < low || end > high || start > end {
            return false;
        }
    }
    true
}

fn valid_cron(schedule: &str) -> bool {
    let parts: Vec<&str> = schedule.split_whitespace().collect();
    let [minute, hour, day, month, weekday] = parts[..] else {
        return false;
    };
    valid_cron_field(minute, 0, 59)
        && valid_cron_field(hour, 0, 23)
        && valid_cron_field(day, 1, 31)
        && valid_cron_field(month, 1, 12)
        && valid_cron_field(weekday, 0, 7)
}

pub(crate) fn eligible_bots(s: &State) -> Vec<&Value> {
    s.bots
        .iter()
        .filter(|bot| {
            let Some(id) = bot["id"].as_str() else {
                return false;
            };
            !id.is_empty()
                && bot["hidden"] != true
                && !bot["members"].is_array()
                && bot["special"].is_null()
                && !crate::model::chat_only(bot)
                && !super::super::quota::sleeping(s, id)
                && bot["market"]["paused"] != true
        })
        .collect()
}

fn is_market_bot(s: &State, bot_id: &str) -> bool {
    s.bots
        .iter()
        .find(|bot| bot["id"].as_str() == Some(bot_id))
        .is_some_and(|bot| bot["market"].is_object())
}

fn build_body_for(s: &State, form: &RoutineForm) -> Result<Value, String> {
    if !form.bot_locked
        && !eligible_bots(s)
            .iter()
            .any(|bot| bot["id"].as_str() == Some(form.bot_id.as_str()))
    {
        return Err(tr("请选择一个 Bot"));
    }
    if form.mode == ScheduleMode::Watch && is_market_bot(s, &form.bot_id) {
        return Err(t_server("从市场获取的 Bot 不能盯资料空间"));
    }
    form.build_body()
}

pub(crate) fn close_bot_picker(s: &mut State) {
    if super::super::select_open(s, BOT_PICKER_KEY) {
        s.edits.remove(super::super::SELECT_OPEN);
    }
}

pub(crate) fn open(s: &mut State) {
    close_bot_picker(s);
    s.routines.form = None;
    s.routines.confirm_delete = None;
    super::open(s, PAGE, Some(PATH));
}

pub(crate) fn open_create(s: &mut State, bot_id: Option<&str>) {
    close_bot_picker(s);
    let (chosen_bot, locked) = match bot_id {
        Some(id) if !id.is_empty() => (id.to_owned(), true),
        _ => {
            let first = s
                .selected
                .as_deref()
                .filter(|id| {
                    eligible_bots(s)
                        .iter()
                        .any(|b| b["id"].as_str() == Some(*id))
                })
                .map(str::to_owned)
                .or_else(|| {
                    eligible_bots(s)
                        .first()
                        .and_then(|b| b["id"].as_str())
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            (first, false)
        }
    };
    let mut form = RoutineForm::new(chosen_bot, locked);
    form.name.focused = true;
    s.routines.confirm_delete = None;
    s.routines.form = Some(form);
    if s.panel.as_deref() != Some(PAGE) {
        super::open(s, PAGE, Some(PATH));
    } else {
        s.error = None;
    }
}

pub(crate) fn open_edit(s: &mut State, routine: &Value) {
    close_bot_picker(s);
    let mut form = RoutineForm::from_routine(routine);
    form.name.focused = true;
    s.routines.confirm_delete = None;
    s.routines.form = Some(form);
    s.error = None;
}

pub(crate) fn close_form(s: &mut State) {
    close_bot_picker(s);
    s.routines.form = None;
    s.error = None;
}

pub(crate) fn refresh(s: &mut State) {
    if !s.ready || s.busy {
        return;
    }
    s.error = None;
    s.dispatch(Action::ReadPanel(PATH.into()));
}

pub(crate) fn back_key(s: &State) -> Option<&'static str> {
    s.routines.form.is_some().then_some("routines-form-back")
}

pub(crate) fn step_back(s: &mut State) -> bool {
    if s.routines.confirm_delete.take().is_some() {
        return true;
    }
    if super::super::select_open(s, BOT_PICKER_KEY) {
        close_bot_picker(s);
        return true;
    }
    s.routines.form.take().is_some()
}

pub(crate) fn close(s: &mut State) {
    close_bot_picker(s);
    s.routines.form = None;
    s.routines.confirm_delete = None;
}

pub(crate) fn reset(s: &mut State) {
    close_bot_picker(s);
    s.routines.form = None;
    s.routines.confirm_delete = None;
    s.routines.runs.clear();
    s.routines.runs_errors.clear();
}

pub(crate) fn header_actions(s: &State, k: &Kit) -> El {
    let form_open = s.routines.form.is_some();
    let no_bots = eligible_bots(s).is_empty();
    let can_create = s.ready && !s.busy && !no_bots;
    let mut actions = row().gap(4.0).center_y();
    if !form_open {
        let mut create = super::small_primary(k, "routines-new", "+ 新建", !can_create, |s| {
            open_create(s, None)
        });
        if no_bots {
            create = create.help(tr("暂无可创建定时任务的 Bot"));
        }
        actions = actions.child(create).child(super::super::icon_button_off(
            "routines-refresh",
            tr("刷新"),
            &icons::REFRESH,
            28.0,
            k,
            !s.ready || s.busy,
            refresh,
        ));
    }
    actions
}

pub(in crate::view) fn jump_to_bot(s: &mut State, bot_id: &str, thread: Option<&str>) -> bool {
    let exists = !bot_id.is_empty()
        && s.bots.iter().any(|b| {
            b["id"].as_str() == Some(bot_id) && !b["members"].is_array() && b["hidden"] != true
        });
    if !exists {
        s.error = Some(tr("找不到这个 Bot，请刷新后再试。"));
        return false;
    }
    if super::super::quota::sleeping(s, bot_id) {
        super::super::quota::open_upgrade(s);
        return false;
    }
    super::close(s);
    super::super::stage::close(s);
    s.select_bot_and_thread(bot_id, thread);
    s.selected.as_deref() == Some(bot_id)
}

pub(in crate::view) fn fix_button(
    s: &State,
    k: &Kit,
    key: String,
    bot_id: &str,
    routine: &Value,
) -> El {
    let bot = bot_id.to_owned();
    let rid = routine["id"].as_str().unwrap_or("").to_owned();
    let loading = crate::view::quick_action::repairing(s, &bot, &rid);
    let name = routine["name"].as_str().unwrap_or_default();
    let schedule = shared::schedule_summary(routine);
    let prompt = routine["prompt"].as_str().unwrap_or_default();
    let error = routine["last_error"].as_str().unwrap_or_default();
    let message = t("请帮我排查并修复定时任务「{0}」的报错。", &[name]);
    let mut lines = vec![format!("ID {rid}")];
    if !schedule.trim().is_empty() {
        lines.push(t("执行计划：{0}", &[schedule.trim()]));
    }
    if !prompt.trim().is_empty() {
        lines.push(t("任务内容：{0}", &[prompt.trim()]));
    }
    if !error.trim().is_empty() {
        lines.push(t("最近报错：{0}", &[error.trim()]));
    }
    let details = lines.join("\n");
    let disabled = !s.ready || (s.busy && !loading) || rid.is_empty();
    crate::view::quick_action::button(k, tr("让 AI 修复"), loading, disabled, move |s| {
        if !eligible_bots(s).iter().any(|b| b["id"] == bot) {
            s.error = Some(tr("找不到这个 Bot，请刷新后再试。"));
            return;
        }
        crate::view::quick_action::repair(s, &bot, &rid, &message, &details);
    })
    .key(key)
}

pub(crate) fn overlays(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    let mut layer = Vec::new();
    if let Some((rid, bot_id, name)) = s.routines.confirm_delete.clone() {
        let title = t("删除定时任务「{0}」？", &[&name]);
        let details = tr("删除后将不再按计划自动运行，无法恢复。");
        let accept_rid = rid.clone();
        let accept_bot = bot_id.clone();
        let dialog = confirm_dialog::Confirm {
            title: &title,
            body: confirm_dialog::consequence(k, details.clone()),
            confirm: &tr("删除"),
            danger: true,
            busy: s.busy,
            blocked: !s.ready,
            cancel_key: "routines-delete-cancel",
            confirm_key: "routines-delete-confirm",
        }
        .build(
            s,
            k,
            |s| {
                s.routines.confirm_delete = None;
            },
            move |s| {
                s.routines.confirm_delete = None;
                s.dispatch(Action::Routine {
                    bot_id: accept_bot.clone(),
                    change: RoutineChange::Delete(accept_rid.clone()),
                });
            },
        )
        .role("alertdialog")
        .label(title.clone());
        let width = 400.0_f32.min(view[0] - 40.0);
        let height = confirm_dialog::height(s, k, &title, &details, width);
        layer.push(
            super::stacked(s, k, dialog, height, view, |s| {
                if !s.busy {
                    s.routines.confirm_delete = None;
                }
            })
            .key("routines-delete-dialog"),
        );
        return layer;
    }
    if let Some(form) = &s.routines.form
        && !form.bot_locked
        && super::super::select_open(s, BOT_PICKER_KEY)
    {
        let _ = bot_picker(s, k, form, Some((view, &mut layer)));
    }
    layer
}

fn has_valid_id(routine: &Value) -> bool {
    routine["id"].as_str().is_some_and(|id| !id.is_empty())
}

fn counts(routines: &[&Value]) -> (u64, u64, u64, u64) {
    let count = |filter| {
        routines
            .iter()
            .filter(|r| matches_filter(r, filter))
            .count() as u64
    };
    (
        count(Filter::All),
        count(Filter::Enabled),
        count(Filter::Failing),
        count(Filter::Paused),
    )
}

fn matches_filter(routine: &Value, filter: Filter) -> bool {
    match filter {
        Filter::All => true,
        Filter::Enabled => routine["enabled"] == true,
        Filter::Failing => routine["failure_count"].as_u64().unwrap_or(0) > 0,
        Filter::Paused => routine["enabled"] != true,
    }
}

fn run_tone(status: &str) -> badge::Tone {
    match status {
        "completed" => badge::Tone::Success,
        "failed" => badge::Tone::Danger,
        "stopped" | "interrupted" => badge::Tone::Warning,
        "silent" => badge::Tone::Plain,
        _ => badge::Tone::Iris,
    }
}

pub(super) fn page(s: &State, k: &Kit) -> El {
    if let Some(form) = &s.routines.form {
        return builder_view(s, k, form);
    }

    let mut body = col().key("routines-panel").w_full().gap(10.0);
    let Some(data) = s.panel_cache.get(PATH) else {
        return body
            .child(
                text(tr("正在读取…"))
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_muted),
            )
            .child(super::small_action(
                k,
                "routines-reload",
                "重新读取",
                !s.ready || s.busy,
                refresh,
            ));
    };

    let routines: Vec<&Value> = data["routines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| has_valid_id(r))
        .collect();
    let (total, enabled_count, failing_count, paused_count) = counts(&routines);

    let filter_label = |label: &str, count: u64| {
        if count > 0 {
            format!("{} ({count})", tr(label))
        } else {
            tr(label)
        }
    };
    let iconic = super::super::island_dock::window_width(s) < 520.0;
    let strip = "routines-filters";
    let filters = tabs::choices(k, strip, "筛选定时任务")
        .child(tabs::named(
            s,
            k,
            strip,
            "routines-filter-all",
            &filter_label("全部", total),
            &icons::LIST_CHECKS,
            iconic,
            s.routines.filter == Filter::All,
            false,
            |s| s.routines.filter = Filter::All,
        ))
        .child(tabs::named(
            s,
            k,
            strip,
            "routines-filter-enabled",
            &filter_label("启用中", enabled_count),
            &icons::PLAY,
            iconic,
            s.routines.filter == Filter::Enabled,
            false,
            |s| s.routines.filter = Filter::Enabled,
        ))
        .child(tabs::named(
            s,
            k,
            strip,
            "routines-filter-failing",
            &filter_label("有报错", failing_count),
            &icons::TRIANGLE_ALERT,
            iconic,
            s.routines.filter == Filter::Failing,
            false,
            |s| s.routines.filter = Filter::Failing,
        ))
        .child(tabs::named(
            s,
            k,
            strip,
            "routines-filter-paused",
            &filter_label("已暂停", paused_count),
            &icons::PAUSE,
            iconic,
            s.routines.filter == Filter::Paused,
            false,
            |s| s.routines.filter = Filter::Paused,
        ));

    let mut summary_bar = row()
        .key("routines-summary-bar")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(filters);
    if failing_count > 0 && s.routines.filter != Filter::Failing {
        summary_bar = summary_bar.child(
            row()
                .key("routines-failing-badge")
                .role("button")
                .label(t("{0} 个有报错", &[&failing_count.to_string()]))
                .focusable(true)
                .radius(crate::theme::radius::PILL)
                .focus_halo(k, crate::theme::radius::PILL)
                .on_press(|s: &mut State| s.routines.filter = Filter::Failing)
                .child(badge::badge(
                    t("{0} 个有报错", &[&failing_count.to_string()]),
                    badge::Tone::Danger,
                    k,
                )),
        );
    }
    body = body.child(summary_bar);

    let filtered: Vec<&Value> = routines
        .into_iter()
        .filter(|r| matches_filter(r, s.routines.filter))
        .collect();

    if filtered.is_empty() {
        let empty = match s.routines.filter {
            Filter::All => "还没有定时任务",
            Filter::Enabled => "没有启用中的定时任务",
            Filter::Failing => "没有报错的定时任务",
            Filter::Paused => "没有已暂停的定时任务",
        };
        return body.child(super::super::empty_note(k, empty));
    }

    for routine in filtered {
        body = body.child(routine_card(s, k, routine));
    }
    body
}

fn routine_card(s: &State, k: &Kit, routine: &Value) -> El {
    let rid = routine["id"].as_str().unwrap_or("").to_owned();
    let bot_id = routine["bot_id"].as_str().unwrap_or("").to_owned();
    let bot_value = s.bots.iter().find(|b| b["id"].as_str() == Some(&bot_id));
    let bot_name = routine["bot_name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .or_else(|| bot_value.and_then(|b| b["name"].as_str()))
        .unwrap_or(&bot_id)
        .to_owned();
    let bot_sleeping = routine["bot_sleeping"] == true || super::super::quota::sleeping(s, &bot_id);
    let name = routine["name"].as_str().unwrap_or("").to_owned();
    let prompt = routine["prompt"].as_str().unwrap_or("").to_owned();
    let enabled = routine["enabled"] == true;
    let quiet = routine["quiet"] == true;
    let failures = routine["failure_count"].as_u64().unwrap_or(0);
    let last_error = routine["last_error"].as_str().unwrap_or("").to_owned();
    let one_off = routine["schedule"] == "@once";
    let ran_once = one_off && routine["last_run_at"].is_i64();
    let auto_paused = !ran_once && !enabled && failures >= 3;
    let watch = routine["watch"].as_str();
    let disabled = !s.ready || s.busy;

    let base_schedule = shared::schedule_summary(routine);
    let mut subtitle = base_schedule.clone();
    if enabled
        && watch.is_none()
        && !one_off
        && let Some(at) = routine["next_run_at"].as_i64()
    {
        subtitle += &t(" · 下次 {0}", &[&shared::moment(at)]);
    }

    let jump_bot_id = bot_id.clone();
    let avatar_el = match bot_value {
        Some(bot) => crate::art::avatar(s, bot, 16.0, k.dark),
        None => icon(&super::icons::BOT, 14.0)
            .color(k.c.text_muted)
            .a11y_hidden(),
    };
    let bot_pill = row()
        .key(format!("routines-bot-pill-{rid}"))
        .role("button")
        .label(t("跳到 {0}", &[&bot_name]))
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
            text(bot_name.clone())
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .truncate(),
        )
        .children(bot_sleeping.then(|| {
            text(tr("已休眠"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
        }))
        .on_press(move |s: &mut State| {
            jump_to_bot(s, &jump_bot_id, None);
        });

    let title_block = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(name.clone())
                        .font(font(k, 14.0, 500.0).lh(line(k, 19.6)))
                        .color(k.c.text_base),
                )
                .child(bot_pill),
        )
        .child(
            text(subtitle)
                .font(font(k, 12.0, 400.0).lh(line(k, 16.8)))
                .color(k.c.text_muted),
        );

    let toggle_rid = rid.clone();
    let toggle_bot = bot_id.clone();
    let control = if auto_paused {
        super::small_action(
            k,
            &format!("routines-resume-{rid}"),
            "恢复运行",
            disabled,
            move |s| {
                s.dispatch(Action::Routine {
                    bot_id: toggle_bot.clone(),
                    change: RoutineChange::Update {
                        id: toggle_rid.clone(),
                        body: json!({ "enabled": true }),
                    },
                });
            },
        )
    } else {
        crate::theme::Toggle::new(enabled)
            .label(t("启用 {0}", &[&name]))
            .hide_label()
            .disabled(disabled || ran_once)
            .on_toggle(move |s: &mut State| {
                s.dispatch(Action::Routine {
                    bot_id: toggle_bot.clone(),
                    change: RoutineChange::Update {
                        id: toggle_rid.clone(),
                        body: json!({ "enabled": !enabled }),
                    },
                });
            })
            .build(k)
            .key(format!("routines-enabled-{rid}"))
    };

    let mut card = crate::theme::card(k)
        .key(format!("routines-card-{rid}"))
        .min_w(0.0)
        .child(
            row()
                .w_full()
                .min_h(36.0)
                .px(12.0)
                .py(8.0)
                .gap(10.0)
                .center_y()
                .child(title_block)
                .child(control),
        );

    if !prompt.trim().is_empty() {
        card = card.child(
            text(prompt.trim().to_owned())
                .font(font(k, 12.0, 400.0).lh(line(k, 16.8)))
                .color(k.c.text_weak)
                .max_lines(2)
                .px(12.0)
                .pb(8.0),
        );
    }

    card = card.child(crate::theme::hairline(k));

    let quiet_rid = rid.clone();
    let quiet_bot = bot_id.clone();
    card = card.child(super::settings_row(
        "有事才说",
        crate::theme::Toggle::new(quiet)
            .label(t("{0} 有事才说", &[&name]))
            .hide_label()
            .disabled(disabled)
            .on_toggle(move |s: &mut State| {
                s.dispatch(Action::Routine {
                    bot_id: quiet_bot.clone(),
                    change: RoutineChange::Update {
                        id: quiet_rid.clone(),
                        body: json!({ "quiet": !quiet }),
                    },
                });
            })
            .build(k)
            .key(format!("routines-quiet-{rid}")),
        k,
    ));

    if failures > 0 {
        let warning = if auto_paused {
            tr("连续失败 3 次，已自动暂停")
        } else {
            t("已连续失败 {0} 次。", &[&failures.to_string()])
        };
        let retry_bot = bot_id.clone();
        let retry_rid = rid.clone();
        let retry_label = if auto_paused {
            "恢复并重试"
        } else {
            "立即重试"
        };
        card = card.child(
            row()
                .key(format!("routines-error-{rid}"))
                .w_full()
                .px(10.0)
                .pb(8.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .px(10.0)
                        .py(6.0)
                        .center_y()
                        .flex_wrap()
                        .radius(crate::theme::radius::MD)
                        .fill(crate::theme::tint(k))
                        .role("alert")
                        .child(
                            icon(&icons::CIRCLE_ALERT, 16.0)
                                .color(crate::theme::danger(k))
                                .a11y_hidden(),
                        )
                        .child(
                            text(format!("{warning} {last_error}"))
                                .font(font(k, 12.0, 400.0).lh(line(k, 16.8)))
                                .color(crate::theme::danger(k))
                                .wrap_anywhere()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(super::small_action(
                            k,
                            &format!("routines-retry-{rid}"),
                            retry_label,
                            disabled || bot_sleeping,
                            move |s| {
                                s.dispatch(Action::Routine {
                                    bot_id: retry_bot.clone(),
                                    change: RoutineChange::Retry(retry_rid.clone()),
                                });
                            },
                        ))
                        .child(fix_button(
                            s,
                            k,
                            format!("routines-ai-fix-{rid}"),
                            &bot_id,
                            routine,
                        )),
                ),
        );
    }

    let is_team_bot = bot_value.is_some_and(|b| b["team"].is_object())
        || (bot_value.is_none() && s.team().is_some());
    let expanded = s.routines.runs.contains(&rid);
    let runs_rid = rid.clone();
    let runs_cache = runs_path(&rid);
    let runs_req = runs_request_path(&rid, &bot_id, is_team_bot);
    card = card.child(
        row().mx(10.0).mb(8.0).child(
            super::super::quiet_disclosure(
                k,
                format!("routines-runs-{rid}"),
                tr("运行记录"),
                expanded,
            )
            .on_press(move |s: &mut State| {
                if s.routines.runs.remove(&runs_rid) {
                    s.routines.runs_errors.remove(&runs_cache);
                    return;
                }
                s.routines.runs.insert(runs_rid.clone());
                s.routines.runs_errors.remove(&runs_cache);
                s.dispatch(Action::ReadPanel(runs_req.clone()));
            }),
        ),
    );

    if expanded {
        let mut runs_body = col().w_full().gap(6.0);
        let history_path = runs_path(&rid);
        if let Some(err) = s.routines.runs_errors.get(&history_path) {
            let retry_cache = history_path.clone();
            let retry_req = runs_request_path(&rid, &bot_id, is_team_bot);
            runs_body = runs_body
                .child(
                    text(err.clone())
                        .font(font(k, 12.0, 400.0).lh(line(k, 16.8)))
                        .color(crate::theme::danger(k))
                        .wrap_anywhere(),
                )
                .child(super::small_action(
                    k,
                    &format!("routines-runs-retry-{rid}"),
                    "重试",
                    !s.ready || s.busy,
                    move |s| {
                        s.routines.runs_errors.remove(&retry_cache);
                        s.dispatch(Action::ReadPanel(retry_req.clone()));
                    },
                ));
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
                let status_text = shared::run_status(raw_status);
                let reply = run["reply"].as_str();
                let run_error = run["error"].as_str().filter(|e| !e.is_empty());
                let duration = run["duration_ms"].as_i64().map(shared::format_duration);
                let jump_bot = bot_id.clone();
                let jump_thread = run["thread"]
                    .as_str()
                    .filter(|thread| !thread.is_empty())
                    .map(str::to_owned);
                let time_label = run["at"].as_i64().map(|at| match &duration {
                    Some(dur) => format!("{} · {dur}", shared::moment(at)),
                    None => shared::moment(at),
                });
                let retry_failed = (raw_status == "failed").then(|| {
                    let retry_bot = bot_id.clone();
                    let retry_rid = rid.clone();
                    let retry_off = disabled || bot_sleeping;
                    let link = super::super::text_link(
                        k,
                        &format!("routines-run-retry-{rid}-{index}"),
                        &tr("重试"),
                        move |s| {
                            if disabled || bot_sleeping {
                                return;
                            }
                            s.dispatch(Action::Routine {
                                bot_id: retry_bot.clone(),
                                change: RoutineChange::Retry(retry_rid.clone()),
                            });
                        },
                    );
                    if retry_off {
                        link.disabled(true).opacity(0.45)
                    } else {
                        link
                    }
                });
                let header_row = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(badge::badge(status_text, run_tone(raw_status), k))
                    .children(time_label.map(|label| {
                        text(label)
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .grow(1.0)
                            .min_w(0.0)
                    }))
                    .children(retry_failed)
                    .child(super::super::text_link(
                        k,
                        &format!("routines-run-jump-{rid}-{index}"),
                        &tr("跳到对话"),
                        move |s| {
                            jump_to_bot(s, &jump_bot, jump_thread.as_deref());
                        },
                    ));
                let record = col()
                    .key(format!("routines-run-{rid}-{index}"))
                    .w_full()
                    .gap(3.0)
                    .child(header_row)
                    .children(run_error.map(|err| {
                        text(err.to_owned())
                            .font(font(k, 12.0, 400.0).lh(line(k, 16.8)))
                            .color(crate::theme::danger(k))
                            .wrap_anywhere()
                    }))
                    .children(reply.map(|text_body| copy(text_body, k)));
                runs_body = runs_body.child(record);
            }
        } else {
            runs_body = runs_body.child(
                text(tr("正在读取…"))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted),
            );
        }
        card = card.child(
            row()
                .w_full()
                .pl(22.0)
                .pr(10.0)
                .mb(8.0)
                .child(rune::el().w(1.0).h_full().fill(crate::theme::separator(k)))
                .child(runs_body.pl(10.0).py(2.0).grow(1.0).min_w(0.0)),
        );
    }

    let run_rid = rid.clone();
    let run_bot = bot_id.clone();
    let run_disabled = disabled || auto_paused || ran_once || bot_sleeping;
    let run_now = super::super::text_link(
        k,
        &format!("routines-run-{rid}"),
        &tr("立即运行"),
        move |s| {
            if run_disabled {
                return;
            }
            s.dispatch(Action::Routine {
                bot_id: run_bot.clone(),
                change: RoutineChange::Run(run_rid.clone()),
            });
        },
    );

    let edit_snapshot = routine.clone();
    let edit_link = super::super::text_link(
        k,
        &format!("routines-edit-{rid}"),
        &tr("编辑"),
        move |s| {
            if !s.ready || s.busy {
                return;
            }
            open_edit(s, &edit_snapshot);
        },
    );

    let del_rid = rid.clone();
    let del_bot = bot_id.clone();
    let del_name = name.clone();
    let delete_link = super::super::tinted_link(
        k,
        &format!("routines-delete-{rid}"),
        &tr("删除"),
        crate::theme::danger(k),
        move |s| {
            if !s.ready || s.busy {
                return;
            }
            s.routines.confirm_delete = Some((del_rid.clone(), del_bot.clone(), del_name.clone()));
        },
    );

    let dim = |link: El, off: bool| {
        if off {
            link.disabled(true).opacity(0.45)
        } else {
            link
        }
    };

    card.child(crate::theme::hairline(k)).child(
        row()
            .w_full()
            .min_h(32.0)
            .pl(10.0)
            .pr(6.0)
            .py(2.0)
            .gap(4.0)
            .center_y()
            .justify_end()
            .fill(crate::theme::well_fill(k))
            .child(dim(run_now, run_disabled))
            .child(dim(edit_link, disabled))
            .child(dim(delete_link, disabled)),
    )
}

fn bot_picker_choices(s: &State) -> Vec<(String, String)> {
    let bots = eligible_bots(s);
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    for bot in &bots {
        if let Some(id) = bot["id"].as_str() {
            let name = bot["name"].as_str().unwrap_or(id);
            *name_counts.entry(name).or_insert(0) += 1;
        }
    }
    let mut choices: Vec<(String, String)> = Vec::with_capacity(bots.len());
    for bot in bots {
        let Some(id) = bot["id"].as_str() else {
            continue;
        };
        let name = bot["name"].as_str().unwrap_or(id);
        let base = if name_counts.get(name).copied().unwrap_or(0) > 1 {
            format!("{name} · {id}")
        } else {
            name.to_owned()
        };
        let mut label = base.clone();
        let mut n = 1usize;
        while choices.iter().any(|(_, existing)| existing == &label) {
            n += 1;
            label = format!("{base} ({n})");
        }
        choices.push((id.to_owned(), label));
    }
    choices
}

fn bot_picker(
    s: &State,
    k: &Kit,
    form: &RoutineForm,
    layer: Option<([f32; 2], &mut Vec<El>)>,
) -> El {
    let choices = bot_picker_choices(s);
    if choices.is_empty() {
        return text(tr("没有可用的 Bot"))
            .font(font(k, 13.0, 400.0))
            .color(k.c.text_muted);
    }
    let labels: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
    let selected = choices.iter().position(|(id, _)| id == &form.bot_id);
    let shown = selected
        .map(|index| labels[index].clone())
        .unwrap_or_else(|| tr("请选择一个 Bot"));
    let open = super::super::select_open(s, BOT_PICKER_KEY);
    let disabled = !s.ready || s.busy;
    if let Some((view, layer)) = layer {
        if open && !disabled {
            let max_width = (view[0] - 16.0).max(160.0);
            let min_width = rune::memo::layout("routines-form-bot-trigger")
                .map_or(280.0, |[_, _, w, _]| w)
                .min(max_width);
            layer.extend(super::super::select_menu(
                s,
                k,
                BOT_PICKER_KEY,
                &tr("所属 Bot"),
                &labels,
                selected,
                min_width,
                move |s, index, _| {
                    let picked_id = choices.get(index).map(|(id, _)| id.clone());
                    let picked_market = picked_id.as_deref().is_some_and(|id| is_market_bot(s, id));
                    if let Some(form) = s.routines.form.as_mut()
                        && let Some(id) = picked_id
                    {
                        form.bot_id = id;
                        if picked_market && form.mode == ScheduleMode::Watch {
                            form.mode = ScheduleMode::Daily;
                        }
                    }
                },
            ));
        }
        return el();
    }
    super::super::select_field(
        k,
        "routines-form-bot-trigger",
        &tr("所属 Bot"),
        &shown,
        open,
        disabled,
        |s| super::super::toggle_select(s, BOT_PICKER_KEY),
    )
}

fn builder_view(s: &State, k: &Kit, form: &RoutineForm) -> El {
    let locked = !s.ready || s.busy;
    let editing = form.editing_id.is_some();
    let heading_text = if editing {
        tr("编辑定时任务")
    } else {
        tr("新建定时任务")
    };

    let field_label = |label: &str| {
        text(tr(label))
            .font(font(k, 12.0, 500.0))
            .color(k.c.text_weak)
    };

    let bot_section = if form.bot_locked {
        let bot = s
            .bots
            .iter()
            .find(|b| b["id"].as_str() == Some(&form.bot_id));
        let bot_name = bot
            .and_then(|b| b["name"].as_str())
            .unwrap_or(&form.bot_id)
            .to_owned();
        let avatar_el = match bot {
            Some(b) => crate::art::avatar(s, b, 20.0, k.dark),
            None => icon(&super::icons::BOT, 16.0)
                .color(k.c.text_muted)
                .a11y_hidden(),
        };
        col()
            .w_full()
            .gap(4.0)
            .child(field_label("所属 Bot"))
            .child(
                row()
                    .key("routines-form-bot-locked")
                    .w_full()
                    .min_h(32.0)
                    .px(10.0)
                    .gap(8.0)
                    .center_y()
                    .radius(crate::theme::radius::MD)
                    .fill(crate::theme::tint(k))
                    .child(avatar_el)
                    .child(
                        text(bot_name)
                            .font(font(k, 13.0, 500.0))
                            .color(k.c.text_base),
                    ),
            )
    } else {
        col()
            .w_full()
            .gap(4.0)
            .child(field_label("所属 Bot"))
            .child(bot_picker(s, k, form, None))
    };

    let name_field = col()
        .w_full()
        .gap(4.0)
        .child(field_label("任务名称"))
        .child(
            crate::theme::well(
                k,
                TextInput::new(&form.name)
                    .label(tr("任务名称"))
                    .placeholder(tr("例如：每日简报"))
                    .width(None)
                    .height(32.0)
                    .disabled(locked)
                    .on_edit(|s: &mut State| {
                        &mut s
                            .routines
                            .form
                            .get_or_insert_with(|| RoutineForm::new(String::new(), false))
                            .name
                    })
                    .plain()
                    .build(k),
                form.name.focused,
            )
            .key("routines-form-name"),
        );

    let market_bot = is_market_bot(s, &form.bot_id);
    let mut mode_strip = tabs::choices(k, "routines-mode-tabs", "执行计划")
        .child(mode_tab(
            k,
            "daily",
            "每天",
            ScheduleMode::Daily,
            form.mode,
            locked,
        ))
        .child(mode_tab(
            k,
            "workdays",
            "工作日",
            ScheduleMode::Workdays,
            form.mode,
            locked,
        ))
        .child(mode_tab(
            k,
            "weekly",
            "每周",
            ScheduleMode::Weekly,
            form.mode,
            locked,
        ))
        .child(mode_tab(
            k,
            "hourly",
            "每小时",
            ScheduleMode::Hourly,
            form.mode,
            locked,
        ))
        .child(mode_tab(
            k,
            "once",
            "一次性",
            ScheduleMode::Once,
            form.mode,
            locked,
        ));
    if !market_bot {
        mode_strip = mode_strip.child(mode_tab(
            k,
            "watch",
            "资料变更",
            ScheduleMode::Watch,
            form.mode,
            locked,
        ));
    }
    mode_strip = mode_strip.child(mode_tab(
        k,
        "custom",
        "自定义",
        ScheduleMode::Custom,
        form.mode,
        locked,
    ));
    let mode_strip = row()
        .w_full()
        .child(mode_strip.shrink().min_w(0.0).scroll_x());

    let time_input = || {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(field_label("时间 (HH:MM)"))
            .child(
                crate::theme::well(
                    k,
                    TextInput::new(&form.time)
                        .label(tr("时间"))
                        .placeholder("09:00")
                        .width(None)
                        .height(32.0)
                        .disabled(locked)
                        .on_edit(|s: &mut State| {
                            &mut s
                                .routines
                                .form
                                .get_or_insert_with(|| RoutineForm::new(String::new(), false))
                                .time
                        })
                        .plain()
                        .build(k),
                    form.time.focused,
                )
                .key("routines-form-time"),
            )
    };

    let schedule_inputs = match form.mode {
        ScheduleMode::Daily | ScheduleMode::Workdays => time_input(),
        ScheduleMode::Weekly => {
            const DAYS: [(u8, &str); 7] = [
                (1, "周一"),
                (2, "周二"),
                (3, "周三"),
                (4, "周四"),
                (5, "周五"),
                (6, "周六"),
                (0, "周日"),
            ];
            let mut weekdays = tabs::choices(k, "routines-weekdays", "星期");
            for (day, label) in DAYS {
                weekdays = weekdays.child(tabs::choice(
                    k,
                    &format!("routines-weekday-{day}"),
                    &tr(label),
                    form.weekday % 7 == day,
                    locked,
                    move |s| {
                        if let Some(form) = s.routines.form.as_mut() {
                            form.weekday = day;
                        }
                    },
                ));
            }
            let weekdays = row()
                .w_full()
                .child(weekdays.shrink().min_w(0.0).scroll_x());
            col().w_full().gap(8.0).child(weekdays).child(time_input())
        }
        ScheduleMode::Hourly => text(tr("每小时整点运行（0 * * * *）"))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted),
        ScheduleMode::Once => {
            let date_input = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(field_label("日期 (YYYY-MM-DD)"))
                .child(
                    crate::theme::well(
                        k,
                        TextInput::new(&form.date)
                            .label(tr("日期"))
                            .placeholder("2026-12-08")
                            .width(None)
                            .height(32.0)
                            .disabled(locked)
                            .on_edit(|s: &mut State| {
                                &mut s
                                    .routines
                                    .form
                                    .get_or_insert_with(|| RoutineForm::new(String::new(), false))
                                    .date
                            })
                            .plain()
                            .build(k),
                        form.date.focused,
                    )
                    .key("routines-form-date"),
                );
            row()
                .w_full()
                .gap(10.0)
                .child(date_input)
                .child(time_input())
        }
        ScheduleMode::Watch => col()
            .w_full()
            .gap(4.0)
            .child(field_label("监听路径"))
            .child(
                crate::theme::well(
                    k,
                    TextInput::new(&form.watch_path)
                        .label(tr("监听路径"))
                        .placeholder("mine/...")
                        .width(None)
                        .height(32.0)
                        .disabled(locked)
                        .on_edit(|s: &mut State| {
                            &mut s
                                .routines
                                .form
                                .get_or_insert_with(|| RoutineForm::new(String::new(), false))
                                .watch_path
                        })
                        .plain()
                        .build(k),
                    form.watch_path.focused,
                )
                .key("routines-form-watch"),
            ),
        ScheduleMode::Custom => col()
            .w_full()
            .gap(4.0)
            .child(field_label("Cron 表达式（5 段）"))
            .child(
                crate::theme::well(
                    k,
                    TextInput::new(&form.custom_cron)
                        .label(tr("Cron 表达式"))
                        .placeholder("0 9 * * 1-5")
                        .width(None)
                        .height(32.0)
                        .disabled(locked)
                        .on_edit(|s: &mut State| {
                            &mut s
                                .routines
                                .form
                                .get_or_insert_with(|| RoutineForm::new(String::new(), false))
                                .custom_cron
                        })
                        .plain()
                        .build(k),
                    form.custom_cron.focused,
                )
                .key("routines-form-cron"),
            ),
    };

    let preview_result = if form.mode == ScheduleMode::Watch && market_bot {
        Err(t_server("从市场获取的 Bot 不能盯资料空间"))
    } else {
        form.preview()
    };
    let preview_error = preview_result.as_ref().err().cloned();
    let preview_el = match preview_result {
        Ok(summary) => row()
            .key("routines-schedule-preview")
            .w_full()
            .gap(6.0)
            .px(10.0)
            .py(6.0)
            .center_y()
            .radius(crate::theme::radius::MD)
            .fill(crate::theme::tint(k))
            .child(
                icon(&icons::CLOCK, 14.0)
                    .color(k.c.text_accent)
                    .a11y_hidden(),
            )
            .child(
                text(t("预览：{0}", &[&summary]))
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0),
            ),
        Err(reason) => row()
            .key("routines-schedule-preview")
            .w_full()
            .gap(6.0)
            .px(10.0)
            .py(6.0)
            .center_y()
            .radius(crate::theme::radius::MD)
            .fill(crate::theme::tint(k))
            .child(
                icon(&icons::CIRCLE_ALERT, 14.0)
                    .color(crate::theme::danger(k))
                    .a11y_hidden(),
            )
            .child(
                text(reason)
                    .font(font(k, 12.0, 400.0))
                    .color(crate::theme::danger(k))
                    .grow(1.0)
                    .min_w(0.0),
            ),
    };

    let prompt_field = col()
        .w_full()
        .gap(4.0)
        .child(field_label("任务内容"))
        .child(
            TextArea::new(&form.prompt)
                .label(tr("任务内容"))
                .placeholder(tr("告诉 Bot 每次触发时要做什么"))
                .width(None)
                .auto_grow(3, 6)
                .disabled(locked)
                .on_edit(|s: &mut State| {
                    &mut s
                        .routines
                        .form
                        .get_or_insert_with(|| RoutineForm::new(String::new(), false))
                        .prompt
                })
                .on_key(|s: &mut State, event, _| {
                    if event.key != rune::Key::Enter || event.mods.cmd || event.mods.ctrl {
                        return false;
                    }
                    if let Some(form) = s.routines.form.as_mut() {
                        form.prompt.insert("\n");
                    }
                    true
                })
                .build(k)
                .w_full()
                .key("routines-form-prompt"),
        );

    let quiet_row = col()
        .w_full()
        .gap(4.0)
        .child(super::list(
            k,
            vec![super::settings_row(
                "有事才说",
                crate::theme::Toggle::new(form.quiet)
                    .label(tr("有事才说"))
                    .hide_label()
                    .disabled(locked)
                    .on_toggle(|s: &mut State| {
                        if let Some(form) = s.routines.form.as_mut() {
                            form.quiet = !form.quiet;
                        }
                    })
                    .build(k)
                    .key("routines-form-quiet"),
                k,
            )],
        ))
        .child(
            text(tr(
                "开启后，仅在有新发现或需要处理时发消息，无事时静默记录。",
            ))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .px(4.0)
            .wrap_anywhere(),
        );

    let validation_error = build_body_for(s, form).err();
    let can_submit = !locked && validation_error.is_none();
    let footer_hint =
        validation_error.filter(|hint| preview_error.as_deref() != Some(hint.as_str()));
    let buttons = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .justify_end()
        .flex_wrap()
        .child(super::ghost_action(
            k,
            "routines-form-cancel",
            "取消",
            s.busy,
            close_form,
        ))
        .child(super::primary(
            k,
            "routines-form-submit",
            if editing { "保存" } else { "创建" },
            !can_submit,
            |s| {
                let Some(form) = s.routines.form.as_ref() else {
                    return;
                };
                match build_body_for(s, form) {
                    Ok(body) => {
                        let bot_id = form.bot_id.clone();
                        let change = match &form.editing_id {
                            Some(id) => RoutineChange::Update {
                                id: id.clone(),
                                body,
                            },
                            None => RoutineChange::Create(body),
                        };
                        s.dispatch(Action::Routine { bot_id, change });
                    }
                    Err(error) => s.error = Some(error),
                }
            },
        ));
    let footer = col()
        .w_full()
        .gap(6.0)
        .children(footer_hint.map(|hint| {
            text(hint)
                .key("routines-form-validation-hint")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .w_full()
                .wrap_anywhere()
        }))
        .child(buttons);

    col()
        .key("routines-builder")
        .w_full()
        .gap(12.0)
        .child(
            text(heading_text)
                .font(font(k, 15.0, 600.0))
                .color(k.c.text_base),
        )
        .child(
            super::card(k)
                .child(bot_section)
                .child(name_field)
                .child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(field_label("执行计划"))
                        .child(mode_strip)
                        .child(schedule_inputs)
                        .child(preview_el),
                )
                .child(prompt_field)
                .child(quiet_row),
        )
        .child(footer)
}

fn mode_tab(
    k: &Kit,
    slug: &str,
    label: &str,
    mode: ScheduleMode,
    current: ScheduleMode,
    disabled: bool,
) -> El {
    tabs::choice(
        k,
        &format!("routines-mode-{slug}"),
        &tr(label),
        current == mode,
        disabled,
        move |s| {
            if let Some(form) = s.routines.form.as_mut() {
                form.mode = mode;
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    fn render(s: &State, _: &mut Cx<State>) -> El {
        let k = crate::theme::for_state(s);
        let mut root = rune::el().w_full().h_full();
        if s.panel.is_some() {
            root = root.child(crate::view::panels::panel(s, &k, 840.0).w_full().h_full());
        }
        for layer in crate::view::panels::overlays(s, &k, [840.0, 680.0]) {
            root = root.child(layer);
        }
        root
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn sample_state() -> State {
        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some(PAGE.into()),
            bots: vec![
                json!({"id": "bot-a", "name": "小助", "avatar_emoji": "🤖"}),
                json!({"id": "bot-b", "name": "文案", "avatar_emoji": "✍️"}),
                json!({"id": "room-1", "name": "群聊", "members": ["bot-a", "bot-b"]}),
                json!({"id": "cat", "name": "小猫", "special": "cat"}),
            ],
            ..State::default()
        };
        s.panel_cache.insert(
            PATH.into(),
            json!({
                "routines": [
                    {
                        "id": "r-daily",
                        "bot_id": "bot-a",
                        "bot_name": "小助",
                        "bot_sleeping": false,
                        "name": "早报整理",
                        "schedule": "0 9 * * *",
                        "prompt": "汇总今早的要闻",
                        "enabled": true,
                        "quiet": false,
                        "failure_count": 0,
                        "last_error": null,
                        "watch": null,
                        "next_run_at": 1789000000,
                        "last_run_at": null
                    },
                    {
                        "id": "r-fail",
                        "bot_id": "bot-b",
                        "bot_name": "文案",
                        "bot_sleeping": false,
                        "name": "周报同步",
                        "schedule": "30 18 * * 5",
                        "prompt": "同步本周进度到周报",
                        "enabled": false,
                        "quiet": true,
                        "failure_count": 3,
                        "last_error": "permission denied",
                        "watch": null,
                        "next_run_at": null,
                        "last_run_at": 1788900000
                    },
                    {
                        "id": "r-watch",
                        "bot_id": "bot-a",
                        "bot_name": "小助",
                        "bot_sleeping": false,
                        "name": "合同归档",
                        "schedule": "",
                        "prompt": "检查新增合同文件",
                        "enabled": true,
                        "quiet": false,
                        "failure_count": 0,
                        "last_error": null,
                        "watch": "files/contracts",
                        "next_run_at": null,
                        "last_run_at": null
                    }
                ],
                "summary": {
                    "total": 3,
                    "enabled": 2,
                    "failing": 1,
                    "paused": 1
                }
            }),
        );
        s
    }

    #[test]
    fn schedule_builder_generates_exact_specs_for_all_presets() {
        let mut form = RoutineForm::new("bot-a".into(), false);
        form.name = TextEdit::new("每日检查");
        form.prompt = TextEdit::new("检查收件箱");

        form.mode = ScheduleMode::Daily;
        form.time = TextEdit::new("09:00");
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::Cron("0 9 * * *".into())
        );
        assert_eq!(form.build_body().unwrap()["schedule"], "0 9 * * *");

        form.mode = ScheduleMode::Workdays;
        form.time = TextEdit::new("08:30");
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::Cron("30 8 * * 1-5".into())
        );
        assert_eq!(form.build_body().unwrap()["schedule"], "30 8 * * 1-5");

        form.mode = ScheduleMode::Weekly;
        form.weekday = 5;
        form.time = TextEdit::new("17:45");
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::Cron("45 17 * * 5".into())
        );
        form.weekday = 0;
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::Cron("45 17 * * 0".into())
        );

        form.mode = ScheduleMode::Hourly;
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::Cron("0 * * * *".into())
        );
        assert_eq!(form.preview().unwrap(), tr("每小时"));

        form.mode = ScheduleMode::Once;
        form.date = TextEdit::new("2026-12-20");
        form.time = TextEdit::new("14:05");
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::At("2026-12-20 14:05".into())
        );
        let once_body = form.build_body().unwrap();
        assert_eq!(once_body["at"], "2026-12-20 14:05");
        assert!(once_body.get("schedule").is_none() && once_body.get("watch").is_none());

        form.mode = ScheduleMode::Watch;
        form.watch_path = TextEdit::new("mine/notes");
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::Watch("mine/notes".into())
        );
        for bad in [
            "files/reports",
            "files",
            "invalid/path",
            "mine/../secret",
            "mine/./notes",
            "mine\\notes",
            "mine/bots",
            "mine/bots/alpha",
        ] {
            form.watch_path = TextEdit::new(bad);
            assert!(form.build_schedule().is_err(), "expected err for {bad}");
        }

        form.mode = ScheduleMode::Custom;
        form.custom_cron = TextEdit::new("*/15 * * * *");
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::Cron("*/15 * * * *".into())
        );
        for bad in [
            "bad cron",
            "a b c d e",
            "99 9 * * *",
            "*/0 * * * *",
            "5-2 * * * *",
        ] {
            form.custom_cron = TextEdit::new(bad);
            assert!(form.build_schedule().is_err(), "expected err for {bad}");
        }
    }

    #[test]
    fn automation_center_filters_toggles_runs_and_deletes_routines() {
        let mut rt = Runtime::new(
            sample_state(),
            render,
            (760.0, 1200.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("routines-card-r-daily").is_some());
        assert!(rt.find("routines-card-r-fail").is_some());
        assert!(rt.find("routines-card-r-watch").is_some());
        assert!(rt.find("routines-failing-badge").is_some());

        tap(&mut rt, "routines-filter-enabled");
        assert!(rt.find("routines-card-r-daily").is_some());
        assert!(rt.find("routines-card-r-watch").is_some());
        assert!(rt.find("routines-card-r-fail").is_none());

        tap(&mut rt, "routines-filter-failing");
        assert!(rt.find("routines-card-r-fail").is_some());
        assert!(rt.find("routines-card-r-daily").is_none());

        tap(&mut rt, "routines-filter-paused");
        assert!(rt.find("routines-card-r-fail").is_some());
        assert!(rt.find("routines-card-r-daily").is_none());

        tap(&mut rt, "routines-filter-all");
        assert!(rt.find("routines-card-r-daily").is_some());

        // Toggle enabled
        rt.state.actions.clear();
        tap(&mut rt, "routines-enabled-r-daily");
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::Routine {
                bot_id,
                change: RoutineChange::Update { id, body }
            } if bot_id == "bot-a" && id == "r-daily" && body["enabled"] == false
        )));

        // Run now
        rt.state.actions.clear();
        tap(&mut rt, "routines-run-r-daily");
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::Routine {
                bot_id,
                change: RoutineChange::Run(id)
            } if bot_id == "bot-a" && id == "r-daily"
        )));

        // Delete requires confirmation
        rt.state.actions.clear();
        tap(&mut rt, "routines-delete-r-daily");
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("routines-delete-confirm").is_some());
        tap(&mut rt, "routines-delete-confirm");
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::Routine {
                bot_id,
                change: RoutineChange::Delete(id)
            } if bot_id == "bot-a" && id == "r-daily"
        )));
    }

    #[test]
    fn automation_center_ai_fix_and_run_history_jump_handoff_to_bot() {
        let mut s = sample_state();
        s.panel_cache.insert(
            runs_path("r-daily"),
            json!({
                "runs": [
                    {
                        "status": "completed",
                        "at": 1789000000,
                        "reply": "早报已完成整理",
                        "task_id": "t-1",
                        "thread": "thread-morning"
                    }
                ]
            }),
        );
        let mut rt = Runtime::new(s, render, (760.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);

        // Expand run history and jump to thread
        tap(&mut rt, "routines-runs-r-daily");
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::ReadPanel(path) if path == &runs_path("r-daily")
        )));
        assert!(rt.find("routines-run-jump-r-daily-0").is_some());
        tap(&mut rt, "routines-run-jump-r-daily-0");
        assert_eq!(rt.state.panel, None);
        assert_eq!(rt.state.selected.as_deref(), Some("bot-a"));
        assert_eq!(rt.state.thread.as_deref(), Some("thread-morning"));

        rt.update(|s, _| s.panel = Some(PAGE.into()));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|s, _| {
            s.actions.clear();
            s.composer = TextEdit::new("未发的消息");
        });
        tap(&mut rt, "routines-ai-fix-r-fail");
        assert_eq!(rt.state.panel.as_deref(), Some(PAGE));
        assert_eq!(rt.state.selected.as_deref(), Some("bot-a"));
        assert_eq!(rt.state.composer.text, "未发的消息");
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Send {bot, sent, snapshot, ..}
            if bot == "bot-b" && sent.contains("周报同步") && !sent.contains("permission denied")
                && !sent.contains("未发的消息") && snapshot.references.reply.as_ref().is_some_and(|r|
                    r.text.contains("r-fail") && r.text.contains("permission denied") && r.text.contains("同步本周进度到周报"))))
        );
        // Reopen and edit an existing routine
        rt.update(|s, _| s.panel = Some(PAGE.into()));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        tap(&mut rt, "routines-edit-r-daily");
        assert!(rt.find("routines-builder").is_some());
        assert!(rt.find("routines-form-bot-locked").is_some());
        rt.update(|s, _| {
            if let Some(form) = s.routines.form.as_mut() {
                form.name = TextEdit::new("早报整理 v2");
                form.time = TextEdit::new("08:15");
            }
            s.actions.clear();
        });
        rt.frame(0.0);
        tap(&mut rt, "routines-form-submit");
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::Routine {
                bot_id,
                change: RoutineChange::Update { id, body }
            } if bot_id == "bot-a"
                && id == "r-daily"
                && body["name"] == "早报整理 v2"
                && body["schedule"] == "15 8 * * *"
        )));
    }

    #[test]
    fn eligible_bots_excludes_rooms_and_special_bots_and_builder_submits_create() {
        let s = sample_state();
        let ids: Vec<&str> = eligible_bots(&s)
            .into_iter()
            .filter_map(|b| b["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["bot-a", "bot-b"]);

        let mut rt = Runtime::new(s, render, (760.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        tap(&mut rt, "routines-new");
        assert!(rt.find("routines-builder").is_some());
        if let Some(form) = rt.state.routines.form.as_mut() {
            form.name = TextEdit::new("晚间提醒");
            form.prompt = TextEdit::new("总结今天完成的任务");
            form.time = TextEdit::new("20:00");
        }
        rt.frame(0.0);
        tap(&mut rt, "routines-mode-workdays");
        rt.state.actions.clear();
        tap(&mut rt, "routines-form-submit");
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::Routine {
                bot_id,
                change: RoutineChange::Create(body)
            } if bot_id == "bot-a"
                && body["name"] == "晚间提醒"
                && body["schedule"] == "0 20 * * 1-5"
                && body["prompt"] == "总结今天完成的任务"
        )));
    }

    #[test]
    fn filter_counts_align_with_displayed_cards_and_skip_empty_ids() {
        let mut s = sample_state();
        s.panel_cache.insert(
            PATH.into(),
            json!({
                "routines": [
                    {
                        "id": "r-enabled",
                        "bot_id": "bot-a",
                        "name": "启用任务",
                        "schedule": "0 9 * * *",
                        "prompt": "ok",
                        "enabled": true,
                        "quiet": false,
                        "failure_count": 0
                    },
                    {
                        "id": "r-auto-paused",
                        "bot_id": "bot-a",
                        "name": "自动暂停任务",
                        "schedule": "0 10 * * *",
                        "prompt": "ok",
                        "enabled": false,
                        "quiet": false,
                        "failure_count": 3,
                        "last_error": "boom"
                    },
                    {
                        "id": "r-manual-off",
                        "bot_id": "bot-b",
                        "name": "手动关闭任务",
                        "schedule": "0 11 * * *",
                        "prompt": "ok",
                        "enabled": false,
                        "quiet": false,
                        "failure_count": 0
                    },
                    {
                        "id": "",
                        "bot_id": "bot-a",
                        "name": "异常空 ID",
                        "schedule": "0 12 * * *",
                        "prompt": "bad",
                        "enabled": false,
                        "quiet": false,
                        "failure_count": 0
                    }
                ],
                "summary": {
                    "total": 4,
                    "enabled": 1,
                    "failing": 1,
                    "paused": 1
                }
            }),
        );
        let mut rt = Runtime::new(s, render, (760.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);

        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            texts.iter().any(|t| t == &format!("{} (2)", tr("已暂停"))),
            "paused tab count should match displayed disabled cards: {texts:?}"
        );
        assert!(rt.find("routines-card-").is_none());

        tap(&mut rt, "routines-filter-paused");
        assert!(rt.find("routines-card-r-auto-paused").is_some());
        assert!(rt.find("routines-card-r-manual-off").is_some());
        assert!(rt.find("routines-card-r-enabled").is_none());
    }

    #[test]
    fn jump_to_bot_validates_target_preserves_sleeping_thread_and_closes_stage() {
        let mut s = sample_state();
        s.bots
            .push(json!({"id": "bot-hidden", "name": "隐藏", "hidden": true}));
        s.bots.push(json!({"id": "bot-sleep", "name": "休眠"}));
        s.boot["entitlements"] = json!({"sleeping_bots": ["bot-sleep"]});
        s.selected = Some("bot-b".into());
        s.thread_of.insert("bot-sleep".into(), "kept-thread".into());
        s.stage.open = Some(crate::view::stage::COMPANY);

        // Missing, room, and hidden bots fail safely without changing selection or closing panel.
        for bad in ["", "deleted-bot", "room-1", "bot-hidden"] {
            s.error = None;
            assert!(!jump_to_bot(&mut s, bad, Some("t-x")));
            assert!(s.error.is_some());
            assert_eq!(s.selected.as_deref(), Some("bot-b"));
            assert_eq!(s.panel.as_deref(), Some(PAGE));
        }

        // Legacy sleeping_bots does not block jumping to a personal bot.
        assert!(jump_to_bot(&mut s, "bot-sleep", Some("t-overwrite")));
        assert_eq!(s.selected.as_deref(), Some("bot-sleep"));
        assert_eq!(s.thread.as_deref(), Some("t-overwrite"));

        // Valid bot closes both panel and stage and selects target thread.
        s.panel = Some(PAGE.into());
        s.stage.open = Some(crate::view::stage::COMPANY);
        assert!(jump_to_bot(&mut s, "bot-a", Some("thread-1")));
        assert_eq!(s.panel, None);
        assert_eq!(s.stage.open, None);
        assert_eq!(s.selected.as_deref(), Some("bot-a"));
        assert_eq!(s.thread.as_deref(), Some("thread-1"));
    }

    #[test]
    fn market_bot_and_bot_picker_guards() {
        let mut s = sample_state();
        s.bots = vec![
            json!({"id": "dup-1", "name": "助手"}),
            json!({"id": "dup-2", "name": "助手"}),
            json!({"id": "mkt-ok", "name": "市场助手", "market": {"paused": false}}),
            json!({"id": "mkt-pau", "name": "暂停助手", "market": {"paused": true}}),
        ];

        let ids: Vec<&str> = eligible_bots(&s)
            .into_iter()
            .filter_map(|b| b["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["dup-1", "dup-2", "mkt-ok"]);

        // Duplicate display names are disambiguated so every bot is selectable.
        let choices = bot_picker_choices(&s);
        assert_eq!(choices[0].0, "dup-1");
        assert_eq!(choices[1].0, "dup-2");
        assert_ne!(choices[0].1, choices[1].1);

        // Market bot cannot submit Watch and hides the Watch mode tab.
        let mut form = RoutineForm::new("mkt-ok".into(), false);
        form.name = TextEdit::new("盯文件");
        form.prompt = TextEdit::new("检查");
        form.mode = ScheduleMode::Watch;
        form.watch_path = TextEdit::new("mine/notes");
        assert!(build_body_for(&s, &form).is_err());

        s.routines.form = Some(form);
        let mut rt = Runtime::new(s, render, (760.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("routines-mode-watch").is_none());

        // Stale form.bot_id shows placeholder prompt and blocks submit.
        rt.update(|s, _| {
            if let Some(form) = s.routines.form.as_mut() {
                form.bot_id = "stale-bot".into();
                form.mode = ScheduleMode::Daily;
            }
        });
        rt.frame(0.0);
        assert!(build_body_for(&rt.state, rt.state.routines.form.as_ref().unwrap()).is_err());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            texts.iter().any(|t| t == &tr("请选择一个 Bot")),
            "stale bot_id must display selection prompt: {texts:?}"
        );
    }

    #[test]
    fn runs_fetch_error_renders_inline_retry_and_clears_on_click() {
        let mut s = sample_state();
        let path = runs_path("r-daily");
        s.routines.runs.insert("r-daily".into());
        s.routines
            .runs_errors
            .insert(path.clone(), "network down".into());

        let mut rt = Runtime::new(s, render, (760.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("routines-runs-retry-r-daily").is_some());

        rt.state.actions.clear();
        tap(&mut rt, "routines-runs-retry-r-daily");
        assert!(!rt.state.routines.runs_errors.contains_key(&path));
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::ReadPanel(p) if p == &path
        )));
    }

    #[test]
    fn bot_picker_uses_select_menu_glass_and_clears_on_step_back_or_close() {
        let mut s = sample_state();
        s.bots = vec![
            json!({"id": "bot-a", "name": "小助"}),
            json!({"id": "mkt-ok", "name": "市场助手", "market": {"paused": false}}),
        ];
        let mut form = RoutineForm::new("bot-a".into(), false);
        form.mode = ScheduleMode::Watch;
        s.routines.form = Some(form);

        let mut rt = Runtime::new(s, render, (760.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        tap(&mut rt, "routines-form-bot-trigger");
        assert!(crate::view::select_open(&rt.state, BOT_PICKER_KEY));
        assert!(rt.find("routines-form-bot-content").is_some());
        assert!(rt.find("routines-form-bot-scrim").is_some());

        // Picking a market bot closes the menu and downgrades Watch -> Daily.
        tap(&mut rt, "option1");
        assert!(!crate::view::select_open(&rt.state, BOT_PICKER_KEY));
        let form = rt.state.routines.form.as_ref().expect("form stays open");
        assert_eq!(form.bot_id, "mkt-ok");
        assert_eq!(form.mode, ScheduleMode::Daily);

        // step_back closes the open picker first without discarding the form.
        tap(&mut rt, "routines-form-bot-trigger");
        assert!(crate::view::select_open(&rt.state, BOT_PICKER_KEY));
        assert!(step_back(&mut rt.state));
        assert!(!crate::view::select_open(&rt.state, BOT_PICKER_KEY));
        assert!(rt.state.routines.form.is_some());

        // close discards both the form and the open picker state.
        crate::view::toggle_select(&mut rt.state, BOT_PICKER_KEY);
        assert!(crate::view::select_open(&rt.state, BOT_PICKER_KEY));
        close(&mut rt.state);
        assert!(rt.state.routines.form.is_none());
        assert!(!crate::view::select_open(&rt.state, BOT_PICKER_KEY));
    }

    #[test]
    fn form_validation_hint_shows_missing_fields_and_avoids_duplicating_schedule_errors() {
        let mut s = sample_state();
        let form = RoutineForm::new("bot-a".into(), false);
        s.routines.form = Some(form);

        let mut rt = Runtime::new(s, render, (360.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("routines-form-validation-hint").is_some());
        let hint_text = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("routines-form-validation-hint"))
                .and_then(|e| e.text)
        };
        assert_eq!(
            hint_text(&rt).as_deref(),
            Some(tr("请输入任务名称").as_str())
        );

        // Filling name advances hint to missing prompt.
        rt.update(|s, _| {
            s.routines.form.as_mut().unwrap().name = TextEdit::new("每日简报");
        });
        rt.frame(0.0);
        assert_eq!(
            hint_text(&rt).as_deref(),
            Some(tr("请输入任务内容").as_str())
        );

        // Invalid schedule already shown in routines-schedule-preview is not duplicated in footer.
        rt.update(|s, _| {
            let f = s.routines.form.as_mut().unwrap();
            f.prompt = TextEdit::new("整理今日进展");
            f.mode = ScheduleMode::Custom;
            f.custom_cron = TextEdit::new("not-a-cron");
        });
        rt.frame(0.0);
        assert!(rt.find("routines-schedule-preview").is_some());
        assert!(rt.find("routines-form-validation-hint").is_none());
        assert!(build_body_for(&rt.state, rt.state.routines.form.as_ref().unwrap()).is_err());

        // Valid schedule clears hint completely and allows submission.
        rt.update(|s, _| {
            let f = s.routines.form.as_mut().unwrap();
            f.mode = ScheduleMode::Daily;
            f.time = TextEdit::new("09:00");
        });
        rt.frame(0.0);
        assert!(rt.find("routines-form-validation-hint").is_none());
        assert!(build_body_for(&rt.state, rt.state.routines.form.as_ref().unwrap()).is_ok());
    }

    #[test]
    fn failed_routine_shows_one_click_retry_and_run_history_error_with_duration() {
        let mut s = sample_state();
        s.routines.runs.insert("r-fail".into());
        s.panel_cache.insert(
            runs_path("r-fail"),
            json!({
                "runs": [
                    {
                        "task_id": "t-fail",
                        "thread": "",
                        "status": "failed",
                        "at": 1_760_000_000,
                        "duration_ms": 2350,
                        "error": "上游模型连接超时",
                        "reply": null
                    }
                ]
            }),
        );
        let mut rt = Runtime::new(s, render, (720.0, 1400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        // Error banner exposes 1-click resume-and-retry button.
        let (rx, ry) = rt.find("routines-retry-r-fail").unwrap();
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            texts.iter().any(|t| t.contains("上游模型连接超时")),
            "failed run error must be displayed in history: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("2.4s")),
            "run duration must be displayed in history: {texts:?}"
        );
        assert!(rt.find("routines-run-retry-r-fail-0").is_some());

        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            a,
            Action::Routine {
                bot_id,
                change: RoutineChange::Retry(id),
            } if bot_id == "bot-b" && id == "r-fail"
        )));
    }
}
