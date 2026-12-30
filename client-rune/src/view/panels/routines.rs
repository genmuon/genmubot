//! Global Automation Center and reusable Visual Schedule Builder.
use crate::model::JsonExt;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate, TimeZone};
use genmubot_client_core::i18n::{t, t_server};
use rune::{El, TextEdit, col, el, icon, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::{Value, json};

use crate::model::{Action, RoutineChange, State};
use crate::theme::{font, tr};
use crate::view::{bot_details::routines as shared, confirm_dialog, icons, tabs};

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

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum OriginalTrigger {
    Cron(String),
    Once { date: String, time: String },
    Watch(String),
}

#[derive(Clone, Debug)]
pub(crate) struct ReportForm {
    pub sources: TextEdit,
    pub layout: TextEdit,
}

#[derive(Clone, Debug)]
pub struct RoutineForm {
    pub(crate) report: Option<ReportForm>,
    pub editing_id: Option<String>,
    pub return_to_bot: Option<String>,
    original_trigger: Option<OriginalTrigger>,
    /// The zone a repeating routine keeps its hours in. The times of any other form are on this
    /// device's clock.
    time_zone: Option<String>,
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
    next_poll: Option<Instant>,
    pub confirm_delete: Option<(String, String, String)>,
    pub form: Option<RoutineForm>,
}

impl RoutineForm {
    pub fn new(bot_id: String, bot_locked: bool) -> Self {
        let tomorrow = (Local::now().date_naive() + chrono::Days::new(1))
            .format("%Y-%m-%d")
            .to_string();
        Self {
            report: None,
            editing_id: None,
            return_to_bot: None,
            original_trigger: None,
            time_zone: None,
            bot_id,
            bot_locked,
            name: TextEdit::new(""),
            mode: ScheduleMode::Daily,
            time: TextEdit::new("09:00"),
            weekday: 1,
            date: TextEdit::new(&tomorrow),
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
        let report = &routine["report"];
        if report.is_object() {
            form.report = Some(ReportForm {
                sources: TextEdit::new(report["sources"].as_str().unwrap_or("")),
                layout: TextEdit::new(report["layout"].as_str().unwrap_or("")),
            });
        }
        form.quiet = routine["quiet"] == true;

        if let Some(watch) = routine["watch"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
        {
            form.mode = ScheduleMode::Watch;
            form.watch_path = TextEdit::new(watch);
            form.original_trigger = Some(OriginalTrigger::Watch(watch.trim().to_owned()));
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
            form.original_trigger = Some(OriginalTrigger::Once {
                date: form.date.text.trim().to_owned(),
                time: form.time.text.trim().to_owned(),
            });
            return form;
        }

        form.original_trigger = Some(OriginalTrigger::Cron(raw_schedule.to_owned()));
        form.time_zone = routine["time_zone"].as_str().map(str::to_owned);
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

    fn trigger_unchanged(&self) -> bool {
        if self.editing_id.is_none() {
            return false;
        }
        match (&self.original_trigger, self.mode) {
            (Some(OriginalTrigger::Once { date, time }), ScheduleMode::Once) => {
                self.date.text.trim() == date && self.time.text.trim() == time
            }
            (Some(OriginalTrigger::Watch(orig)), ScheduleMode::Watch) => {
                self.watch_path.text.trim() == orig
            }
            (
                Some(OriginalTrigger::Cron(orig)),
                ScheduleMode::Daily
                | ScheduleMode::Workdays
                | ScheduleMode::Weekly
                | ScheduleMode::Hourly
                | ScheduleMode::Custom,
            ) => matches!(
                self.build_schedule_inner(None),
                Ok(ScheduleSpec::Cron(ref cron)) if cron == orig
            ),
            _ => false,
        }
    }

    /// Generates the schedule spec (`schedule`, `at`, or `watch`) for the current preset.
    pub fn build_schedule(&self) -> Result<ScheduleSpec, String> {
        self.build_schedule_inner(Some(Local::now().timestamp()))
            .map_err(|(_, error)| error)
    }

    fn build_schedule_inner(
        &self,
        validate_once_now: Option<i64>,
    ) -> Result<ScheduleSpec, (&'static str, String)> {
        let time = || parse_hh_mm(&self.time.text).map_err(|error| ("routines-form-time", error));
        match self.mode {
            ScheduleMode::Daily => {
                let (h, m) = time()?;
                Ok(ScheduleSpec::Cron(format!("{m} {h} * * *")))
            }
            ScheduleMode::Workdays => {
                let (h, m) = time()?;
                Ok(ScheduleSpec::Cron(format!("{m} {h} * * 1-5")))
            }
            ScheduleMode::Weekly => {
                let (h, m) = time()?;
                let day = self.weekday % 7;
                Ok(ScheduleSpec::Cron(format!("{m} {h} * * {day}")))
            }
            ScheduleMode::Hourly => Ok(ScheduleSpec::Cron("0 * * * *".into())),
            ScheduleMode::Once => {
                let date = NaiveDate::parse_from_str(self.date.text.trim(), "%Y-%m-%d")
                    .map_err(|_| ("routines-form-date", tr("请输入有效的日期（YYYY-MM-DD）")))?;
                let (h, m) = time()?;
                if let Some(now) = validate_once_now {
                    let ndt = date
                        .and_hms_opt(h, m, 0)
                        .ok_or_else(|| ("routines-form-time", tr("请输入有效时间（HH:MM）")))?;
                    let dt = Local
                        .from_local_datetime(&ndt)
                        .earliest()
                        .ok_or_else(|| ("routines-form-time", tr("请输入有效时间（HH:MM）")))?;
                    let ts = dt.timestamp();
                    if ts <= now || ts > now + 366 * 86400 {
                        let field = if date == Local::now().date_naive() {
                            "routines-form-time"
                        } else {
                            "routines-form-date"
                        };
                        return Err((field, t_server("单次运行时间必须在未来一年内")));
                    }
                }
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
                let is_bots_dir = segments.len() >= 2
                    && segments[0] == "mine"
                    && segments[1]
                        .trim_end_matches(['.', ' '])
                        .eq_ignore_ascii_case("bots");
                let has_bad_segment = path.contains('\\')
                    || segments.iter().any(|seg| matches!(*seg, "." | ".."))
                    || is_bots_dir;
                if !valid_prefix || has_bad_segment {
                    return Err(("routines-form-watch", t_server("只能盯我的资料里的内容")));
                }
                Ok(ScheduleSpec::Watch(path.to_owned()))
            }
            ScheduleMode::Custom => {
                let cron = self.custom_cron.text.trim();
                if !valid_cron(cron) {
                    return Err(("routines-form-cron", tr("请输入标准 5 段 Cron 表达式")));
                }
                Ok(ScheduleSpec::Cron(cron.to_owned()))
            }
        }
    }

    fn preview(&self) -> Result<Option<String>, (&'static str, String)> {
        let spec = if self.trigger_unchanged() {
            match &self.original_trigger {
                Some(OriginalTrigger::Watch(path)) => ScheduleSpec::Watch(path.clone()),
                _ => self.build_schedule_inner(None)?,
            }
        } else {
            self.build_schedule_inner(Some(Local::now().timestamp()))?
        };
        Ok(match spec {
            ScheduleSpec::Cron(cron) => {
                let label = shared::schedule(&cron);
                let label = (self.mode == ScheduleMode::Custom && label.trim() != cron.trim())
                    .then_some(label);
                let zone = shared::other_zone(self.time_zone.as_deref()).map(str::to_owned);
                label
                    .into_iter()
                    .chain(zone)
                    .reduce(|label, zone| format!("{label} {zone}"))
            }
            ScheduleSpec::Watch(path) => Some(shared::watch_label(&path)),
            ScheduleSpec::At(_) => None,
        })
    }

    pub fn build_body(&self) -> Result<Value, String> {
        if self.bot_id.trim().is_empty() {
            return Err(tr("请选择一个 Bot"));
        }
        let name = self.name.text.trim();
        if name.is_empty() {
            return Err(tr("请输入任务名称"));
        }
        if name.len() > 100 {
            return Err(t_server("名称太长，缩短后再试"));
        }
        let prompt = self.prompt.text.trim();
        if prompt.is_empty() {
            return Err(tr("请输入任务内容"));
        }
        if prompt.len() > 8000 {
            return Err(t_server("任务内容太长，缩短后再试"));
        }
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
        if let Some(report) = &self.report {
            let sources = report.sources.text.trim();
            let layout = report.layout.text.trim();
            if sources.len() + layout.len() > 2048 {
                return Err(t_server("任务内容太长，缩短后再试"));
            }
            if [sources, layout, prompt, name]
                .into_iter()
                .any(crate::composition::protected_chat_text)
            {
                return Err(crate::composition::protected_chat_notice());
            }
            body["report"] = json!({"sources":sources,"layout":layout});
        }
        if !self.trigger_unchanged() {
            match self.build_schedule()? {
                ScheduleSpec::Cron(cron) => body["schedule"] = cron.into(),
                ScheduleSpec::At(at) => body["at"] = at.into(),
                ScheduleSpec::Watch(watch) => body["watch"] = watch.into(),
            }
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
        })
        .collect()
}

fn build_body_for(s: &State, form: &RoutineForm) -> Result<Value, String> {
    if (!form.bot_locked || form.report.is_some())
        && !eligible_bots(s)
            .iter()
            .any(|bot| bot["id"].as_str() == Some(form.bot_id.as_str()))
    {
        return Err(tr("请选择一个 Bot"));
    }
    let mut body = form.build_body()?;
    // A repeating routine that has a zone stays in it, which is what the host does when told none.
    if body["at"].is_string() || (body["schedule"].is_string() && form.time_zone.is_none()) {
        crate::capabilities::name_time_zone(&mut body, &s.boot);
    }
    Ok(body)
}

fn picker_open(s: &State) -> bool {
    [BOT_PICKER_KEY, MODE, WEEKDAY]
        .iter()
        .any(|key| super::super::select_open(s, key))
}

fn dismiss_pickers(s: &mut State) {
    if picker_open(s) {
        s.edits.remove(super::super::SELECT_OPEN);
    }
}

fn return_to_bot_settings(s: &mut State, bot_id: &str) {
    let width = super::super::island_dock::window_width(s);
    let width = if width > 0.0 { width } else { 1180.0 };
    super::super::bot_details::open(s, bot_id, width);
    if s.panel.as_deref() == Some("bot-settings") {
        super::super::bot_details::select_tab(s, super::super::bot_details::Tab::Routines);
    }
}

/// Called by the controller when a routine create/update completes, right before clearing the form.
pub(crate) fn close_bot_picker(s: &mut State) {
    dismiss_pickers(s);
    if s.panel.as_deref() == Some(PAGE)
        && let Some(bot_id) = s
            .routines
            .form
            .as_mut()
            .and_then(|f| f.return_to_bot.take())
    {
        return_to_bot_settings(s, &bot_id);
    }
}

pub(crate) fn open(s: &mut State) {
    dismiss_pickers(s);
    s.routines.form = None;
    s.routines.confirm_delete = None;
    super::open(s, PAGE, Some(PATH));
}

pub(crate) fn open_create(s: &mut State, bot_id: Option<&str>) {
    dismiss_pickers(s);
    let return_to_bot = (s.panel.as_deref() == Some("bot-settings"))
        .then(|| {
            bot_id
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| s.bot_details.bot.clone())
        })
        .flatten()
        .filter(|id| !id.is_empty());
    let (chosen_bot, locked) = match bot_id {
        Some(id) if !id.is_empty() => (id.to_owned(), true),
        _ => {
            let bots = eligible_bots(s);
            let first = s
                .selected
                .as_deref()
                .filter(|id| bots.iter().any(|b| b["id"].as_str() == Some(*id)))
                .or_else(|| bots.first().and_then(|b| b["id"].as_str()))
                .map(str::to_owned)
                .unwrap_or_default();
            (first, false)
        }
    };
    let mut form = RoutineForm::new(chosen_bot, locked);
    form.return_to_bot = return_to_bot;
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
    dismiss_pickers(s);
    let return_to_bot = (s.panel.as_deref() == Some("bot-settings"))
        .then(|| {
            routine["bot_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| s.bot_details.bot.clone())
        })
        .flatten()
        .filter(|id| !id.is_empty());
    let mut form = RoutineForm::from_routine(routine);
    form.return_to_bot = return_to_bot;
    form.name.focused = true;
    s.routines.confirm_delete = None;
    s.routines.form = Some(form);
    s.error = None;
}

pub(crate) fn close_form(s: &mut State) {
    dismiss_pickers(s);
    let form = s.routines.form.take();
    s.error = None;
    if form
        .as_ref()
        .is_some_and(|f| f.report.is_some() && f.editing_id.is_none())
    {
        super::close(s);
    } else if let Some(bot_id) = form.and_then(|f| f.return_to_bot) {
        return_to_bot_settings(s, &bot_id);
    }
}

pub(crate) fn refresh(s: &mut State) {
    if !s.ready || s.busy {
        return;
    }
    s.error = None;
    s.dispatch(Action::ReadPanel(PATH.into()));
    for path in expanded_paths(s, false) {
        s.dispatch(Action::ReadPanel(path));
    }
}

fn expanded_paths(s: &State, running_only: bool) -> Vec<String> {
    let Some(data) = s.panel_cache.get(PATH) else {
        return Vec::new();
    };
    data.list("routines")
        .iter()
        .filter_map(|r| {
            let id = r.str_nonempty("id")?;
            if !s.routines.runs.contains(id) || !matches_filter(r, s.routines.filter) {
                return None;
            }
            if running_only {
                let path = runs_path(id);
                if s.routines.runs_errors.contains_key(&path)
                    || !s
                        .panel_cache
                        .get(&path)?
                        .list("runs")
                        .iter()
                        .any(|run| matches!(run["status"].as_str(), Some("queued" | "running")))
                {
                    return None;
                }
            }
            let bot = r.str_nonempty("bot_id")?;
            Some(runs_request_path(id, bot, s.is_team_bot(bot)))
        })
        .collect()
}

pub(crate) fn poll(s: &mut State, tx: &mut rune::Tx) {
    if s.panel.as_deref() != Some(PAGE)
        || s.routines.form.is_some()
        || s.routines.runs.is_empty()
        || s.fixture
        || !s.ready
    {
        s.routines.next_poll = None;
        return;
    }
    let now = Instant::now();
    if let Some(due) = s.routines.next_poll
        && now < due
    {
        tx.wake_after(due - now);
        return;
    }
    let paths = expanded_paths(s, true);
    if paths.is_empty() {
        s.routines.next_poll = None;
        return;
    }
    let cadence = Duration::from_secs(5);
    tx.wake_after(cadence);
    if s.routines.next_poll.is_some() && !s.busy {
        for path in paths {
            s.dispatch(Action::ReadPanel(path));
        }
    }
    s.routines.next_poll = Some(now + cadence);
}

pub(crate) fn back_key(s: &State) -> Option<&'static str> {
    s.routines.form.is_some().then_some("routines-form-back")
}

pub(crate) fn step_back(s: &mut State) -> bool {
    if s.routines.confirm_delete.take().is_some() {
        return true;
    }
    if picker_open(s) {
        dismiss_pickers(s);
        return true;
    }
    if s.routines.form.is_some() {
        close_form(s);
        return true;
    }
    false
}

pub(crate) fn close(s: &mut State) {
    dismiss_pickers(s);
    s.routines.form = None;
    s.routines.confirm_delete = None;
}

pub(crate) fn reset(s: &mut State) {
    s.routines.next_poll = None;
    dismiss_pickers(s);
    s.routines.form = None;
    s.routines.confirm_delete = None;
    s.routines.runs.clear();
    s.routines.runs_errors.clear();
}

pub(crate) fn header_actions(s: &State, k: &Kit) -> El {
    let form_open = s.routines.form.is_some();
    let no_bots = eligible_bots(s).is_empty();
    // A question on the page has the only filled key.
    let off = !s.ready || s.busy || s.routines.confirm_delete.is_some();
    let can_create = !off && !no_bots;
    let mut actions = row().gap(4.0).center_y();
    if !form_open {
        let mut create = super::super::icon_key::icon_key(
            "routines-new",
            tr("新建"),
            &crate::view::icons::PLUS,
            28.0,
            k,
            super::super::icon_key::Look::accent().disabled(!can_create),
            |s| open_create(s, None),
        )
        .help(tr("新建"));
        if no_bots {
            create = create.help(tr("暂无可创建定时任务的 Bot"));
        }
        actions = actions.child(create).child(super::super::icon_button_off(
            "routines-refresh",
            tr("刷新"),
            &icons::REFRESH,
            28.0,
            k,
            off,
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

pub(in crate::view) fn delete_title(name: &str) -> String {
    if name.trim().is_empty() {
        tr("删除这个定时任务？")
    } else {
        t("删除定时任务「{0}」？", &[name])
    }
}

pub(super) fn question(s: &State, k: &Kit) -> Option<super::Question> {
    let (rid, bot_id, name) = s.routines.confirm_delete.clone()?;
    let dialog = confirm_dialog::Confirm::ask(
        k,
        (
            &delete_title(&name),
            &tr("删除后将不再按计划自动运行，无法恢复。"),
            &tr("删除"),
        ),
        ("routines-delete-cancel", "routines-delete-confirm"),
        (true, s.busy, !s.ready),
    )
    .build(
        s,
        k,
        |s| s.routines.confirm_delete = None,
        move |s| {
            s.routines.confirm_delete = None;
            s.dispatch(Action::Routine {
                bot_id: bot_id.clone(),
                change: RoutineChange::Delete(rid.clone()),
            });
        },
    );
    Some(super::question(
        s,
        k,
        "routines-delete-dialog",
        dialog,
        (400.0, false),
        |s| {
            if !s.busy {
                s.routines.confirm_delete = None;
            }
        },
    ))
}

pub(crate) fn overlays(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    let mut layer: Vec<El> = s
        .panel_cache
        .get(PATH)
        .and_then(|page| page["routines"].as_array())
        .into_iter()
        .flatten()
        .find_map(|routine| shared::more_menu(s, k, routine, shared::CardMode::Center))
        .into_iter()
        .flatten()
        .collect();
    if let Some(form) = &s.routines.form
        && super::super::select_open(s, BOT_PICKER_KEY)
        && !fixed_bot(s, form)
    {
        let _ = bot_picker(s, k, form, Some((view, &mut layer)));
    }
    if let Some(form) = &s.routines.form {
        for key in [MODE, WEEKDAY] {
            if super::super::select_open(s, key) {
                let _ = schedule_field(s, k, form, key, Some(&mut layer));
            }
        }
    }
    layer
}

fn has_valid_id(routine: &Value) -> bool {
    routine["id"].as_str().is_some_and(|id| !id.is_empty())
}

fn matches_filter(routine: &Value, filter: Filter) -> bool {
    match filter {
        Filter::All => true,
        Filter::Enabled => routine["enabled"] == true,
        Filter::Failing => routine["failure_count"].as_u64().unwrap_or(0) > 0,
        Filter::Paused => routine["enabled"] != true,
    }
}

pub(super) fn list(s: &State, k: &Kit, width: f32) -> El {
    let mut body = col().key("routines-panel").w_full().gap(10.0);
    let Some(data) = s.panel_cache.get(PATH) else {
        if s.error.is_none() {
            return body.child(crate::view::loading(k));
        }
        return body.child(
            super::line_action(
                k,
                "routines-reload",
                "重新读取",
                !s.ready || s.busy,
                refresh,
            )
            .self_start(),
        );
    };

    let routines: Vec<&Value> = data
        .list("routines")
        .iter()
        .filter(|r| has_valid_id(r))
        .collect();
    // Keep the current filter even if the last matching task just changed state.
    let choices = [
        (Filter::All, "all", "全部", &icons::LIST_CHECKS),
        (Filter::Enabled, "enabled", "启用中", &icons::PLAY),
        (Filter::Failing, "failing", "有报错", &icons::TRIANGLE_ALERT),
        (Filter::Paused, "paused", "已暂停", &icons::PAUSE),
    ];
    let visible = choices
        .into_iter()
        .filter_map(|(filter, id, label, icon)| {
            let count = routines
                .iter()
                .filter(|r| matches_filter(r, filter))
                .count();
            let active = s.routines.filter == filter;
            if filter != Filter::All && !active && (count == 0 || count == routines.len()) {
                return None;
            }
            let name = if count == 0 {
                tr(label)
            } else {
                format!("{} ({count})", tr(label))
            };
            Some((filter, id, name, icon, active))
        })
        .collect::<Vec<_>>();
    if visible.len() > 1 {
        let iconic = tabs::named_width(k, visible.iter().map(|(_, _, name, ..)| name)) > width;
        let strip = "routines-filters";
        let mut filters = tabs::choices(k, strip, "筛选定时任务");
        for (filter, id, name, icon, active) in visible {
            filters = filters.child(tabs::named(
                s,
                k,
                strip,
                &format!("routines-filter-{id}"),
                &name,
                icon,
                iconic,
                active,
                false,
                move |s| s.routines.filter = filter,
            ));
        }
        body = body.child(
            row()
                .key("routines-summary-bar")
                .w_full()
                .center_y()
                .child(filters),
        );
    }

    let filtered: Vec<&Value> = routines
        .into_iter()
        .filter(|r| matches_filter(r, s.routines.filter))
        .collect();

    if eligible_bots(s).is_empty() {
        body = body.child(super::super::empty_note(k, "暂无可创建定时任务的 Bot"));
        if filtered.is_empty() && s.routines.filter == Filter::All {
            return body;
        }
    }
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
        body = body.child(shared::routine_card(
            s,
            k,
            routine,
            shared::CardMode::Center,
        ));
    }
    body
}

fn fixed_bot(s: &State, form: &RoutineForm) -> bool {
    form.bot_locked || matches!(eligible_bots(s).as_slice(), [only] if only["id"] == form.bot_id)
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
            format!("{name}\u{2003}{id}")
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
                    if let Some(form) = s.routines.form.as_mut()
                        && let Some(id) = picked_id
                    {
                        form.bot_id = id;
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

const MODE: &str = "routines-form-mode";
const WEEKDAY: &str = "routines-form-day";
const MODES: [(&str, &str, ScheduleMode); 7] = [
    ("daily", "每天", ScheduleMode::Daily),
    ("workdays", "工作日", ScheduleMode::Workdays),
    ("weekly", "每周", ScheduleMode::Weekly),
    ("hourly", "每小时", ScheduleMode::Hourly),
    ("once", "一次性", ScheduleMode::Once),
    ("watch", "资料变更", ScheduleMode::Watch),
    ("custom", "自定义", ScheduleMode::Custom),
];
const DAYS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

fn schedule_field(
    s: &State,
    k: &Kit,
    form: &RoutineForm,
    key: &'static str,
    layer: Option<&mut Vec<El>>,
) -> El {
    let (label, options, current) = if key == WEEKDAY {
        (
            tr("星期"),
            DAYS.map(tr),
            (usize::from(form.weekday) + 6) % 7,
        )
    } else {
        (
            tr("执行计划"),
            MODES.map(|(_, label, _)| tr(label)),
            MODES
                .iter()
                .position(|(_, _, m)| *m == form.mode)
                .unwrap_or(0),
        )
    };
    let trigger = format!("{key}-trigger");
    let open = super::super::select_open(s, key);
    let disabled = !s.ready || s.busy;
    if let Some(layer) = layer {
        if open && !disabled {
            let width = rune::memo::layout(&trigger).map_or(160.0, |r| r[2]);
            layer.extend(super::super::select_menu(
                s,
                k,
                key,
                &label,
                &options,
                Some(current),
                width,
                move |s, index, _| {
                    if let Some(form) = s.routines.form.as_mut() {
                        if key == WEEKDAY {
                            form.weekday = ((index + 1) % 7) as u8;
                        } else {
                            form.mode = MODES[index].2;
                        }
                    }
                },
            ));
        }
        return el();
    }
    super::super::select_field(
        k,
        &trigger,
        &label,
        &options[current],
        open,
        disabled,
        move |s| super::super::toggle_select(s, key),
    )
}

fn form_mut(s: &mut State) -> &mut RoutineForm {
    s.routines
        .form
        .get_or_insert_with(|| RoutineForm::new(String::new(), false))
}

/// While the form is open the page is named for it.
pub(super) fn form_title(s: &State) -> Option<&'static str> {
    let form = s.routines.form.as_ref()?;
    Some(if form.editing_id.is_some() {
        "编辑定时任务"
    } else if form.report.is_some() {
        "设为定时任务"
    } else {
        "新建定时任务"
    })
}

// A phone keyboard changes the viewport after the submit tap. Only follow an
// unanswered validation request, never ordinary scrolling or a field being typed.
pub(super) fn reveal_missing(s: &mut State, _: [f32; 4], tx: &mut rune::Tx) {
    if let Some(form) = &s.routines.form {
        for (key, edit) in [
            ("routines-form-name", &form.name),
            ("routines-form-prompt", &form.prompt),
        ] {
            if super::super::field::marked(s, key, edit) {
                tx.scroll_into_view(format!("{key}-row"));
                break;
            }
        }
    }
}

pub(super) fn builder(s: &State, k: &Kit) -> Option<(El, El)> {
    let form = s.routines.form.as_ref()?;
    let locked = !s.ready || s.busy;
    let editing = form.editing_id.is_some();

    let named = |label: &str, control: El| super::super::field::field(k, tr(label), false, control);

    let bot_section = if fixed_bot(s, form) {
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
                .color(k.c.icon_base)
                .a11y_hidden(),
        };
        named(
            "所属 Bot",
            row()
                .key("routines-form-bot-locked")
                .gap(8.0)
                .center_y()
                .child(avatar_el)
                .child(
                    text(bot_name)
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_base)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(form.report.as_ref().map(|_| {
                    super::super::badge::badge(tr("只读"), super::super::badge::Tone::Plain, k)
                })),
        )
    } else {
        named("所属 Bot", bot_picker(s, k, form, None))
    };

    let preview = form.preview();
    let preview_error = preview.as_ref().err();
    let form_input = |heading,
                      (edit, label, ph, key): (&TextEdit, &str, String, &str),
                      field: fn(&mut RoutineForm) -> &mut TextEdit| {
        let error = preview_error.filter(|(at, _)| *at == key);
        let mut state = super::super::field::state(s, key, edit);
        state.invalid |= error.is_some();
        let input = crate::theme::well_state(
            k,
            TextInput::new(edit)
                .label(tr(label))
                .placeholder(ph)
                .width(None)
                .height(32.0)
                .disabled(locked)
                .on_edit(move |s: &mut State| field(form_mut(s)))
                .plain()
                .build(k),
            state,
        )
        .key(key);
        let input = if let Some((_, reason)) = error {
            col().w_full().gap(4.).child(input).child(
                crate::view::field::field_error(k, reason.clone()).key(format!("{key}-error")),
            )
        } else {
            input
        };
        named(heading, input).key(format!("{key}-row"))
    };
    let name_field = form_input(
        "任务名称",
        (
            &form.name,
            "任务名称",
            tr("例如：每日简报"),
            "routines-form-name",
        ),
        |f| &mut f.name,
    );

    let narrow = (1.0..=760.0).contains(&super::super::island_dock::window_width(s));
    let mode_strip = if form.report.is_some() || narrow || super::super::quota::PHONE {
        schedule_field(s, k, form, MODE, None)
    } else {
        let mut strip = tabs::choices(k, "routines-mode-tabs", "执行计划");
        for (id, label, mode) in MODES {
            strip = strip.child(mode_tab(k, id, label, mode, form.mode, locked));
        }
        row().w_full().child(strip.shrink().min_w(0.0).scroll_x())
    };

    let time_input = || {
        form_input(
            "时间",
            (&form.time, "时间", "HH:MM".into(), "routines-form-time"),
            |f| &mut f.time,
        )
    };

    let schedule_inputs = match form.mode {
        ScheduleMode::Daily | ScheduleMode::Workdays => vec![time_input()],
        ScheduleMode::Weekly => {
            let weekdays = schedule_field(s, k, form, WEEKDAY, None);
            vec![
                named("星期", weekdays).key("routines-form-weekday-row"),
                time_input(),
            ]
        }
        ScheduleMode::Hourly => Vec::new(),
        ScheduleMode::Once => vec![
            form_input(
                "日期",
                (
                    &form.date,
                    "日期",
                    "YYYY-MM-DD".into(),
                    "routines-form-date",
                ),
                |f| &mut f.date,
            ),
            time_input(),
        ],
        ScheduleMode::Watch => vec![form_input(
            "监听路径",
            (
                &form.watch_path,
                "监听路径",
                "mine/...".into(),
                "routines-form-watch",
            ),
            |f| &mut f.watch_path,
        )],
        ScheduleMode::Custom => vec![form_input(
            "Cron 表达式",
            (
                &form.custom_cron,
                "Cron 表达式",
                "0 9 * * 1-5".into(),
                "routines-form-cron",
            ),
            |f| &mut f.custom_cron,
        )],
    };

    let preview_el = preview
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .map(|summary| {
            row()
                .key("routines-schedule-preview")
                .w_full()
                .gap(6.)
                .center_y()
                .child(
                    icon(&icons::CLOCK, 14.)
                        .color(k.c.text_accent)
                        .a11y_hidden(),
                )
                .child(
                    text(summary.clone())
                        .font(font(k, 12., 500.))
                        .color(k.c.text_base)
                        .grow(1.)
                        .min_w(0.)
                        .wrap_anywhere(),
                )
        });

    let prompt_field = named(
        "任务内容",
        super::super::parts::Textarea::new(&form.prompt)
            .label(tr("任务内容"))
            .placeholder(tr("告诉 Bot 每次触发时要做什么"))
            .rows(3)
            .asked(s, "routines-form-prompt")
            .disabled(locked)
            .on_edit(|s: &mut State| &mut form_mut(s).prompt)
            .build(k)
            .key("routines-form-prompt"),
    )
    .key("routines-form-prompt-row");

    let quiet_row = crate::view::list_row::switch_row(
        k,
        "routines-form-quiet",
        tr("有事才说"),
        form.quiet,
        locked,
        |s: &mut State| {
            if let Some(form) = s.routines.form.as_mut() {
                form.quiet = !form.quiet;
            }
        },
    )
    .min_h(32.0)
    .px(0.0);

    let validation_error = build_body_for(s, form).err();
    let missing = if form.name.text.trim().is_empty() {
        Some("routines-form-name")
    } else if form.prompt.text.trim().is_empty() {
        Some("routines-form-prompt")
    } else {
        None
    };
    let can_submit = !locked && (missing.is_some() || validation_error.is_none());
    // A blank name or task is marked in its own field when the key is pressed.
    let footer_hint = validation_error
        .filter(|hint| missing.is_none() && preview_error.is_none_or(|(_, error)| error != hint));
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
        .child(
            crate::theme::Button::new(tr(if editing { "保存" } else { "创建" }))
                .variant(rune_kit::ButtonVariant::Submit)
                .disabled(!can_submit)
                .on_press_tx(move |s, tx| {
                    if let Some(key) = missing {
                        super::super::field::ask_for(s, key, |s| {
                            let form = form_mut(s);
                            if key == "routines-form-name" {
                                &mut form.name
                            } else {
                                &mut form.prompt
                            }
                        });
                        tx.scroll_into_view(format!("{key}-row"));
                        return;
                    }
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
                })
                .build(k)
                .key("routines-form-submit")
                .default_button(),
        );
    let plan = col().gap(6.0).child(mode_strip).children(preview_el);
    let mut rows = vec![
        bot_section.key("routines-form-bot-row"),
        name_field,
        named("执行计划", plan).key("routines-form-plan-row"),
    ];
    rows.extend(schedule_inputs);
    rows.push(prompt_field);
    if let Some(report) = &form.report {
        rows.push(form_input(
            "来源",
            (
                &report.sources,
                "来源",
                tr("按任务内容"),
                "routines-form-sources",
            ),
            |f| &mut f.report.as_mut().unwrap().sources,
        ));
        rows.push(form_input(
            "版式",
            (&report.layout, "版式", tr("段落"), "routines-form-layout"),
            |f| &mut f.report.as_mut().unwrap().layout,
        ));
    }
    rows.push(quiet_row);
    let footer = col()
        .w_full()
        .gap(6.0)
        .children(footer_hint.map(|hint| {
            super::super::field::field_error(k, hint).key("routines-form-validation-hint")
        }))
        .child(buttons);

    let body = col().key("routines-builder").w_full().gap(12.0).child(
        crate::theme::card(k)
            .px(10.0)
            .py(6.0)
            .child(super::super::divided(k, rows).gap(super::FORM_GAP)),
    );
    Some((body, footer))
}

fn mode_tab(
    k: &Kit,
    slug: &str,
    label: &str,
    mode: ScheduleMode,
    current: ScheduleMode,
    disabled: bool,
) -> El {
    tabs::choice_on(
        k,
        "routines-mode-tabs",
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
                json!({"id": "room-1", "name": "协作", "members": ["bot-a", "bot-b"]}),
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
    fn stacked_report_fields_keep_the_primary_action_on_screen() {
        for size in [(320., 568.), (360., 780.), (390., 500.)] {
            let mut s = State::default();
            crate::fixtures::report(&mut s, true);
            let mut rt = Runtime::new(s, crate::fixtures::window, size, Env::new(false, 1.));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            for key in ["routines-form-cancel", "routines-form-submit"] {
                let (x, y) = rt.find(key).unwrap();
                assert!(
                    x > 0. && x < size.0 && y > 0. && y < size.1,
                    "{key} at {x},{y}"
                );
            }
            tap(&mut rt, "routines-form-submit");
            assert!(
                rt.state
                    .actions
                    .iter()
                    .any(|a| matches!(a, Action::Routine { .. }))
            );
        }
    }

    #[test]
    fn missing_report_fields_stay_inside_the_scrollport_after_the_keyboard_opens() {
        for missing in ["name", "prompt"] {
            let mut s = State::default();
            crate::fixtures::report(&mut s, true);
            let form = form_mut(&mut s);
            if missing == "name" {
                form.name = TextEdit::default();
            } else {
                form.prompt = TextEdit::default();
            }
            let mut rt = Runtime::new(
                s,
                crate::fixtures::window,
                (320., 568.),
                Env::new(false, 1.),
            );
            rt.frame(0.);
            rt.settle_all();
            if missing == "name" {
                rt.update(|_, tx| tx.scroll_into_view("routines-form-prompt-row"));
                rt.frame(0.);
                rt.settle_all();
            }
            rt.frame(0.);
            tap(&mut rt, "routines-form-submit");
            for h in [568., 336., 568.] {
                rt.set_viewport((320., h), 1.);
                rt.frame(0.);
                rt.settle_all();
                rt.frame(0.);
                let [_, top, _, height] = rt.presented("settings-page-scroll").unwrap().0;
                let [_, y, _, field] = rt
                    .presented(&format!("routines-form-{missing}-row"))
                    .unwrap()
                    .0;
                assert!(
                    y >= top - 1. && y + field <= top + height + 1.,
                    "{missing} at {y}+{field} outside {top}+{height} for height {h}"
                );
                assert!(rt.state.routines.form.is_some());
            }
        }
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
        assert!(form.preview().unwrap().is_none());

        form.mode = ScheduleMode::Once;
        let future_date = (Local::now().date_naive() + chrono::Days::new(7))
            .format("%Y-%m-%d")
            .to_string();
        form.date = TextEdit::new(&future_date);
        form.time = TextEdit::new("14:05");
        let expected_at = format!("{future_date} 14:05");
        assert_eq!(
            form.build_schedule().unwrap(),
            ScheduleSpec::At(expected_at.clone())
        );
        let once_body = form.build_body().unwrap();
        assert_eq!(once_body["at"], expected_at);
        assert!(once_body.get("schedule").is_none() && once_body.get("watch").is_none());

        // Past or beyond-one-year @once dates are rejected.
        let past_date = (Local::now().date_naive() - chrono::Days::new(2))
            .format("%Y-%m-%d")
            .to_string();
        form.date = TextEdit::new(&past_date);
        assert!(form.build_schedule().is_err());
        let too_far = (Local::now().date_naive() + chrono::Days::new(400))
            .format("%Y-%m-%d")
            .to_string();
        form.date = TextEdit::new(&too_far);
        assert!(form.build_schedule().is_err());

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
            "mine/Bots",
            "mine/BOTS/alpha",
            "mine/bots.",
            "mine/bots. /alpha",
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
    fn dismissing_a_picker_keeps_the_edited_report_and_its_source() {
        let mut s = State::default();
        crate::fixtures::report(&mut s, true);
        s.routines.form.as_mut().unwrap().name = TextEdit::new("Week abc");
        for field in [MODE, WEEKDAY] {
            crate::view::toggle_select(&mut s, field);
            crate::view::dismiss_sheet(&mut s);
            assert!(!picker_open(&s));
            assert_eq!(s.panel.as_deref(), Some(PAGE));
            let form = s.routines.form.as_ref().unwrap();
            assert_eq!(form.name.text, "Week abc");
            assert!(form.report.is_some());
        }
        crate::view::dismiss_sheet(&mut s);
        assert!(s.panel.is_none());
    }

    #[test]
    fn refresh_includes_expanded_history_and_only_live_visible_runs_keep_polling() {
        let mut s = sample_state();
        s.routines.runs.extend(["r-daily".into(), "r-fail".into()]);
        let daily = runs_path("r-daily");
        let failed = runs_path("r-fail");
        s.panel_cache
            .insert(daily.clone(), json!({"runs":[{"status":"running"}]}));
        s.panel_cache
            .insert(failed.clone(), json!({"runs":[{"status":"failed"}]}));
        refresh(&mut s);
        for expected in [PATH, &daily, &failed] {
            assert!(
                s.actions
                    .iter()
                    .any(|a| matches!(a, Action::ReadPanel(p) if p == expected)),
                "{expected}"
            );
        }
        assert_eq!(expanded_paths(&s, true), std::slice::from_ref(&daily));
        s.routines.filter = Filter::Paused;
        assert!(expanded_paths(&s, true).is_empty());
        s.routines.filter = Filter::All;
        s.routines.runs.remove("r-daily");
        assert!(expanded_paths(&s, true).is_empty());
        s.routines.runs.insert("r-daily".into());
        for status in ["completed", "silent", "stopped", "failed", "interrupted"] {
            s.panel_cache.get_mut(&daily).unwrap()["runs"][0]["status"] = status.into();
            assert!(expanded_paths(&s, true).is_empty());
        }
    }

    #[test]
    fn the_bot_moves_under_a_long_routine_name_on_a_phone() {
        let mut s = sample_state();
        let row = &mut s.panel_cache.get_mut(PATH).unwrap()["routines"][0];
        let name = "下周营销预算占比及发行复盘";
        row["name"] = json!(name);
        row["bot_name"] = json!("Genmubot");
        let mut rt = Runtime::new(s, render, (320., 568.), Env::new(false, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(name))
            .unwrap()
            .rect;
        let [bx, by, bw, _] = rt.presented("routines-bot-pill-r-daily").unwrap().0;
        assert!(
            w >= 110. && h <= 44. && y + h <= by + 1.,
            "{x} {y} {w} {h} {by}"
        );
        assert!(bx >= x - 1. && bx + bw < 320.);
    }

    #[test]
    fn a_restored_filter_names_the_choice_when_the_strip_has_room() {
        for width in [480., 320.] {
            let mut s = sample_state();
            s.popouts.width.set(Some(width));
            s.routines.filter = Filter::Paused;
            let mut rt = Runtime::new(
                s,
                |s, _| {
                    let k = crate::theme::for_state(s);
                    let width = crate::view::island_dock::window_width(s);
                    crate::view::panels::panel(s, &k, width).w_full().h_full()
                },
                (width, 700.),
                Env::new(false, 1.),
            );
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let [x, _, w, _] = rt.presented("routines-filters").unwrap().0;
            assert!(x >= 0. && x + w <= width);
            if width == 480. {
                let words = rt.presented("routines-filter-paused-words").unwrap().0;
                assert!(words[2] > 0., "{words:?}");
            }
        }
    }

    #[test]
    fn routine_filters_narrow_the_list_and_always_offer_a_way_back() {
        for count in [0, 1] {
            let mut s = sample_state();
            s.panel_cache.get_mut(PATH).unwrap()["routines"]
                .as_array_mut()
                .unwrap()
                .truncate(count);
            let mut rt = Runtime::new(s, render, (760., 860.), Env::new(false, 1.));
            rt.frame(0.);
            assert!(rt.find("routines-filters").is_none());
            rt.update(|s, _| s.routines.filter = Filter::Paused);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find("routines-filter-paused").is_some());
            tap(&mut rt, "routines-filter-all");
            assert!(rt.find("routines-filters").is_none());
            assert_eq!(rt.find("routines-card-r-daily").is_some(), count == 1);
        }
    }

    #[test]
    fn a_single_routine_bot_is_static_until_there_is_a_real_choice() {
        let mut s = sample_state();
        s.bots[1]["hidden"] = json!(true);
        open_create(&mut s, None);
        let mut rt = Runtime::new(s, render, (760., 860.), Env::new(false, 1.));
        rt.frame(0.);
        assert!(rt.find("routines-form-bot-locked").is_some());
        assert!(rt.find("routines-form-bot-trigger").is_none());
        rt.update(|s, _| s.bots[1]["hidden"] = json!(false));
        rt.frame(0.);
        tap(&mut rt, "routines-form-bot-trigger");
        assert!(rt.find("routines-form-bot-content").is_some());
        rt.update(|s, _| s.bots[1]["hidden"] = json!(true));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("routines-form-bot-content").is_none());
        rt.update(|s, _| {
            s.bots[0]["hidden"] = json!(true);
            s.bots[1]["hidden"] = json!(false);
        });
        rt.frame(0.);
        assert_eq!(rt.state.routines.form.as_ref().unwrap().bot_id, "bot-a");
        assert!(rt.find("routines-form-bot-trigger").is_some());
        assert!(build_body_for(&rt.state, rt.state.routines.form.as_ref().unwrap()).is_err());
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
        assert!(rt.find("routines-failing-badge").is_none());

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
        tap(&mut rt, "routine-more-r-daily-trigger");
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
        tap(&mut rt, "routine-more-r-daily-trigger");
        tap(&mut rt, "routines-delete-r-daily");
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("routines-delete-confirm").is_some());
        // The page behind the question is still drawn, but a press there only puts the question away.
        tap(&mut rt, "routine-more-r-daily-trigger");
        assert!(rt.find("routines-run-r-daily").is_none());
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("routines-delete-confirm").is_none());
        tap(&mut rt, "routine-more-r-daily-trigger");
        tap(&mut rt, "routines-delete-r-daily");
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
        assert!(rt.state.composer.focused);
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
        tap(&mut rt, "routine-more-r-daily-trigger");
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
    fn no_routine_bot_is_explained_without_hover() {
        let mut s = sample_state();
        s.bots
            .retain(|bot| bot["members"].is_array() || !bot["special"].is_null());
        let mut rt = Runtime::new(s, render, (360., 800.), Env::new(false, 1.));
        let reason = tr("暂无可创建定时任务的 Bot");
        let explained = |rt: &mut Runtime<State>| {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_ref() == Some(&reason))
        };
        assert!(explained(&mut rt));
        assert!(rt.find("routines-card-r-daily").is_some());
        rt.update(|s, _| {
            s.panel_cache.insert(PATH.into(), json!({"routines":[]}));
        });
        assert!(explained(&mut rt));
        rt.update(|s, _| s.bots.push(json!({"id":"bot-a", "name":"小助"})));
        assert!(!explained(&mut rt));
        tap(&mut rt, "routines-new");
        assert!(rt.state.routines.form.is_some());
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
    fn jump_to_bot_validates_target_and_closes_stage() {
        let mut s = sample_state();
        s.bots
            .push(json!({"id": "bot-hidden", "name": "隐藏", "hidden": true}));
        s.selected = Some("bot-b".into());
        s.stage.open = Some(crate::view::stage::COMPANY);

        // Missing, room, and hidden bots fail safely without changing selection or closing panel.
        for bad in ["", "deleted-bot", "room-1", "bot-hidden"] {
            s.error = None;
            assert!(!jump_to_bot(&mut s, bad, Some("t-x")));
            assert!(s.error.is_some());
            assert_eq!(s.selected.as_deref(), Some("bot-b"));
            assert_eq!(s.panel.as_deref(), Some(PAGE));
        }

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
    fn bot_picker_disambiguates_duplicate_names_and_guards_stale_selection() {
        let mut s = sample_state();
        s.bots = vec![
            json!({"id": "dup-1", "name": "助手"}),
            json!({"id": "dup-2", "name": "助手"}),
            json!({"id": "cat", "name": "小猫", "special": "cat"}),
        ];

        let ids: Vec<&str> = eligible_bots(&s)
            .into_iter()
            .filter_map(|b| b["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["dup-1", "dup-2"]);

        // Duplicate display names are disambiguated so every bot is selectable.
        let choices = bot_picker_choices(&s);
        assert_eq!(choices[0].0, "dup-1");
        assert_eq!(choices[1].0, "dup-2");
        assert_ne!(choices[0].1, choices[1].1);

        // Stale form.bot_id shows placeholder prompt and blocks submit.
        let mut form = RoutineForm::new("stale-bot".into(), false);
        form.name = TextEdit::new("每日检查");
        form.prompt = TextEdit::new("检查");
        form.mode = ScheduleMode::Daily;
        s.routines.form = Some(form);
        let mut rt = Runtime::new(s, render, (760.0, 1200.0), Env::new(false, 1.0));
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
            json!({"id": "bot-b", "name": "助手二"}),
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

        // Picking another bot closes the menu and updates bot_id while preserving mode.
        tap(&mut rt, "option1");
        assert!(!crate::view::select_open(&rt.state, BOT_PICKER_KEY));
        let form = rt.state.routines.form.as_ref().expect("form stays open");
        assert_eq!(form.bot_id, "bot-b");
        assert_eq!(form.mode, ScheduleMode::Watch);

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
    fn a_blank_field_is_marked_when_create_is_pressed_and_schedule_errors_show_once() {
        let mut s = sample_state();
        let form = RoutineForm::new("bot-a".into(), false);
        s.routines.form = Some(form);

        let mut rt = Runtime::new(s, render, (360.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("routines-form-validation-hint").is_none());
        // Pressing the lit key goes to the first blank field, and sends nothing.
        tap(&mut rt, "routines-form-submit");
        let form = |rt: &Runtime<State>| rt.state.routines.form.clone().unwrap();
        assert!(form(&rt).name.focused && !form(&rt).prompt.focused);
        rt.update(|s, _| {
            s.routines.form.as_mut().unwrap().name = TextEdit::new("每日简报");
        });
        rt.frame(0.0);
        tap(&mut rt, "routines-form-submit");
        assert!(form(&rt).prompt.focused);
        assert!(rt.state.actions.is_empty() && rt.state.error.is_none());

        // An invalid schedule is marked beside its input only.
        rt.update(|s, _| {
            let f = s.routines.form.as_mut().unwrap();
            f.prompt = TextEdit::new("整理今日进展");
            f.mode = ScheduleMode::Custom;
            f.custom_cron = TextEdit::new("not-a-cron");
        });
        rt.frame(0.0);
        assert!(rt.find("routines-form-cron-error").is_some());
        assert!(rt.find("routines-schedule-preview").is_none());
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

    #[test]
    fn once_defaults_to_future_editing_omits_unchanged_trigger_and_byte_limits_match_server() {
        let mut fresh = RoutineForm::new("bot-a".into(), false);
        fresh.mode = ScheduleMode::Once;
        assert!(
            fresh.build_schedule().is_ok(),
            "new Once routine default date/time must be strictly in the future"
        );

        // Editing a past @once routine without changing date/time succeeds and omits `at`.
        let past_ts = Local::now().timestamp() - 86_400;
        let past_routine = json!({
            "id": "r-once-past",
            "bot_id": "bot-a",
            "name": "旧提醒",
            "schedule": "@once",
            "next_run_at": past_ts,
            "prompt": "提醒内容",
            "quiet": false
        });
        let mut edit = RoutineForm::from_routine(&past_routine);
        edit.name = TextEdit::new("旧提醒改名");
        assert!(edit.preview().is_ok());
        let body = edit.build_body().unwrap();
        assert_eq!(body["name"], "旧提醒改名");
        assert!(body.get("at").is_none());
        assert!(body.get("schedule").is_none());
        assert!(body.get("watch").is_none());

        // UTF-8 byte limits mirror server (100 bytes for name, 8000 bytes for prompt).
        edit.name = TextEdit::new("中".repeat(34)); // 102 UTF-8 bytes
        assert!(edit.build_body().is_err());
        edit.name = TextEdit::new("ok");
        edit.prompt = TextEdit::new("a".repeat(8001));
        assert!(edit.build_body().is_err());
    }

    #[test]
    fn a_routine_is_saved_in_the_time_zone_its_form_shows() {
        let mut s = sample_state();
        let filled = |mode| {
            let mut form = RoutineForm::new("bot-a".into(), false);
            form.name = TextEdit::new("早报");
            form.prompt = TextEdit::new("汇总");
            form.mode = mode;
            form
        };
        for supported in [true, false] {
            s.boot = json!({"node_capabilities":{"time_zones":supported}});
            let sent = |form: &RoutineForm| {
                let body = build_body_for(&s, form).unwrap();
                body.get("time_zone").cloned()
            };
            // An older host refuses a field it does not know.
            let device = crate::capabilities::device_zone()
                .filter(|_| supported)
                .map(Value::from);
            assert_eq!(sent(&filled(ScheduleMode::Daily)), device);
            assert_eq!(sent(&filled(ScheduleMode::Once)), device);
            assert_eq!(sent(&filled(ScheduleMode::Watch)), None);
            for zone in [None, Some("Asia/Tokyo"), Some("America/Bogota")] {
                let mut routine = json!({"id":"r","bot_id":"bot-a","name":"早报","prompt":"汇总",
                    "schedule":"0 9 * * *","next_run_at":1_900_000_000,"time_zone":zone});
                let mut form = RoutineForm::from_routine(&routine);
                form.quiet = true;
                assert_eq!(sent(&form), None);
                // Another hour is on the same clock, and the host keeps a zone it is not told.
                form.time = TextEdit::new("10:00");
                assert_eq!(sent(&form), device.clone().filter(|_| zone.is_none()));
                // A single time is typed, and shown, on this device's.
                form.mode = ScheduleMode::Once;
                assert_eq!(sent(&form), device);
                routine["schedule"] = "@once".into();
                let mut form = RoutineForm::from_routine(&routine);
                form.date = filled(ScheduleMode::Once).date;
                assert_eq!(sent(&form), device);
                form.mode = ScheduleMode::Daily;
                assert_eq!(sent(&form), device);
            }
        }
    }

    #[test]
    fn a_routine_on_another_clock_than_this_device_names_its_zone() {
        let device = crate::capabilities::device_zone();
        for zone in ["Asia/Tokyo", "America/Bogota"] {
            let other = Some(zone).filter(|zone| device.as_deref() != Some(zone));
            let named = |schedule: &str| match other {
                Some(zone) => format!("{schedule} {zone}"),
                None => schedule.to_owned(),
            };
            let mut routine = json!({"id":"r","bot_id":"bot-a","name":"早报","prompt":"汇总",
                "schedule":"0 9 * * *","next_run_at":1_900_000_000,"time_zone":zone});
            assert_eq!(shared::schedule_summary(&routine), named("每天 9:00"));
            let mut form = RoutineForm::from_routine(&routine);
            assert_eq!(form.preview().unwrap().as_deref(), other);
            form.mode = ScheduleMode::Custom;
            form.custom_cron = TextEdit::new("0 9 1 * *");
            assert_eq!(form.preview().unwrap(), Some(named("每月 1 日 9:00")));
            // When a single run is due is told on this device's clock.
            form.mode = ScheduleMode::Once;
            assert_eq!(form.preview().unwrap(), None);
            routine["schedule"] = "@once".into();
            assert!(!shared::schedule_summary(&routine).contains(zone));
            let form = RoutineForm::from_routine(&routine);
            assert_eq!(form.preview().unwrap(), None);
        }
    }

    #[test]
    fn opening_routine_form_from_bot_settings_returns_on_cancel_and_save() {
        let mut s = sample_state();
        s.panel = Some("bot-settings".into());
        s.bot_details.bot = Some("bot-a".into());

        open_create(&mut s, Some("bot-a"));
        assert_eq!(s.panel.as_deref(), Some(PAGE));
        assert_eq!(
            s.routines
                .form
                .as_ref()
                .and_then(|f| f.return_to_bot.as_deref()),
            Some("bot-a")
        );
        close_form(&mut s);
        assert_eq!(s.panel.as_deref(), Some("bot-settings"));
        assert_eq!(
            s.bot_details.tab,
            Some(crate::view::bot_details::Tab::Routines)
        );

        // Saving via controller hook (close_bot_picker) also returns to bot-settings.
        let routine = json!({
            "id": "r-daily",
            "bot_id": "bot-a",
            "name": "早报",
            "schedule": "0 9 * * *",
            "prompt": "汇总",
            "quiet": false
        });
        open_edit(&mut s, &routine);
        crate::view::panels::open(&mut s, PAGE, Some(PATH));
        assert_eq!(s.panel.as_deref(), Some(PAGE));
        close_bot_picker(&mut s);
        s.routines.form = None;
        assert_eq!(s.panel.as_deref(), Some("bot-settings"));
        assert_eq!(
            s.bot_details.tab,
            Some(crate::view::bot_details::Tab::Routines)
        );
    }
}
