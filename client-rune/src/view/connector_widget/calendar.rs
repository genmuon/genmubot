//! One Google Calendar event as a detail card, plus a quick-create form over the window.
//! Opened by pressing an event row or `+` in the Calendar widget.
use super::card;
use super::*;
use crate::theme;
use crate::view::badge::{Tone, badge};
use crate::view::panels::{quiet_action, small_action, small_primary};
use crate::view::reader;
use crate::view::timeline::approvals::label as muted;
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use rune::TextEdit;

pub(crate) const CARD: &str = "calendar-card";
const EVENTS: &str = "/connector-widgets/calendar/events";
const RSVP: &str = "/connector-widgets/calendar/rsvp";
const MAX_HANDOFF_QUOTE_BYTES: usize = 4000;

#[derive(Default)]
pub(crate) struct Card {
    /// The widget it came from: `calendar` or `team-calendar`.
    pub(super) kind: &'static str,
    mode: Mode,
    calendar_id: Option<String>,
    /// Fallback target if an edit callback fires after leaving `Mode::Create`.
    sink: TextEdit,
    /// Pending write sent from this card instance.
    sent: bool,
    /// The RSVP status currently being submitted, if any.
    pending_rsvp: Option<String>,
    /// Confirmation message from the latest successful RSVP.
    status_notice: Option<String>,
    /// Server refusal or local validation error.
    pub(crate) error: Option<String>,
    error_is_local: bool,
}

impl Card {
    pub(super) fn has_active_preedit(&self) -> bool {
        self.sink.preedit().is_some()
            || matches!(&self.mode, Mode::Create(f) if f.fields().iter().any(|e| e.preedit().is_some()))
    }
}

#[derive(Default)]
enum Mode {
    #[default]
    Closed,
    Detail(Value),
    Create(Box<CreateForm>),
}

struct CreateForm {
    title: TextEdit,
    date: TextEdit,
    all_day: bool,
    start: TextEdit,
    end: TextEdit,
    place: TextEdit,
    description: TextEdit,
    /// Its fields as the form opened.
    began: [String; 6],
}

impl CreateForm {
    fn fields(&self) -> [&TextEdit; 6] {
        [
            &self.title,
            &self.date,
            &self.start,
            &self.end,
            &self.place,
            &self.description,
        ]
    }

    fn touched(&self) -> bool {
        self.all_day || self.fields().map(|f| &f.text) != self.began.each_ref()
    }

    fn default_now() -> Self {
        let now = Local::now();
        let h = now.hour();
        let (date, start, end) = if h >= 23 {
            (
                now.date_naive().succ_opt().unwrap_or(now.date_naive()),
                "09:00".into(),
                "10:00".into(),
            )
        } else {
            let end = if h + 2 < 24 {
                format!("{:02}:00", h + 2)
            } else {
                "23:59".into()
            };
            (now.date_naive(), format!("{:02}:00", h + 1), end)
        };
        let mut form = Self {
            title: TextEdit::new(""),
            date: TextEdit::new(date.format("%Y-%m-%d").to_string()),
            all_day: false,
            start: TextEdit::new(start),
            end: TextEdit::new(end),
            place: TextEdit::new(""),
            description: TextEdit::new(""),
            began: Default::default(),
        };
        form.began = form.fields().map(|f| f.text.clone());
        form
    }
}

pub(super) fn writes(path: &str) -> bool {
    matches!(super::route(path).1, EVENTS | RSVP)
}

fn writing(s: &State) -> bool {
    card::writing(s, writes)
}

fn put_away(s: &mut State) {
    let c = std::mem::take(&mut s.connector_widgets.calendar_card);
    if matches!(&c.mode, Mode::Create(form) if form.touched()) {
        s.connector_widgets.calendar_drafts.push(c);
    }
}

pub(crate) fn open(s: &mut State, kind: &'static str, event: &Value) {
    put_away(s);
    s.connector_widgets.calendar_card = Card {
        kind,
        mode: Mode::Detail(event.clone()),
        ..Card::default()
    };
    crate::view::popout::show(s, CARD);
}

pub(crate) fn create(s: &mut State, kind: &'static str) {
    put_away(s);
    let saving = writing(s);
    let calendar_id = s.connector_widgets.calendar_id[super::slot(kind)].clone();
    let kept = card::take_draft(&mut s.connector_widgets.calendar_drafts, |c| {
        c.kind == kind && c.calendar_id == calendar_id && !(saving && c.sent)
    });
    s.connector_widgets.calendar_card = kept.unwrap_or_else(|| Card {
        kind,
        calendar_id,
        mode: Mode::Create(Box::new(CreateForm::default_now())),
        ..Card::default()
    });
    crate::view::popout::show(s, CARD);
}

pub(crate) fn link(s: &State) -> Option<String> {
    match &s.connector_widgets.calendar_card.mode {
        Mode::Detail(event) => card::https_url(event, "url").map(str::to_owned),
        _ => None,
    }
}

pub(crate) fn close(s: &mut State) {
    if !writing(s) {
        put_away(s);
        if s.panel.as_deref() == Some(CARD) {
            s.panel = None;
        }
    }
}

