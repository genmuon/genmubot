//! One Google Calendar event as a detail card, plus a quick-create form over the window.
//! Opened by pressing an event row or `+` in the Calendar widget.
use super::*;
use crate::view::badge::{Tone, badge};
use crate::view::checkbox::Checkbox;
use crate::view::reader;
use crate::view::timeline::approvals::label as muted;
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use genmubot_client_core::i18n::t;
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
            || matches!(
                &self.mode,
                Mode::Create(form)
                    if form.title.preedit().is_some()
                        || form.date.preedit().is_some()
                        || form.start.preedit().is_some()
                        || form.end.preedit().is_some()
                        || form.place.preedit().is_some()
                        || form.description.preedit().is_some()
            )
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
        self.all_day || self.fields().map(|field| &field.text) != self.began.each_ref()
    }

    fn default_now() -> Self {
        let now = Local::now();
        let (date, start, end) = if now.hour() >= 23 {
            let tomorrow = now.date_naive().succ_opt().unwrap_or(now.date_naive());
            (
                tomorrow.format("%Y-%m-%d").to_string(),
                "09:00".to_owned(),
                "10:00".to_owned(),
            )
        } else {
            let start_h = now.hour() + 1;
            let end = if start_h + 1 < 24 {
                format!("{:02}:00", start_h + 1)
            } else {
                "23:59".to_owned()
            };
            (
                now.date_naive().format("%Y-%m-%d").to_string(),
                format!("{start_h:02}:00"),
                end,
            )
        };
        let mut form = Self {
            title: TextEdit::new(""),
            date: TextEdit::new(date),
            all_day: false,
            start: TextEdit::new(start),
            end: TextEdit::new(end),
            place: TextEdit::new(""),
            description: TextEdit::new(""),
            began: Default::default(),
        };
        form.began = form.fields().map(|field| field.text.clone());
        form
    }
}

/// Whether `path` is a Calendar write answered via `connector_widget::answer`.
pub(super) fn writes(path: &str) -> bool {
    matches!(super::route(path).1, EVENTS | RSVP)
}

fn writing(s: &State) -> bool {
    s.connector_widgets.reading.iter().any(|path| writes(path))
}

/// Takes the card away and keeps a new event that was begun.
fn put_away(s: &mut State) {
    let card = std::mem::take(&mut s.connector_widgets.calendar_card);
    if matches!(&card.mode, Mode::Create(form) if form.touched()) {
        s.connector_widgets.calendar_drafts.push(card);
    }
}

/// Opens an event's detail card.
pub(crate) fn open(s: &mut State, kind: &'static str, event: &Value) {
    put_away(s);
    s.connector_widgets.calendar_card = Card {
        kind,
        mode: Mode::Detail(event.clone()),
        ..Card::default()
    };
    crate::view::popout::show(s, CARD);
}

/// Opens the quick-create event card.
pub(crate) fn create(s: &mut State, kind: &'static str) {
    put_away(s);
    let saving = writing(s);
    let calendar_id = s.connector_widgets.calendar_id[super::slot(kind)].clone();
    let drafts = &mut s.connector_widgets.calendar_drafts;
    // One on its way to the calendar is not begun a second time.
    let kept = drafts
        .iter()
        .position(|card| {
            card.kind == kind && card.calendar_id == calendar_id && !(saving && card.sent)
        })
        .map(|i| drafts.remove(i));
    s.connector_widgets.calendar_card = kept.unwrap_or_else(|| Card {
        kind,
        calendar_id,
        mode: Mode::Create(Box::new(CreateForm::default_now())),
        ..Card::default()
    });
    crate::view::popout::show(s, CARD);
}

/// The open event's address in Google Calendar.
pub(crate) fn link(s: &State) -> Option<String> {
    match &s.connector_widgets.calendar_card.mode {
        Mode::Detail(event) => event["url"]
            .as_str()
            .filter(|url| url.starts_with("https://"))
            .map(str::to_owned),
        _ => None,
    }
}

pub(crate) fn close(s: &mut State) {
    if writing(s) {
        return;
    }
    put_away(s);
    if s.panel.as_deref() == Some(CARD) {
        s.panel = None;
    }
}

/// Closes the card and lets go of what was typed in it.
fn discard(s: &mut State) {
    s.connector_widgets.calendar_card.mode = Mode::Closed;
    close(s);
}