fn discard(s: &mut State) {
    s.connector_widgets.calendar_card.mode = Mode::Closed;
    close(s);
}

fn non_primary(id: Option<&str>) -> Option<&str> {
    id.filter(|id| !id.is_empty() && *id != "primary")
}

fn send(s: &mut State, route_path: &str, body: Value, rsvp_status: Option<String>) {
    if !s.ready || writing(s) {
        return;
    }
    // Only one is out at a time: an answer that never came is not this one's.
    for d in &mut s.connector_widgets.calendar_drafts {
        d.sent = false;
    }
    let c = &mut s.connector_widgets.calendar_card;
    let kind = c.kind;
    c.sent = true;
    c.pending_rsvp = rsvp_status;
    c.error = None;
    c.error_is_local = false;
    c.status_notice = None;
    card::send_write(s, super::at(kind, route_path), body);
}

fn patch_event_rsvp(event: &mut Value, status: &str) {
    event["self_status"] = json!(status);
    if let Some(attendees) = event["attendees"].as_array_mut() {
        for a in attendees.iter_mut().filter(|a| a["self"] == true) {
            a["status"] = json!(status);
        }
    }
}

/// Handles replies from `POST .../connector-widgets/calendar/{events,rsvp}`.
pub(super) fn wrote(s: &mut State, path: &str, reply: Result<Value, String>) {
    let (slot, base) = super::route(path);
    let widget = ["calendar", "team-calendar"][slot];
    let c = &mut s.connector_widgets.calendar_card;
    if !c.sent || c.kind != widget {
        if card::settle_drafts(
            &mut s.connector_widgets.calendar_drafts,
            &mut s.error,
            |d| d.sent && d.kind == widget,
            |d, err| {
                d.sent = false;
                d.error = Some(err);
                d.error_is_local = false;
            },
            reply,
        ) {
            super::refresh(s, widget);
        }
        return;
    }
    c.sent = false;
    let pending_rsvp = c.pending_rsvp.take();
    let value = match reply {
        Ok(value) => value,
        Err(error) => {
            c.error = Some(error);
            c.error_is_local = false;
            return;
        }
    };
    if base != RSVP {
        discard(s);
        return super::refresh(s, widget);
    }
    let next_status = value["status"].as_str().map(str::to_owned).or(pending_rsvp);
    let event_id = match (&mut c.mode, next_status.as_deref()) {
        (Mode::Detail(ev), Some(status)) => {
            patch_event_rsvp(ev, status);
            ev.str_nonempty("id").map(str::to_owned)
        }
        _ => None,
    };
    c.status_notice = Some(tr("已更新回复状态。"));
    let shown: Vec<_> = std::iter::once(super::calendar_path(s, widget))
        .chain(super::live_week(s, widget))
        .collect();
    // The event can also be in a week or calendar that is not on screen: those are read again
    // when they are next shown.
    super::discard_paths(s, |path| {
        let (scope, base) = super::route(path);
        scope == slot && base.starts_with(super::CALENDAR) && !shown.iter().any(|p| p == path)
    });
    for week_path in shown {
        if let (Some(id), Some(status)) = (event_id.as_deref(), next_status.as_deref())
            && s.panel_cache.get(&week_path).is_some_and(|v| {
                v.list("events")
                    .iter()
                    .any(|e| e["id"].as_str() == Some(id))
            })
            && let Some(events) = s
                .panel_cache
                .get_mut(&week_path)
                .and_then(|v| v["events"].as_array_mut())
        {
            for ev in events.iter_mut().filter(|e| e["id"].as_str() == Some(id)) {
                patch_event_rsvp(ev, status);
            }
        }
        super::reload(s, week_path);
    }
}

/// The first and last day of an all-day event of several days. Google names the day after it.
pub(super) fn day_span(event: &Value) -> Option<(NaiveDate, NaiveDate)> {
    let day = |key: &str| NaiveDate::parse_from_str(event[key].as_str()?, "%Y-%m-%d").ok();
    let (first, last) = (day("start")?, day("end")?.pred_opt()?);
    (event["all_day"] == true && last > first).then_some((first, last))
}

fn format_event_time(event: &Value) -> String {
    let (start_s, end_s) = (
        event["start"].as_str().unwrap_or(""),
        event["end"].as_str().unwrap_or(""),
    );
    let day_wd = |d: NaiveDate| {
        format!(
            "{}\u{2003}{}",
            d.format("%Y-%m-%d"),
            super::weekday_label(d.weekday())
        )
    };
    if event["all_day"] == true {
        let head = match day_span(event) {
            Some((first, last)) => format!("{first} – {last}"),
            None => NaiveDate::parse_from_str(start_s, "%Y-%m-%d")
                .map(day_wd)
                .unwrap_or_else(|_| start_s.to_owned()),
        };
        return format!("{head} ({})", tr("全天"));
    }
    match (super::when(start_s), super::when(end_s)) {
        (Some(s), Some(e)) if s.date_naive() == e.date_naive() => format!(
            "{}\u{2003}{} – {}",
            day_wd(s.date_naive()),
            s.format("%H:%M"),
            e.format("%H:%M")
        ),
        (Some(s), Some(e)) => format!(
            "{} – {}",
            s.format("%Y-%m-%d %H:%M"),
            e.format("%Y-%m-%d %H:%M")
        ),
        (Some(s), None) => format!("{}\u{2003}{}", day_wd(s.date_naive()), s.format("%H:%M")),
        _ => start_s.to_owned(),
    }
}

fn rsvp_badge(k: &Kit, status: &str) -> Option<El> {
    let (label, tone) = match status {
        "declined" => ("已拒绝", Tone::Danger),
        "tentative" => ("待定", Tone::Warning),
        "accepted" => return None,
        _ => ("未回复", Tone::Plain),
    };
    Some(badge(tr(label), tone, k))
}

pub(super) fn event_title(event: &Value) -> String {
    card::non_empty_or(event["title"].as_str(), "（无标题）")
}

fn build_meeting_summary(event: &Value) -> String {
    let mut lines = vec![event_title(event)];
    let time = format_event_time(event);
    for (label, val) in [
        ("时间", time.as_str()),
        ("地点", event["place"].as_str().unwrap_or("")),
        (
            "会议链接",
            card::https_url(event, "meeting_url").unwrap_or(""),
        ),
        ("组织者", event["organizer"].as_str().unwrap_or("")),
    ] {
        if !val.trim().is_empty() {
            lines.push(format!("{}: {val}", tr(label)));
        }
    }
    let names: Vec<_> = event
        .list("attendees")
        .iter()
        .filter_map(|a| a.str_nonempty("name").or_else(|| a.str_nonempty("email")))
        .collect();
    if !names.is_empty() {
        lines.push(format!("{}: {}", tr("参与者"), names.join(", ")));
    }
    if let Some(desc) = event.str_nonempty("description") {
        lines.extend([String::new(), desc.to_owned()]);
    }
    lines.join("\n")
}

fn handoff_event(s: &mut State) {
    let (kind, event) = match &s.connector_widgets.calendar_card.mode {
        Mode::Detail(event) => (s.connector_widgets.calendar_card.kind, event.clone()),
        _ => return,
    };
    let Some((bot_id, thread_id)) = super::preferred_bot(s, kind) else {
        return;
    };
    let quote_name = card::non_empty_or(event["title"].as_str(), "Google 日历");
    let quote_text = build_meeting_summary(&event);
    let prompt = tr("请帮我准备这场会议，整理议程要点和需要确认的问题。");
    card::handoff_note(
        s,
        (&bot_id, thread_id.as_deref()),
        (quote_name, &quote_text, MAX_HANDOFF_QUOTE_BYTES),
        &prompt,
        close,
    );
}

fn build_create_payload(form: &CreateForm, calendar_id: Option<&str>) -> Result<Value, String> {
    let title = form.title.text.trim();
    if title.is_empty() {
        return Err(tr("请填写日程标题。"));
    }
    let date = NaiveDate::parse_from_str(form.date.text.trim(), "%Y-%m-%d")
        .map_err(|_| tr("日期格式应为 YYYY-MM-DD。"))?;
    let (start, end) = if form.all_day {
        let next = date.succ_opt().unwrap_or(date);
        (
            date.format("%Y-%m-%d").to_string(),
            next.format("%Y-%m-%d").to_string(),
        )
    } else {
        let parse_t = |s: &str| {
            NaiveTime::parse_from_str(s.trim(), "%H:%M").map_err(|_| tr("时间格式应为 HH:MM。"))
        };
        let (start_t, end_t) = (parse_t(&form.start.text)?, parse_t(&form.end.text)?);
        if end_t <= start_t {
            return Err(tr("结束时间必须晚于开始时间。"));
        }
        let to_rfc3339 = |t: NaiveTime| {
            let ndt = NaiveDateTime::new(date, t);
            Local
                .from_local_datetime(&ndt)
                .earliest()
                .or_else(|| Local.from_local_datetime(&ndt).latest())
                .map(|dt| dt.to_rfc3339())
                .ok_or_else(|| tr("无法解析本地时间。"))
        };
        (to_rfc3339(start_t)?, to_rfc3339(end_t)?)
    };
    let mut body = json!({"title": title, "start": start, "end": end, "all_day": form.all_day});
    for (k, v) in [
        ("calendar_id", non_primary(calendar_id)),
        (
            "place",
            Some(form.place.text.trim()).filter(|v| !v.is_empty()),
        ),
        (
            "description",
            Some(form.description.text.trim()).filter(|v| !v.is_empty()),
        ),
    ] {
        if let Some(v) = v {
            body[k] = json!(v);
        }
    }
    Ok(body)
}

fn submit_create(s: &mut State) {
    let c = &s.connector_widgets.calendar_card;
    let Mode::Create(form) = &c.mode else {
        return;
    };
    if form.title.text.trim().is_empty() {
        return super::super::field::ask_for(s, "calendar-create-title", |s| {
            edit_form(s, |f| &mut f.title)
        });
    }
    if form.date.text.trim().is_empty() {
        return super::super::field::ask_for(s, "calendar-create-date", |s| {
            edit_form(s, |f| &mut f.date)
        });
    }
    if !form.all_day && form.start.text.trim().is_empty() {
        return super::super::field::ask_for(s, "calendar-create-start", |s| {
            edit_form(s, |f| &mut f.start)
        });
    }
    if !form.all_day && form.end.text.trim().is_empty() {
        return super::super::field::ask_for(s, "calendar-create-end", |s| {
            edit_form(s, |f| &mut f.end)
        });
    }
    match build_create_payload(form, c.calendar_id.as_deref()) {
        Ok(body) => send(s, EVENTS, body, None),
        Err(error) => {
            s.connector_widgets.calendar_card.error = Some(error);
            s.connector_widgets.calendar_card.error_is_local = true;
        }
    }
}