fn send(s: &mut State, route_path: &str, body: Value, rsvp_status: Option<String>) {
    if !s.ready || writing(s) {
        return;
    }
    // Only one is out at a time: an answer that never came is not this one's.
    for card in &mut s.connector_widgets.calendar_drafts {
        card.sent = false;
    }
    let kind = s.connector_widgets.calendar_card.kind;
    let card = &mut s.connector_widgets.calendar_card;
    card.sent = true;
    card.pending_rsvp = rsvp_status;
    card.error = None;
    card.error_is_local = false;
    card.status_notice = None;
    let path = super::at(kind, route_path);
    s.connector_widgets.reading.insert(path.clone());
    s.dispatch(Action::ConnectorWrite(path, body));
}

/// Handles replies from `POST .../connector-widgets/calendar/{events,rsvp}`.
pub(super) fn wrote(s: &mut State, path: &str, reply: Result<Value, String>) {
    let (slot, base) = super::route(path);
    let widget = ["calendar", "team-calendar"][slot];
    let card = &mut s.connector_widgets.calendar_card;
    if !card.sent || card.kind != widget {
        // A form put away since is kept only until its event is in the calendar.
        let drafts = &mut s.connector_widgets.calendar_drafts;
        match reply {
            Ok(_) => {
                drafts.retain(|card| !card.sent || card.kind != widget);
                super::refresh(s, widget);
            }
            Err(error) => {
                if let Some(card) = drafts
                    .iter_mut()
                    .find(|card| card.sent && card.kind == widget)
                {
                    card.sent = false;
                    card.error = Some(error);
                }
            }
        }
        return;
    }
    card.sent = false;
    let pending_rsvp = card.pending_rsvp.take();
    let value = match reply {
        Ok(value) => value,
        Err(error) => {
            card.error = Some(error);
            card.error_is_local = false;
            return;
        }
    };
    if base == RSVP {
        let next_status = value["status"].as_str().map(str::to_owned).or(pending_rsvp);
        if let (Mode::Detail(event), Some(status)) = (&mut card.mode, next_status) {
            event["self_status"] = json!(status);
            if let Some(attendees) = event["attendees"].as_array_mut() {
                for attendee in attendees {
                    if attendee["self"] == true {
                        attendee["status"] = json!(status);
                    }
                }
            }
        }
        card.status_notice = Some(tr("已更新回复状态。"));
        super::refresh(s, widget);
    } else {
        discard(s);
        super::refresh(s, widget);
    }
}

fn format_event_time(event: &Value) -> String {
    let start_str = event["start"].as_str().unwrap_or("");
    let end_str = event["end"].as_str().unwrap_or("");
    if event["all_day"] == true {
        if let Ok(d) = NaiveDate::parse_from_str(start_str, "%Y-%m-%d") {
            let weekday = super::weekday_label(d.weekday());
            return format!(
                "{}\u{2003}{} ({})",
                d.format("%Y-%m-%d"),
                weekday,
                tr("全天")
            );
        }
        return format!("{start_str} ({})", tr("全天"));
    }
    match (super::when(start_str), super::when(end_str)) {
        (Some(start), Some(end)) => {
            let weekday = super::weekday_label(start.weekday());
            if start.date_naive() == end.date_naive() {
                format!(
                    "{}\u{2003}{}\u{2003}{} – {}",
                    start.format("%Y-%m-%d"),
                    weekday,
                    start.format("%H:%M"),
                    end.format("%H:%M")
                )
            } else {
                format!(
                    "{} {} – {} {}",
                    start.format("%Y-%m-%d"),
                    start.format("%H:%M"),
                    end.format("%Y-%m-%d"),
                    end.format("%H:%M")
                )
            }
        }
        (Some(start), None) => format!(
            "{}\u{2003}{}\u{2003}{}",
            start.format("%Y-%m-%d"),
            super::weekday_label(start.weekday()),
            start.format("%H:%M")
        ),
        _ => start_str.to_owned(),
    }
}

fn rsvp_badge(k: &Kit, status: &str) -> El {
    let (label, tone) = match status {
        "accepted" => (tr("已接受"), Tone::Success),
        "declined" => (tr("已拒绝"), Tone::Danger),
        "tentative" => (tr("待定"), Tone::Warning),
        _ => (tr("未回复"), Tone::Plain),
    };
    badge(label, tone, k)
}

fn build_meeting_summary(event: &Value) -> String {
    let title = event["title"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .map_or_else(|| tr("（无标题）"), str::to_owned);
    let mut lines = vec![title];
    let time = format_event_time(event);
    if !time.is_empty() {
        lines.push(format!("{}: {time}", tr("时间")));
    }
    if let Some(place) = event["place"].as_str().filter(|p| !p.trim().is_empty()) {
        lines.push(format!("{}: {place}", tr("地点")));
    }
    if let Some(meeting_url) = event["meeting_url"]
        .as_str()
        .filter(|u| u.starts_with("https://"))
    {
        lines.push(format!("{}: {meeting_url}", tr("会议链接")));
    }
    if let Some(organizer) = event["organizer"].as_str().filter(|o| !o.trim().is_empty()) {
        lines.push(format!("{}: {organizer}", tr("组织者")));
    }
    if let Some(attendees) = event["attendees"].as_array().filter(|a| !a.is_empty()) {
        let names: Vec<String> = attendees
            .iter()
            .filter_map(|a| {
                a["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| a["email"].as_str().filter(|s| !s.trim().is_empty()))
                    .map(str::to_owned)
            })
            .collect();
        if !names.is_empty() {
            lines.push(format!("{}: {}", tr("参与者"), names.join(", ")));
        }
    }
    if let Some(desc) = event["description"]
        .as_str()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        lines.push(String::new());
        lines.push(desc.to_owned());
    }
    lines.join("\n")
}

fn handoff_event(s: &mut State) {
    let (kind, event) = {
        let card = &s.connector_widgets.calendar_card;
        let Mode::Detail(event) = &card.mode else {
            return;
        };
        (card.kind, event.clone())
    };
    let Some((bot_id, thread_id)) = super::preferred_bot(s, kind) else {
        return;
    };
    let quote_name = event["title"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .map_or_else(|| tr("Google 日历"), str::to_owned);
    let quote_text = build_meeting_summary(&event);
    let prompt = tr("请帮我准备这场会议，整理议程要点和需要确认的问题。");
    if !s.allow_chat_texts(&[&quote_text, &quote_name, &prompt]) {
        return;
    }
    close(s);
    s.select_bot_and_thread(&bot_id, thread_id.as_deref());
    if s.selected.as_deref() != Some(bot_id.as_str()) {
        return;
    }
    s.handoff_selection_note(
        quote_name,
        &quote_text,
        MAX_HANDOFF_QUOTE_BYTES,
        &prompt,
        true,
    );
}

fn build_create_payload(form: &CreateForm, calendar_id: Option<&str>) -> Result<Value, String> {
    let title = form.title.text.trim();
    if title.is_empty() {
        return Err(tr("请填写日程标题。"));
    }
    let date_str = form.date.text.trim();
    let date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
        .map_err(|_| tr("日期格式应为 YYYY-MM-DD。"))?;
    let (start, end) = if form.all_day {
        let next = date.succ_opt().unwrap_or(date);
        (
            date.format("%Y-%m-%d").to_string(),
            next.format("%Y-%m-%d").to_string(),
        )
    } else {
        let start_t = NaiveTime::parse_from_str(form.start.text.trim(), "%H:%M")
            .map_err(|_| tr("时间格式应为 HH:MM。"))?;
        let end_t = NaiveTime::parse_from_str(form.end.text.trim(), "%H:%M")
            .map_err(|_| tr("时间格式应为 HH:MM。"))?;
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
    let mut body = json!({
        "title": title,
        "start": start,
        "end": end,
        "all_day": form.all_day,
    });
    if let Some(cal_id) = calendar_id.filter(|id| !id.is_empty() && *id != "primary") {
        body["calendar_id"] = json!(cal_id);
    }
    let place = form.place.text.trim();
    if !place.is_empty() {
        body["place"] = json!(place);
    }
    let description = form.description.text.trim();
    if !description.is_empty() {
        body["description"] = json!(description);
    }
    Ok(body)
}

fn submit_create(s: &mut State) {
    let payload = {
        let card = &s.connector_widgets.calendar_card;
        let Mode::Create(form) = &card.mode else {
            return;
        };
        build_create_payload(form, card.calendar_id.as_deref())
    };
    match payload {
        Ok(body) => send(s, EVENTS, body, None),
        Err(error) => {
            s.connector_widgets.calendar_card.error = Some(error);
            s.connector_widgets.calendar_card.error_is_local = true;
        }
    }
}

fn submit_rsvp(s: &mut State, status: &'static str) {
    let body = {
        let card = &s.connector_widgets.calendar_card;
        let Mode::Detail(event) = &card.mode else {
            return;
        };
        let Some(event_id) = event.str_nonempty("id") else {
            return;
        };
        let cal_id = event
            .str_nonempty("calendar_id")
            .or_else(|| s.connector_widgets.calendar_id[super::slot(card.kind)].as_deref());
        let mut body = json!({
            "event_id": event_id,
            "status": status,
        });
        if let Some(cal_id) = cal_id.filter(|id| !id.is_empty() && *id != "primary") {
            body["calendar_id"] = json!(cal_id);
        }
        body
    };
    send(s, RSVP, body, Some(status.to_owned()));
}

fn sheet(k: &Kit) -> El {
    crate::theme::raise_on(k, col(), crate::theme::face_fill(k))
        .w_full()
        .px(12.0)
        .py(8.0)
        .radius(crate::theme::radius::MD)
}

fn form_field(
    k: &Kit,
    key: &'static str,
    label: &str,
    placeholder: &str,
    edit: &TextEdit,
    blocked: bool,
    accessor: fn(&mut CreateForm) -> &mut TextEdit,
) -> El {
    col()
        .w_full()
        .gap(4.0)
        .child(
            text(tr(label))
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_weak),
        )
        .child(
            crate::theme::well(
                k,
                TextInput::new(edit)
                    .label(tr(label))
                    .placeholder(tr(placeholder))
                    .width(None)
                    .height(32.0)
                    .disabled(blocked)
                    .on_edit(move |s: &mut State| {
                        let card = &mut s.connector_widgets.calendar_card;
                        match &mut card.mode {
                            Mode::Create(form) => accessor(form),
                            _ => &mut card.sink,
                        }
                    })
                    .on_submit(|s: &mut State, _| submit_create(s))
                    .plain()
                    .build(k),
                edit.focused,
            )
            .key(key),
        )
}

fn detail_body(s: &State, k: &Kit, card: &Card, event: &Value) -> El {
    let blocked = writing(s) || !s.ready;
    let mut body = col().key("calendar-detail-body").w_full().gap(12.0);

    let time = format_event_time(event);
    let place = event["place"].as_str().unwrap_or("").to_owned();
    let organizer = event["organizer"].as_str().unwrap_or("").to_owned();
    let rows: Vec<_> = [("时间", time), ("地点", place), ("组织者", organizer)]
        .into_iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(label, value)| reader::fact(k, label, reader::value(k, value)))
        .collect();
    if !rows.is_empty() {
        body = body.child(super::super::grouped(k, rows).key("calendar-facts"));
    }

    let meeting_url = event["meeting_url"]
        .as_str()
        .filter(|u| u.starts_with("https://"))
        .map(str::to_owned);
    let has_bot = super::preferred_bot(s, card.kind).is_some();

    if meeting_url.is_some() || has_bot {
        let mut actions = row().w_full().gap(8.0).center_y().flex_wrap();
        if let Some(url) = meeting_url {
            actions = actions.child(super::super::panels::small_primary(
                k,
                "calendar-join-meeting",
                "加入会议",
                false,
                move |s| s.dispatch(Action::OpenUrl(url.clone())),
            ));
        }
        if has_bot {
            actions = actions.child(super::super::panels::small_action(
                k,
                "calendar-handoff-bot",
                "交给 Bot 准备会议",
                !s.ready,
                handoff_event,
            ));
        }
        body = body.child(actions);
    }

    let attendees = event["attendees"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();

    if event["id"].as_str().is_some_and(|id| !id.is_empty())
        && let Some(self_status) = event.str_nonempty("self_status")
    {
        let mut strip = super::super::tabs::choices(k, "calendar-rsvp-strip", "回复邀请");
        for (status, key, label) in [
            ("accepted", "calendar-rsvp-accepted", "接受"),
            ("tentative", "calendar-rsvp-tentative", "待定"),
            ("declined", "calendar-rsvp-declined", "拒绝"),
        ] {
            strip = strip.child(super::super::tabs::choice_on(
                k,
                "calendar-rsvp-strip",
                key,
                &tr(label),
                self_status == status,
                blocked,
                move |s| submit_rsvp(s, status),
            ));
        }
        body = body.child(
            sheet(k).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(muted(tr("回复邀请"), k))
                    .child(strip),
            ),
        );
    }

    if !attendees.is_empty() {
        let heading = t("参与者 ({0})", &[&attendees.len().to_string()]);
        let mut list = sheet(k).gap(4.0);
        for (idx, attendee) in attendees.iter().enumerate() {
            if idx > 0 {
                list = list.child(crate::theme::hairline(k));
            }
            let email = attendee["email"].as_str().unwrap_or("");
            let name = attendee["name"]
                .as_str()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(email);
            let display = if attendee["self"] == true {
                format!("{name} ({})", tr("自己"))
            } else {
                name.to_owned()
            };
            let status = attendee["status"].as_str().unwrap_or("needsAction");
            list = list.child(
                row()
                    .w_full()
                    .min_h(28.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(display)
                            .font(font(k, 13.0, 400.0))
                            .color(k.c.text_base)
                            .wrap_anywhere()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(rsvp_badge(k, status)),
            );
        }
        body = body
            .child(
                text(heading)
                    .font(font(k, 12.0, 600.0))
                    .color(k.c.text_muted),
            )
            .child(list);
    }

    if let Some(desc) = event["description"]
        .as_str()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        body = body
            .child(
                text(tr("日程说明"))
                    .font(font(k, 12.0, 600.0))
                    .color(k.c.text_muted),
            )
            .child(sheet(k).child(super::super::markdown::render(s, desc, false, 13.0, k)));
    }

    body
}

fn create_body(s: &State, k: &Kit, form: &CreateForm) -> El {
    let blocked = writing(s) || !s.ready;
    let empty = form.title.text.trim().is_empty();
    let idx = super::slot(s.connector_widgets.calendar_card.kind);
    let target_calendar = s
        .connector_widgets
        .calendar_card
        .calendar_id
        .as_deref()
        .filter(|id| !id.is_empty() && *id != "primary")
        .map(|cid| {
            s.connector_widgets.calendar_list[idx]
                .iter()
                .find(|c| c["id"].as_str() == Some(cid))
                .and_then(|c| c["name"].as_str().filter(|n| !n.trim().is_empty()))
                .unwrap_or(cid)
                .to_owned()
        });
    let has_target = target_calendar.is_some();
    let mut body = crate::theme::card(k)
        .padding(10.0)
        .key("calendar-create-body")
        .w_full()
        .gap(4.5)
        .children(target_calendar.map(|cal_name| {
            row()
                .key("calendar-create-target")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(muted(tr("日历"), k))
                .child(
                    text(cal_name)
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                )
        }))
        .children(has_target.then(|| crate::theme::hairline(k)))
        .child(form_field(
            k,
            "calendar-create-title",
            "标题",
            "输入日程标题",
            &form.title,
            writing(s),
            |f| &mut f.title,
        ))
        .child(crate::theme::hairline(k))
        .child(form_field(
            k,
            "calendar-create-date",
            "日期",
            "YYYY-MM-DD",
            &form.date,
            writing(s),
            |f| &mut f.date,
        ))
        .child(crate::theme::hairline(k))
        .child(
            Checkbox::new(form.all_day)
                .label(tr("全天"))
                .disabled(blocked)
                .on_toggle(|s: &mut State| {
                    if let Mode::Create(form) = &mut s.connector_widgets.calendar_card.mode {
                        form.all_day = !form.all_day;
                    }
                })
                .build(k)
                .key("calendar-create-all-day"),
        );

    if !form.all_day {
        body = body.child(crate::theme::hairline(k)).child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    form_field(
                        k,
                        "calendar-create-start",
                        "开始时间",
                        "HH:MM",
                        &form.start,
                        writing(s),
                        |f| &mut f.start,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    form_field(
                        k,
                        "calendar-create-end",
                        "结束时间",
                        "HH:MM",
                        &form.end,
                        writing(s),
                        |f| &mut f.end,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                ),
        );
    }

    body = body
        .child(crate::theme::hairline(k))
        .child(form_field(
            k,
            "calendar-create-place",
            "地点",
            "会议室或地点（可选）",
            &form.place,
            writing(s),
            |f| &mut f.place,
        ))
        .child(crate::theme::hairline(k))
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(
                    text(tr("说明"))
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_weak),
                )
                .child(
                    rune_kit::TextArea::new(&form.description)
                        .label(tr("说明"))
                        .placeholder(tr("补充会议议程或备注（可选）"))
                        .width(None)
                        .auto_grow(2, 5)
                        .disabled(writing(s))
                        .on_edit(|s: &mut State| {
                            let card = &mut s.connector_widgets.calendar_card;
                            match &mut card.mode {
                                Mode::Create(form) => &mut form.description,
                                _ => &mut card.sink,
                            }
                        })
                        .build(k)
                        .key("calendar-create-description")
                        .w_full(),
                ),
        )
        .child(crate::theme::hairline(k))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(super::super::panels::quiet_action(
                    k,
                    "calendar-create-cancel",
                    "取消",
                    writing(s),
                    discard,
                ))
                .child(super::super::panels::small_primary(
                    k,
                    "calendar-create-submit",
                    "创建日程",
                    blocked || empty,
                    submit_create,
                )),
        );

    body
}