fn submit_rsvp(s: &mut State, status: &'static str) {
    let c = &s.connector_widgets.calendar_card;
    let Mode::Detail(event) = &c.mode else {
        return;
    };
    let Some(event_id) = event.str_nonempty("id") else {
        return;
    };
    let cal_id = event
        .str_nonempty("calendar_id")
        .or_else(|| s.connector_widgets.calendar_id[super::slot(c.kind)].as_deref());
    let mut body = json!({"event_id": event_id, "status": status});
    if let Some(cal_id) = non_primary(cal_id) {
        body["calendar_id"] = json!(cal_id);
    }
    send(s, RSVP, body, Some(status.to_owned()));
}

fn edit_form(s: &mut State, f: fn(&mut CreateForm) -> &mut TextEdit) -> &mut TextEdit {
    let c = &mut s.connector_widgets.calendar_card;
    match &mut c.mode {
        Mode::Create(form) => f(form),
        _ => &mut c.sink,
    }
}

fn labeled(k: &Kit, label: &str, optional: bool, control: El) -> El {
    super::super::field::field(k, tr(label), optional, control)
}

fn form_field(
    s: &State,
    k: &Kit,
    (key, label, placeholder): (&'static str, &str, &str),
    optional: bool,
    edit: &TextEdit,
    blocked: bool,
    accessor: fn(&mut CreateForm) -> &mut TextEdit,
) -> El {
    let placeholder_text = if placeholder.is_empty() {
        String::new()
    } else {
        tr(placeholder)
    };
    let input = TextInput::new(edit)
        .label(tr(label))
        .placeholder(placeholder_text)
        .width(None)
        .height(32.0)
        .disabled(blocked)
        .on_edit(move |s: &mut State| edit_form(s, accessor))
        .on_submit(|s: &mut State, _| submit_create(s))
        .plain()
        .build(k);
    let state = super::super::field::state(s, key, edit).disabled(blocked);
    labeled(
        k,
        label,
        optional,
        theme::well_state(k, input, state).key(key),
    )
}

fn detail_body(s: &State, k: &Kit, c: &Card, event: &Value) -> El {
    let blocked = writing(s) || !s.ready;
    let mut body = card::v(12.0).key("calendar-detail-body");
    let rows: Vec<_> = [
        ("时间", format_event_time(event)),
        ("地点", event["place"].as_str().unwrap_or("").to_owned()),
        (
            "组织者",
            event["organizer"].as_str().unwrap_or("").to_owned(),
        ),
    ]
    .into_iter()
    .filter(|(_, v)| !v.trim().is_empty())
    .map(|(l, v)| reader::fact(k, l, reader::value(k, v)))
    .collect();
    if !rows.is_empty() {
        body = body.child(super::super::grouped(k, rows).key("calendar-facts"));
    }
    let meeting_url = card::https_url(event, "meeting_url").map(str::to_owned);
    let has_bot = super::preferred_bot(s, c.kind).is_some();
    if meeting_url.is_some() || has_bot {
        body = body.child(
            card::wrap_row(8.0)
                .children(meeting_url.map(|url| {
                    small_primary(
                        k,
                        "calendar-join-meeting",
                        "加入会议",
                        false,
                        move |s| s.dispatch(Action::OpenUrl(url.clone())),
                    )
                }))
                .children(has_bot.then(|| {
                    small_action(
                        k,
                        "calendar-handoff-bot",
                        "交给 Bot 准备会议",
                        !s.ready,
                        handoff_event,
                    )
                })),
        );
    }
    if event.str_nonempty("id").is_some()
        && let Some(self_status) = event.str_nonempty("self_status")
    {
        let options = [
            ("accepted", "calendar-rsvp-accepted", tr("接受")),
            ("tentative", "calendar-rsvp-tentative", tr("待定")),
            ("declined", "calendar-rsvp-declined", tr("拒绝")),
        ];
        let win_w = crate::view::island_dock::window_width(s);
        let sheet_room = if win_w > 0.0 {
            let side = if win_w < 480.0 { 12.0 } else { reader::SIDE };
            (win_w.min(640.0) - 2.0 * side - 40.0).max(120.0)
        } else {
            360.0
        };
        let need = crate::view::tabs::text_width(k, options.iter().map(|(_, _, l)| l.as_str()));
        let rsvp_sheet = if need > sheet_room {
            use crate::view::choice_group::{Choice, ChoiceGroup};
            let group = options.into_iter().fold(
                ChoiceGroup::new("calendar-rsvp-strip", tr("回复邀请")).disabled(blocked),
                |g, (status, key, label)| {
                    g.choice(
                        Choice::new(key, label, self_status == status, move |s| {
                            submit_rsvp(s, status);
                        })
                        .disabled(blocked),
                    )
                },
            );
            card::sheet(k)
                .gap(8.0)
                .child(muted(tr("回复邀请"), k))
                .child(group.build(k))
        } else {
            let strip = card::choice_strip(
                k,
                "calendar-rsvp-strip",
                "回复邀请",
                None,
                options.into_iter().map(|(status, key, label)| {
                    (
                        key.to_owned(),
                        label,
                        self_status == status,
                        blocked,
                        move |s: &mut State| submit_rsvp(s, status),
                    )
                }),
            );
            card::sheet(k).child(
                card::wrap_row(8.0)
                    .child(muted(tr("回复邀请"), k))
                    .child(strip),
            )
        };
        body = body.child(rsvp_sheet);
    }
    let attendees = event.list("attendees");
    if !attendees.is_empty() {
        let items = attendees.iter().map(|a| {
            let name = a
                .str_nonempty("name")
                .unwrap_or_else(|| a["email"].as_str().unwrap_or(""));
            let display = if a["self"] == true {
                format!("{name} ({})", tr("自己"))
            } else {
                name.to_owned()
            };
            card::h(8.0)
                .min_h(28.0)
                .child(card::wrap_text(
                    display,
                    font(k, 13.0, 400.0),
                    k.c.text_base,
                ))
                .children(rsvp_badge(k, a["status"].as_str().unwrap_or("needsAction")))
        });
        body = body.child(card::hairlined(
            k,
            card::sheet(k)
                .gap(4.0)
                .child(card::heading(k, tr("参与者"))),
            items,
        ));
    }
    if let Some(desc) = event.str_nonempty("description") {
        body = body.child(
            card::sheet(k)
                .gap(6.0)
                .child(card::heading(k, tr("日程说明")))
                .child(super::super::markdown::render(s, desc, false, 13.0, k)),
        );
    }
    body
}

fn create_body(s: &State, k: &Kit, form: &CreateForm) -> El {
    let busy = writing(s);
    let blocked = busy || !s.ready;
    let c = &s.connector_widgets.calendar_card;
    let field = |spec, optional, edit, acc| form_field(s, k, spec, optional, edit, busy, acc);
    let mut fields: Vec<El> = non_primary(c.calendar_id.as_deref())
        .map(|cid| {
            let name = s.connector_widgets.calendar_list[super::slot(c.kind)]
                .iter()
                .find(|cal| cal["id"].as_str() == Some(cid))
                .and_then(|cal| cal.str_nonempty("name"))
                .unwrap_or(cid);
            card::h(6.0)
                .key("calendar-create-target")
                .child(muted(tr("日历"), k))
                .child(card::wrap_text(name, font(k, 12.0, 500.0), k.c.text_base))
        })
        .into_iter()
        .collect();
    fields.extend([
        field(
            ("calendar-create-title", "标题", "输入日程标题"),
            false,
            &form.title,
            |f| &mut f.title,
        ),
        field(
            ("calendar-create-date", "日期", "YYYY-MM-DD"),
            false,
            &form.date,
            |f| &mut f.date,
        ),
        labeled(
            k,
            "全天",
            false,
            row().w_full().min_h(32.0).center_y().child(
                theme::Toggle::new(form.all_day)
                    .label(tr("全天"))
                    .hide_label()
                    .disabled(blocked)
                    .on_toggle(|s: &mut State| {
                        if let Mode::Create(form) = &mut s.connector_widgets.calendar_card.mode {
                            form.all_day = !form.all_day;
                        }
                    })
                    .build(k)
                    .key("calendar-create-all-day"),
            ),
        ),
    ]);
    if !form.all_day {
        fields.extend([
            field(
                ("calendar-create-start", "开始时间", "HH:MM"),
                false,
                &form.start,
                |f| &mut f.start,
            ),
            field(
                ("calendar-create-end", "结束时间", "HH:MM"),
                false,
                &form.end,
                |f| &mut f.end,
            ),
        ]);
    }
    fields.extend([
        field(
            ("calendar-create-place", "地点", ""),
            true,
            &form.place,
            |f| &mut f.place,
        ),
        labeled(
            k,
            "说明",
            true,
            crate::view::parts::Textarea::new(&form.description)
                .label(tr("说明"))
                .placeholder(String::new())
                .rows(2)
                .disabled(busy)
                .on_edit(|s: &mut State| edit_form(s, |f| &mut f.description))
                .build(k)
                .key("calendar-create-description")
                .w_full(),
        ),
        row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .justify_end()
            .child(quiet_action(
                k,
                "calendar-create-cancel",
                "取消",
                busy,
                discard,
            ))
            .child(small_primary(
                k,
                "calendar-create-submit",
                "创建日程",
                blocked,
                submit_create,
            )),
    ]);
    card::hairlined(
        k,
        theme::card(k)
            .padding(10.0)
            .key("calendar-create-body")
            .w_full()
            .gap(4.5),
        fields,
    )
}

pub(crate) fn preferred_size(s: &State) -> [f32; 2] {
    let Mode::Detail(event) = &s.connector_widgets.calendar_card.mode else {
        return [520.0, 516.0];
    };
    let has = |key| event.str_nonempty(key).is_some();
    let guests = event.list("attendees").len();
    let h = 180.0
        + if has("place") { 36.0 } else { 0.0 }
        + if has("organizer") { 36.0 } else { 0.0 }
        + if has("id") && has("self_status") {
            64.0
        } else {
            0.0
        }
        + if has("description") { 160.0 } else { 0.0 }
        + if guests > 0 {
            64.0 + 36.0 * guests.min(8) as f32
        } else {
            0.0
        };
    [520.0, h.min(680.0)]
}

pub(crate) fn card(s: &State, k: &Kit) -> El {
    let c = &s.connector_widgets.calendar_card;
    let (title, open_url) = match &c.mode {
        Mode::Detail(ev) => (
            event_title(ev),
            card::https_url(ev, "url").map(str::to_owned),
        ),
        Mode::Create(_) => (tr("新建日程"), None),
        Mode::Closed => (tr("Google 日历"), None),
    };
    let open_action = open_url.map(|url| {
        let glyph = super::super::panels::connections::brands::glyph("calendar")
            .unwrap_or(&icons::CALENDAR_DAYS);
        card::open_url_btn(k, "calendar-card-open", "在 Google 日历打开", glyph, url)
    });
    let banner = c
        .error
        .as_deref()
        .map(|e| {
            if c.error_is_local {
                notice::validation(k, e)
            } else {
                notice::danger(k, e)
            }
        })
        .or_else(|| c.status_notice.as_deref().map(|m| notice::success(k, m)));
    let body = match &c.mode {
        Mode::Detail(ev) => detail_body(s, k, c, ev),
        Mode::Create(form) => create_body(s, k, form),
        Mode::Closed => col(),
    };
    card::shell(
        s,
        k,
        ("calendar-card", title, false),
        open_action,
        (writing(s), close),
        None,
        card::v(10.0).children(banner).child(body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_calendar_save_only_updates_its_original_draft() {
        for (reply, expected) in [
            (Err("offline".to_owned()), "pending"),
            (Ok(json!({"error":"offline"})), "pending"),
            (Ok(json!({"event":{"id":"done"}})), ""),
        ] {
            let mut s = State {
                ready: true,
                ..State::default()
            };
            create(&mut s, "calendar");
            let Mode::Create(form) = &mut s.connector_widgets.calendar_card.mode else {
                panic!()
            };
            form.title = TextEdit::new("pending");
            form.all_day = true;
            submit_create(&mut s);
            s.connector_widgets.calendar_id[0] = Some("other".into());
            create(&mut s, "calendar");
            super::super::answer(&mut s, EVENTS.into(), reply);
            assert!(s.connector_widgets.calendar_card.error.is_none());
            assert_eq!(s.panel.as_deref(), Some(CARD));
            s.connector_widgets.calendar_id[0] = None;
            create(&mut s, "calendar");
            let draft = &s.connector_widgets.calendar_card;
            assert!(matches!(&draft.mode,Mode::Create(form) if form.title.text == expected));
            assert_eq!(draft.error.is_some(), !expected.is_empty());
        }
    }

    #[test]
    fn a_refused_reply_to_an_invitation_is_said_after_its_card_went_away() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        open(&mut s, "calendar", &json!({"id": "first"}));
        send(&mut s, RSVP, json!({}), Some("accepted".into()));
        open(&mut s, "calendar", &json!({"id": "second"}));
        super::super::answer(&mut s, RSVP.into(), Err("refused".into()));
        assert_eq!(s.error.as_deref(), Some("refused"));
        assert!(s.connector_widgets.calendar_card.error.is_none());
    }

    #[test]
    fn an_all_day_event_of_several_days_says_its_last_day() {
        let event = |end: Value| json!({"title": "Holiday", "start": "2026-12-24", "end": end, "all_day": true});
        // Google names the day after the last one.
        let holiday = event(json!("2026-12-29"));
        let whole = tr("全天");
        assert_eq!(
            format_event_time(&holiday),
            format!("2026-12-24 – 2026-12-28 ({whole})")
        );
        let row = |event: Value| {
            super::super::day_cards(&json!({"events": [event]}), "calendar")[0].to_string()
        };
        assert!(row(holiday).contains("12-24 – 12-28"));
        for end in [json!("2026-12-25"), Value::Null] {
            let day = super::super::weekday_label(chrono::Weekday::Thu);
            assert_eq!(
                format_event_time(&event(end.clone())),
                format!("2026-12-24\u{2003}{day} ({whole})")
            );
            assert!(row(event(end)).contains(&whole));
        }
    }

    #[test]
    fn calendar_drafts_follow_the_selected_calendar_until_cancelled() {
        let mut s = State::default();
        create(&mut s, "calendar");
        let Mode::Create(f) = &mut s.connector_widgets.calendar_card.mode else {
            panic!()
        };
        f.title = TextEdit::new("pending");
        close(&mut s);
        s.connector_widgets.calendar_id[0] = Some("work".into());
        create(&mut s, "calendar");
        assert!(
            matches!(&s.connector_widgets.calendar_card.mode, Mode::Create(f) if f.title.text.is_empty())
        );
        s.connector_widgets.calendar_id[0] = None;
        create(&mut s, "calendar");
        assert!(
            matches!(&s.connector_widgets.calendar_card.mode, Mode::Create(f) if f.title.text == "pending")
        );
        discard(&mut s);
        create(&mut s, "calendar");
        assert!(
            matches!(&s.connector_widgets.calendar_card.mode, Mode::Create(f) if f.title.text.is_empty())
        );
    }

    #[test]
    fn calendar_write_routes_match_personal_and_team_scopes() {
        for path in [
            "/connector-widgets/calendar/events",
            "/connector-widgets/calendar/rsvp",
            "/team/connector-widgets/calendar/events",
            "/team/connector-widgets/calendar/rsvp",
        ] {
            assert!(writes(path), "{path}");
            assert!(super::super::reads(path), "{path}");
        }
        assert!(!writes("/connector-widgets/calendar"));
        assert!(!writes("/connector-widgets/calendar?week_offset=1"));
    }

    #[test]
    fn calendar_marks_the_first_missing_date_or_time() {
        for (date, start, key, index) in [
            (" ", "", "calendar-create-date", 1),
            ("2026-04-10", " ", "calendar-create-start", 2),
            ("2026-04-10", "09:00", "calendar-create-end", 3),
        ] {
            let mut s = State {
                ready: true,
                ..State::default()
            };
            create(&mut s, "calendar");
            let Mode::Create(form) = &mut s.connector_widgets.calendar_card.mode else {
                panic!()
            };
            form.title = TextEdit::new("Review");
            form.date = TextEdit::new(date);
            form.start = TextEdit::new(start);
            form.end = TextEdit::new("");
            submit_create(&mut s);
            let Mode::Create(form) = &s.connector_widgets.calendar_card.mode else {
                panic!()
            };
            assert!(crate::view::field::marked(&s, key, form.fields()[index]));
            assert!(!writing(&s));

            let Mode::Create(form) = &mut s.connector_widgets.calendar_card.mode else {
                unreachable!()
            };
            form.date = TextEdit::new("2026-04-10");
            form.all_day = true;
            submit_create(&mut s);
            assert!(writing(&s));
        }
    }

    #[test]
    fn create_payload_validates_all_day_timed_and_invalid_inputs() {
        let mut form = CreateForm::default_now();
        form.title = TextEdit::new("");
        assert!(build_create_payload(&form, None).is_err());

        form.title = TextEdit::new("产品周会");
        form.date = TextEdit::new("2026-04-10");
        form.all_day = true;
        let payload = build_create_payload(&form, Some("work@example.com")).unwrap();
        assert_eq!(payload["title"], "产品周会");
        assert_eq!(payload["start"], "2026-04-10");
        assert_eq!(payload["end"], "2026-04-11");
        assert_eq!(payload["all_day"], true);
        assert_eq!(payload["calendar_id"], "work@example.com");

        form.all_day = false;
        form.start = TextEdit::new("14:00");
        form.end = TextEdit::new("13:00");
        assert!(build_create_payload(&form, None).is_err());

        form.end = TextEdit::new("15:30");
        form.place = TextEdit::new("3F 会议室");
        let timed = build_create_payload(&form, Some("primary")).unwrap();
        assert_eq!(timed["all_day"], false);
        assert_eq!(timed["place"], "3F 会议室");
        assert!(timed.get("calendar_id").is_none());
        assert!(
            timed["start"]
                .as_str()
                .unwrap()
                .contains("2026-04-10T14:00")
        );
        assert!(timed["end"].as_str().unwrap().contains("2026-04-10T15:30"));
    }

    #[test]
    fn detail_card_renders_join_rsvp_attendees_and_handles_rsvp_reply() {
        let mut s = State {
            ready: true,
            bots: vec![json!({"id": "b1", "name": "助手", "main": true})],
            selected: Some("b1".into()),
            ..State::default()
        };
        let event = json!({
            "id": "evt-1",
            "calendar_id": "primary",
            "title": "架构评审",
            "start": "2026-04-10T10:00:00Z",
            "end": "2026-04-10T11:00:00Z",
            "all_day": false,
            "place": "Zoom",
            "url": "https://calendar.google.com/event?eid=evt-1",
            "meeting_url": "https://meet.google.com/abc-defg-hij",
            "organizer": "Alice",
            "self_status": "needsAction",
            "description": "讨论 Q2 路线图",
            "attendees": [
                {"name": "Alice", "email": "alice@example.com", "status": "accepted", "self": false},
                {"name": "Bob", "email": "bob@example.com", "status": "needsAction", "self": true}
            ]
        });
        open(&mut s, "calendar", &event);
        assert_eq!(s.panel.as_deref(), Some(CARD));

        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (680.0, 560.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("calendar-join-meeting").is_some());
        assert!(rt.find("calendar-handoff-bot").is_some());
        assert!(rt.find("calendar-rsvp-accepted").is_some());

        // Click Join Meeting -> OpenUrl(meeting_url).
        let (jx, jy) = rt.find("calendar-join-meeting").unwrap();
        rt.pointer_down(jx, jy);
        rt.pointer_up(jx, jy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::OpenUrl(url)) if url == "https://meet.google.com/abc-defg-hij"
        ));

        // Click Accept RSVP -> ConnectorWrite to /connector-widgets/calendar/rsvp.
        let (rx, ry) = rt.find("calendar-rsvp-accepted").unwrap();
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ConnectorWrite(path, body))
                if path == "/connector-widgets/calendar/rsvp"
                    && body["event_id"] == "evt-1"
                    && body["status"] == "accepted"
        ));

        // Answer RSVP -> updates self_status and self attendee status in-place.
        rt.update(|s, _| {
            super::super::answer(
                s,
                "/connector-widgets/calendar/rsvp".into(),
                Ok(json!({"ok": true, "status": "accepted"})),
            );
        });
        assert!(
            rt.state
                .connector_widgets
                .calendar_card
                .status_notice
                .is_some()
        );
        if let Mode::Detail(ev) = &rt.state.connector_widgets.calendar_card.mode {
            assert_eq!(ev["self_status"], "accepted");
            assert_eq!(ev["attendees"][1]["status"], "accepted");
        } else {
            panic!("expected Detail mode");
        }
    }

    #[test]
    fn create_card_submits_event_and_closes_on_success() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        create(&mut s, "team-calendar");
        if let Mode::Create(form) = &mut s.connector_widgets.calendar_card.mode {
            form.title = TextEdit::new("团队站会");
            form.date = TextEdit::new("2026-04-12");
            form.start = TextEdit::new("09:30");
            form.end = TextEdit::new("10:00");
        }
        submit_create(&mut s);
        assert!(matches!(
            s.actions.last(),
            Some(Action::ConnectorWrite(path, body))
                if path == "/team/connector-widgets/calendar/events" && body["title"] == "团队站会"
        ));
        super::super::answer(
            &mut s,
            "/team/connector-widgets/calendar/events".into(),
            Ok(json!({"event": {"id": "new-1"}})),
        );
        assert_eq!(s.panel, None);
    }

    #[test]
    fn rsvp_strip_hidden_for_solo_and_uninvited_shared_events_and_shown_when_invited() {
        let render = |event: Value| {
            let mut s = State {
                ready: true,
                ..State::default()
            };
            open(&mut s, "calendar", &event);
            let mut rt = rune::Runtime::new(
                s,
                |s, _| card(s, &crate::theme::kit(false)),
                (680.0, 560.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt
        };

        // Solo event (no attendees, no self_status): no RSVP strip.
        let solo = render(json!({
            "id": "evt-solo",
            "title": "专注时间",
            "attendees": [],
            "self_status": null
        }));
        assert!(solo.find("calendar-rsvp-strip").is_none());

        // Shared calendar event with other attendees where current user is not invited (self_status null): no RSVP strip.
        let uninvited = render(json!({
            "id": "evt-shared",
            "title": "同事 1:1",
            "attendees": [{"email": "alice@example.com", "status": "accepted"}],
            "self_status": null
        }));
        assert!(uninvited.find("calendar-rsvp-strip").is_none());

        // Event where current user is invited (non-empty self_status): RSVP strip shown.
        let invited = render(json!({
            "id": "evt-invited",
            "title": "周会",
            "attendees": [
                {"email": "alice@example.com", "status": "accepted"},
                {"email": "me@example.com", "self": true, "status": "needsAction"}
            ],
            "self_status": "needsAction"
        }));
        assert!(invited.find("calendar-rsvp-strip").is_some());
    }

    #[test]
    fn rsvp_patches_the_week_on_screen_and_reads_the_others_again_when_shown() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        let event = json!({
            "id": "evt-42",
            "title": "Design Review",
            "self_status": "needsAction",
            "attendees": [
                {"email": "me@example.com", "self": true, "status": "needsAction"}
            ]
        });
        let this_week = super::calendar_week_path(&s, "calendar", 0);
        let next_week = super::calendar_week_path(&s, "calendar", 1);
        s.panel_cache
            .insert(this_week.clone(), json!({"events": [event.clone()]}));
        s.panel_cache.insert(
            next_week.clone(),
            json!({"events": [{"id": "evt-next", "title": "Next Week"}]}),
        );
        let before_rev = s.panel_cache.revision(&this_week);

        open(&mut s, "calendar", &event);
        submit_rsvp(&mut s, "accepted");
        s.actions.clear();
        super::super::answer(
            &mut s,
            RSVP.into(),
            Ok(json!({"ok": true, "status": "accepted"})),
        );

        // Active week stays in cache with updated self_status and bumped revision.
        assert!(s.panel_cache.contains_key(&this_week));
        assert_ne!(s.panel_cache.revision(&this_week), before_rev);
        assert_eq!(
            s.panel_cache[&this_week]["events"][0]["self_status"],
            "accepted"
        );
        assert_eq!(
            s.panel_cache[&this_week]["events"][0]["attendees"][0]["status"],
            "accepted"
        );
        // An event can span two weeks: the other one is read again once it is shown, not now.
        assert!(!s.panel_cache.contains_key(&next_week));
        assert!(s.actions.iter().any(
            |a| matches!(a, Action::ReadPanel(p) if p == &super::super::past_memory(&this_week))
        ));
        assert!(
            !s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == &next_week))
        );
    }
}