/// A time-only event needs the header, a fact row and actions. Invitations can
/// have a long guest list or notes, which still scroll inside the reader.
pub(crate) fn preferred_size(s: &State) -> [f32; 2] {
    let Mode::Detail(event) = &s.connector_widgets.calendar_card.mode else {
        return [520.0, 516.0];
    };
    let has = |key: &str| event[key].as_str().is_some_and(|v| !v.trim().is_empty());
    let mut height = 180.0;
    for key in ["place", "organizer"] {
        if has(key) {
            height += 36.0;
        }
    }
    if has("id") && has("self_status") {
        height += 64.0;
    }
    if let Some(guests) = event["attendees"].as_array().filter(|a| !a.is_empty()) {
        height += 64.0 + 36.0 * guests.len().min(8) as f32;
    }
    if has("description") {
        height += 160.0;
    }
    [520.0, height.min(680.0)]
}

pub(crate) fn card(s: &State, k: &Kit) -> El {
    let card = &s.connector_widgets.calendar_card;
    let (title, open_url) = match &card.mode {
        Mode::Detail(event) => (
            event["title"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .map_or_else(|| tr("（无标题）"), str::to_owned),
            event["url"]
                .as_str()
                .filter(|u| u.starts_with("https://"))
                .map(str::to_owned),
        ),
        Mode::Create(_) => (tr("新建日程"), None),
        Mode::Closed => (tr("Google 日历"), None),
    };

    let mut header = super::super::reader::bar("calendar-card-header").child(
        super::super::reader::title(s, k, "calendar-card-title", title),
    );
    if let Some(url) = open_url {
        header = header.child(icon_button(
            "calendar-card-open",
            tr("在 Google 日历打开"),
            super::super::panels::connections::brands::glyph("calendar")
                .unwrap_or(&icons::CALENDAR_DAYS),
            28.0,
            k,
            move |s| s.dispatch(Action::OpenUrl(url.clone())),
        ));
    }
    header = header.child(icon_button_off(
        "calendar-card-close",
        tr("关闭面板"),
        &icons::X,
        28.0,
        k,
        writing(s),
        close,
    ));

    let mut content = col().w_full().gap(10.0);
    if let Some(error) = &card.error {
        content = content.child(if card.error_is_local {
            notice::validation(k, error)
        } else {
            notice::danger(k, error)
        });
    } else if let Some(status) = &card.status_notice {
        content = content.child(notice::success(k, status));
    }
    let body = match &card.mode {
        Mode::Detail(event) => detail_body(s, k, card, event),
        Mode::Create(form) => create_body(s, k, form),
        Mode::Closed => col(),
    };

    col()
        .key("calendar-card")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(super::super::reader::head(k, header))
        .child(super::super::parts::bare_dialog_scroll(
            k,
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(content.px(20.0).py(16.0).child(body)),
        ))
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
}
