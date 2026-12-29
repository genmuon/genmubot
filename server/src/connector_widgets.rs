//! Widgets of the owner's own apps: one per connector, drawn by the client, read here with the
//! owner's grant. GitHub's reads are `project_updates`; the calendar's week and a Notion search
//! are below.
use crate::{bad, bot_config, connectors, islands, ApiError, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Each connector's widget kind and the name it starts with.
const KINDS: [(&str, &str); 3] = [
    ("github", "GitHub"),
    ("notion", "Notion"),
    ("calendar", "日历"),
];
const WEEK: i64 = 7 * 24 * 60 * 60;
const ONGOING_LOOKBACK: i64 = 3600;
const MIN_WEEK_OFFSET: i32 = -4;
const MAX_WEEK_OFFSET: i32 = 8;
// Enough to fill a tall widget; a short one scrolls.
const EVENTS: usize = 50;
const CALENDAR_DESC_LIMIT: usize = 4000;
const CALENDAR_ATTENDEES_LIMIT: usize = 20;
const PAGES: usize = 30;
const NOTION_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// A widget that reads through the team Bots' connectors (Team connectors) is this kind's name
/// after this: `team-github`. Its app requests use separate team routes through the entry.
const TEAM_KIND: &str = "team-";
pub const CREATE_TEAM: &str = "/api/team/islands/connector";

#[derive(Deserialize)]
pub struct Create {
    connector: String,
}

pub async fn create(State(a): State<App>, Json(body): Json<Create>) -> ApiResult {
    add_widget(&a, &body.connector, false)
}

pub async fn create_team(
    State(a): State<App>,
    headers: HeaderMap,
    Json(body): Json<Create>,
) -> ApiResult {
    if !a.hooks.policy().admin(&headers) || a.hooks.policy().guest(&a, &headers) {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个接口".into()));
    }
    add_widget(&a, &body.connector, true)
}

/// Adds the connector's widget for the main Bot, or returns the existing one of that kind.
fn add_widget(a: &App, connector: &str, shared: bool) -> ApiResult {
    let (kind, name) = KINDS
        .into_iter()
        .find(|(kind, _)| *kind == connector)
        .ok_or_else(|| bad("这个应用没有专属挂件。"))?;
    let team_kind = shared.then(|| format!("{TEAM_KIND}{kind}"));
    let kind = team_kind.as_deref().unwrap_or(kind);
    let c = a.db.lock().unwrap();
    let have: Option<String> = c
        .query_row("SELECT id FROM islands WHERE kind=?1", [kind], |row| {
            row.get(0)
        })
        .ok();
    let id = match have {
        Some(id) => id,
        None => {
            let bot = bot_config::main_bot(&c)?.ok_or_else(|| bad("没有主 Bot"))?;
            islands::add(a, &c, &bot, name, Some(kind))?
        }
    };
    Ok(Json(json!({"id": id})))
}

#[derive(Deserialize)]
pub struct CalendarQuery {
    #[serde(default)]
    week_offset: i32,
    #[serde(default)]
    calendar_id: Option<String>,
    #[serde(default)]
    fresh: bool,
}

#[derive(Deserialize)]
pub struct CalendarCreate {
    #[serde(default)]
    calendar_id: Option<String>,
    title: String,
    start: String,
    end: String,
    #[serde(default)]
    all_day: bool,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
pub struct CalendarRsvp {
    #[serde(default)]
    calendar_id: Option<String>,
    event_id: String,
    status: String,
}

fn valid_calendar_segment(value: &str, allow_hash: bool) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value.chars().count() <= 200
        && !value.contains("..")
        && !value.chars().any(|c| {
            matches!(c, '/' | '?' | '%' | '\\')
                || (!allow_hash && c == '#')
                || c.is_whitespace()
                || c.is_control()
        })
}

fn valid_calendar_id(raw: Option<&str>) -> Result<&str, ApiError> {
    match raw {
        None => Ok("primary"),
        Some(id) if valid_calendar_segment(id, true) => Ok(id),
        Some(_) => Err(bad("无效的日历 ID。")),
    }
}

fn valid_event_id(id: &str) -> Result<&str, ApiError> {
    if valid_calendar_segment(id, false) {
        Ok(id)
    } else {
        Err(bad("无效的日程 ID。"))
    }
}

/// Percent-encode a single path segment while keeping RFC 3986 unreserved characters intact.
fn encode_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn calendar_window(now: i64, week_offset: i32) -> (i64, i64) {
    if week_offset == 0 {
        (now - ONGOING_LOOKBACK, now + WEEK)
    } else {
        let shift = i64::from(week_offset) * WEEK;
        (now + shift, now + shift + WEEK)
    }
}

pub(crate) fn safe_https_url(value: &Value) -> Option<String> {
    let raw = value.as_str()?.trim();
    reqwest::Url::parse(raw)
        .ok()
        .filter(|url| url.scheme() == "https")
        .map(|_| raw.to_owned())
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn clipped(value: Option<&str>, max: usize) -> Option<String> {
    non_empty(value).map(|s| s.chars().take(max).collect())
}

fn meeting_url(item: &Value) -> Option<String> {
    if let Some(entries) = item["conferenceData"]["entryPoints"].as_array() {
        if let Some(video) = entries
            .iter()
            .filter(|e| e["entryPointType"] == "video")
            .find_map(|e| safe_https_url(&e["uri"]))
        {
            return Some(video);
        }
    }
    if let Some(hangout) = safe_https_url(&item["hangoutLink"]) {
        return Some(hangout);
    }
    item["conferenceData"]["entryPoints"]
        .as_array()
        .and_then(|entries| entries.iter().find_map(|e| safe_https_url(&e["uri"])))
}

fn valid_date(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
        && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

fn parse_datetime(value: &str) -> Option<(i64, u32)> {
    let b = value.as_bytes();
    if b.len() < 20
        || b.len() > 64
        || !matches!(b[10], b'T' | b't')
        || b.iter()
            .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
        || !valid_date(&value[..10])
    {
        return None;
    }
    if b.get(19) == Some(&b'.') {
        let frac = b[20..].iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=9).contains(&frac) {
            return None;
        }
    }
    let dt = chrono::DateTime::parse_from_rfc3339(value).ok()?;
    Some((dt.timestamp(), dt.timestamp_subsec_nanos()))
}

#[cfg(test)]
fn valid_datetime(value: &str) -> bool {
    parse_datetime(value).is_some()
}

fn calendar_list(reply: &Value) -> Vec<Value> {
    reply["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["deleted"] != true)
        .filter_map(|item| {
            let id = item["id"].as_str().filter(|s| !s.is_empty())?;
            let name = item["summaryOverride"]
                .as_str()
                .or(item["summary"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            Some(json!({
                "id": id,
                "name": name,
                "primary": item["primary"] == true,
                "color": item["backgroundColor"],
            }))
        })
        .collect()
}

fn event_item(item: &Value, calendar_id: &str) -> Option<Value> {
    let when = |at: &Value| {
        at["dateTime"]
            .as_str()
            .or(at["date"].as_str())
            .map(str::to_owned)
    };
    let description = clipped(item["description"].as_str(), CALENDAR_DESC_LIMIT);
    let organizer = non_empty(item["organizer"]["displayName"].as_str())
        .or_else(|| non_empty(item["organizer"]["email"].as_str()));
    let attendees_raw = item["attendees"].as_array();
    let self_status = attendees_raw.and_then(|list| {
        list.iter()
            .find(|a| a["self"] == true)
            .and_then(|a| a["responseStatus"].as_str())
    });
    let attendees: Vec<Value> = attendees_raw
        .into_iter()
        .flatten()
        .take(CALENDAR_ATTENDEES_LIMIT)
        .map(|a| {
            let email = a["email"].as_str().unwrap_or("");
            let name = non_empty(a["displayName"].as_str()).unwrap_or(email);
            json!({
                "name": name,
                "email": a["email"],
                "status": a["responseStatus"],
                "self": a["self"] == true,
            })
        })
        .collect();
    Some(json!({
        "id": item["id"],
        "calendar_id": calendar_id,
        "title": item["summary"].as_str().unwrap_or(""),
        "start": when(&item["start"])?,
        "end": when(&item["end"]),
        "all_day": item["start"]["date"].is_string(),
        "place": item["location"],
        "url": safe_https_url(&item["htmlLink"]),
        "description": description,
        "meeting_url": meeting_url(item),
        "organizer": organizer,
        "self_status": self_status,
        "attendees": attendees,
    }))
}

fn update_self_attendee(event: &Value, status: &str) -> Option<Vec<Value>> {
    if event["attendeesOmitted"] == true {
        return None;
    }
    let mut attendees = event["attendees"].as_array()?.clone();
    let mut found = false;
    for attendee in &mut attendees {
        if attendee["self"] == true {
            attendee["responseStatus"] = json!(status);
            found = true;
        }
    }
    found.then_some(attendees)
}

/// The owner's calendar for the selected week, soonest first, plus their calendar list.
pub async fn calendar(State(a): State<App>, Query(query): Query<CalendarQuery>) -> ApiResult {
    let week_offset = query.week_offset.clamp(MIN_WEEK_OFFSET, MAX_WEEK_OFFSET);
    let cal_id = valid_calendar_id(query.calendar_id.as_deref())?;
    if query.fresh {
        // Clearing first also keeps a slower read from before this one out of the cache.
        a.connectors.clear_calendar_cache();
    }
    let cache_key = a.connectors.calendar_cache_key();
    let cached_list = cache_key.and_then(|(_, tok)| a.connectors.cached_calendar_list(tok));
    if let (Some(calendars), Some(events)) = (
        cached_list.as_ref(),
        cache_key.and_then(|(_, tok)| {
            a.connectors
                .cached_calendar_events(tok, cal_id, week_offset)
        }),
    ) {
        return Ok(Json(json!({
            "events": events,
            "calendars": calendars,
            "calendar_id": cal_id,
            "week_offset": week_offset,
        })));
    }
    let now = crate::time_util::now();
    let (start, end) = calendar_window(now, week_offset);
    let events_query = BTreeMap::from([
        (
            "timeMin".to_owned(),
            json!(crate::time_util::rfc3339(start)),
        ),
        ("timeMax".to_owned(), json!(crate::time_util::rfc3339(end))),
        ("singleEvents".to_owned(), json!(true)),
        ("orderBy".to_owned(), json!("startTime")),
        ("maxResults".to_owned(), json!(EVENTS)),
    ]);
    let events_path = format!("/calendars/{}/events", encode_path_segment(cal_id));
    let (events_reply, calendars) = if let Some(calendars) = cached_list {
        let events_reply = read(&a, "calendar", "GET", &events_path, events_query, None).await;
        (events_reply, calendars)
    } else {
        let list_query = BTreeMap::from([("maxResults".to_owned(), json!(50))]);
        let (events_reply, list_reply) = tokio::join!(
            read(&a, "calendar", "GET", &events_path, events_query, None),
            read(
                &a,
                "calendar",
                "GET",
                "/users/me/calendarList",
                list_query,
                None
            ),
        );
        let calendars = match list_reply {
            Ok(reply) => {
                let list = calendar_list(&reply);
                if let (Some((gen_id, _)), Some((_, tok))) =
                    (cache_key, a.connectors.calendar_cache_key())
                {
                    a.connectors.store_calendar_list(gen_id, tok, list.clone());
                }
                list
            }
            Err(_) => Vec::new(),
        };
        (events_reply, calendars)
    };
    let events_reply = events_reply.inspect_err(|err| {
        if matches!(err.0, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            a.connectors.clear_calendar_cache();
        }
    })?;
    // Google names what it sends. Any other answer is not a week without events.
    if !events_reply["items"].is_array() && events_reply["kind"] != "calendar#events" {
        return Err(bad(READ_FAILED));
    }
    let items = events(&events_reply, cal_id);
    if let (Some((gen_id, _)), Some((_, tok))) = (cache_key, a.connectors.calendar_cache_key()) {
        a.connectors.store_calendar_events(
            gen_id,
            tok,
            cal_id.to_owned(),
            week_offset,
            items.clone(),
        );
    }
    Ok(Json(json!({
        "events": items,
        "calendars": calendars,
        "calendar_id": cal_id,
        "week_offset": week_offset,
    })))
}

/// `POST /api/connector-widgets/calendar/events`: create a new event in the chosen calendar.
pub async fn calendar_create(State(a): State<App>, Json(body): Json<CalendarCreate>) -> ApiResult {
    let cal_id = valid_calendar_id(body.calendar_id.as_deref())?;
    let title = body.title.trim();
    if title.is_empty() {
        return Err(bad("请填写标题。"));
    }
    let start = body.start.trim();
    let end = body.end.trim();
    let times_ok = if body.all_day {
        valid_date(start) && valid_date(end) && end > start
    } else {
        matches!(
            (parse_datetime(start), parse_datetime(end)),
            (Some(s), Some(e)) if e > s
        )
    };
    if !times_ok {
        return Err(bad("请填写有效的开始和结束时间。"));
    }
    let mut payload = json!({
        "summary": title.chars().take(500).collect::<String>(),
        "start": if body.all_day { json!({"date": start}) } else { json!({"dateTime": start}) },
        "end": if body.all_day { json!({"date": end}) } else { json!({"dateTime": end}) },
    });
    if let Some(place) = clipped(body.place.as_deref(), 500) {
        payload["location"] = json!(place);
    }
    if let Some(desc) = clipped(body.description.as_deref(), CALENDAR_DESC_LIMIT) {
        payload["description"] = json!(desc);
    }
    let path = format!("/calendars/{}/events", encode_path_segment(cal_id));
    let created = read(
        &a,
        "calendar",
        "POST",
        &path,
        BTreeMap::new(),
        Some(payload),
    )
    .await?;
    let event = event_item(&created, cal_id).unwrap_or(created);
    Ok(Json(json!({"event": event})))
}

/// `POST /api/connector-widgets/calendar/rsvp`: update the owner's attendee response status.
pub async fn calendar_rsvp(State(a): State<App>, Json(body): Json<CalendarRsvp>) -> ApiResult {
    let cal_id = valid_calendar_id(body.calendar_id.as_deref())?;
    let event_id = valid_event_id(&body.event_id)?;
    if !matches!(body.status.as_str(), "accepted" | "declined" | "tentative") {
        return Err(bad("不支持的回复状态。"));
    }
    let path = format!(
        "/calendars/{}/events/{}",
        encode_path_segment(cal_id),
        encode_path_segment(event_id),
    );
    let current = read(&a, "calendar", "GET", &path, BTreeMap::new(), None).await?;
    if current["attendeesOmitted"] == true {
        return Err(bad("参会人列表不完整，请前往 Google 日历回复此邀请。"));
    }
    let updated = update_self_attendee(&current, &body.status)
        .ok_or_else(|| bad("这个日程不支持回复邀请。"))?;
    read(
        &a,
        "calendar",
        "PATCH",
        &path,
        BTreeMap::new(),
        Some(json!({"attendees": updated})),
    )
    .await?;
    Ok(Json(json!({"ok": true, "status": body.status})))
}

fn events(reply: &Value, calendar_id: &str) -> Vec<Value> {
    reply["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["status"] != "cancelled")
        .filter_map(|item| event_item(item, calendar_id))
        .take(EVENTS)
        .collect()
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    q: String,
    #[serde(default)]
    fresh: bool,
    /// The last sidebar read is welcome, however old: it comes marked `stale`.
    #[serde(default)]
    last: bool,
}

#[derive(Default)]
pub struct NotionCache {
    generation: u64,
    entry: Option<(std::time::Instant, Value)>,
}

pub fn notion_cache_generation(a: &App) -> u64 {
    a.notion_cache.lock().unwrap().generation
}

pub fn cached_notion(a: &App) -> Option<Value> {
    last_notion(a).filter(|value| value["stale"].is_null())
}

fn last_notion(a: &App) -> Option<Value> {
    let guard = a.notion_cache.lock().unwrap();
    let (at, value) = guard.entry.as_ref()?;
    let mut value = value.clone();
    if at.elapsed() >= NOTION_CACHE_TTL {
        value["stale"] = json!(true);
    }
    Some(value)
}

pub fn store_notion_cache(a: &App, expected_generation: u64, value: Value) -> bool {
    let mut guard = a.notion_cache.lock().unwrap();
    if guard.generation != expected_generation {
        return false;
    }
    guard.entry = Some((std::time::Instant::now(), value));
    true
}

pub fn clear_notion_cache(a: &App) {
    let mut guard = a.notion_cache.lock().unwrap();
    guard.generation = guard.generation.wrapping_add(1);
    guard.entry = None;
}

fn notion_linked(a: &App) -> bool {
    a.connectors
        .status(a, "notion")
        .is_ok_and(|status| status["status"] != "disconnected" && status["error"].is_null())
}

/// A section of Notion's sidebar that lists pages: Notion's id for it, what [`LIST`] calls it,
/// the end of the name of the tool that listed only it before, and what the widget calls it.
const SHELVES: [(&str, &str, &str, &str); 4] = [
    ("favorites", "favorites", "list-favorite-pages", "收藏"),
    ("private", "private", "list-private-pages", "私人"),
    ("shared", "shared", "list-shared-pages", "共享"),
    ("recents", "recent", "list-recent-pages", "最近"),
];
/// The one tool that lists any of them, by its `source`.
const LIST: &str = "list-pages";
/// What Notion's sidebar holds until its owner rearranges it.
const USUAL: [&str; 4] = ["favorites", "teamspaces", "shared", "private"];
/// One teamspace as a section: this and its id. `teamspaces` is all the owner has joined.
const TEAM: &str = "teamspace:";
// Known limit: one read per section and no paging (a list gives 100 at most, a teamspace 50);
// follow `nextCursor` if a section outgrows it.
const SHELF: usize = 100;

/// Pages in the owner's Notion: the ones matching `q` through Notion's own search tool, or with
/// no `q` the owner's sidebar as they arranged it, section by section.
pub async fn notion(State(a): State<App>, Query(search): Query<Search>) -> ApiResult {
    let words = search.q.trim();
    let grant_id = a.connectors.notion_grant_id();
    if words.is_empty() && !search.fresh && notion_linked(&a) {
        let cached = if search.last {
            last_notion(&a)
        } else {
            cached_notion(&a)
        };
        if let Some(cached) = cached.filter(|value| value["grant_id"] == json!(grant_id)) {
            return Ok(Json(cached));
        }
    }
    let cache_gen = notion_cache_generation(&a);
    let tools = a
        .connectors
        .tool_catalog(&a, "notion")
        .await
        .map_err(connector_error)
        .inspect_err(failed("notion", "tools/list"))?;
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let tool = |end: &str| names.iter().find(|name| name.ends_with(end)).copied();
    let call = |tool: &str, body: Value| {
        let path = format!("/{tool}");
        let a = &a;
        async move { read(a, "notion", "TOOL", &path, BTreeMap::new(), Some(body)).await }
    };
    if !words.is_empty() {
        let tool = search_tool(&names).ok_or_else(|| bad("Notion 没有提供搜索。"))?;
        let reply = call(tool, json!({"query": words})).await?;
        let found = pages(&reply, PAGES, false).ok_or_else(|| bad(READ_FAILED))?;
        if a.connectors.notion_grant_id() != grant_id {
            return Err(bad("授权会话已经改变。"));
        }
        return Ok(Json(json!({"pages": found, "grant_id":grant_id})));
    }
    // The sidebar says which sections, in which order; a Notion that cannot say, or would not
    // this time, has the usual. The teamspaces are asked at the same time, not after it.
    let reply = |name: &str| {
        let tool = tool(name);
        async move {
            match tool {
                Some(tool) => call(tool, json!({})).await,
                // A missing optional tool is a complete fallback, unlike a failed request.
                None => Ok(Value::Null),
            }
        }
    };
    let (tabs, teams_reply) = tokio::join!(reply("get-sidebar-tabs"), reply("get-teams"));
    let mut wanted = tabs.as_ref().map(sidebar).unwrap_or_default();
    // Teamspaces Notion would not name are left out; the other sections still come.
    let teams = teams_reply.as_ref().map(joined).unwrap_or_default();
    if wanted.is_empty() {
        wanted = USUAL.map(str::to_owned).to_vec();
    }
    let reads = queue(&wanted, &teams, &names);
    // Notion renamed its tools once: a section nothing can list is not an empty one.
    if reads.is_empty() && wanted.iter().any(|id| SHELVES.iter().any(|s| s.0 == id)) {
        return Err(bad("Notion 没有提供这项操作。"));
    }
    // No section needs another's answer, so they go out together.
    let asked = reads.iter().map(|(_, tool, body)| call(tool, body.clone()));
    let found = futures_util::future::join_all(asked).await;
    let (mut sections, mut failed) = (Vec::new(), None);
    for ((label, ..), reply) in reads.iter().zip(found) {
        let listed =
            reply.and_then(|reply| pages(&reply, SHELF, true).ok_or_else(|| bad(READ_FAILED)));
        match listed {
            Ok(pages) if pages.is_empty() => {}
            Ok(pages) => sections.push(json!({"label": label, "pages": pages})),
            Err(error) => failed = Some(error),
        }
    }
    // One section Notion would not list does not hide the others.
    match failed {
        Some(error) if sections.is_empty() => Err(error),
        _ => {
            let teamspaces: Vec<Value> = teams
                .iter()
                .map(|(id, name)| json!({"id": id, "name": name}))
                .collect();
            if a.connectors.notion_grant_id() != grant_id {
                return Err(bad("授权会话已经改变。"));
            }
            let payload =
                json!({"sections": sections, "teamspaces": teamspaces, "grant_id":grant_id});
            if failed.is_none() && tabs.is_ok() && teams_reply.is_ok() {
                store_notion_cache(&a, cache_gen, payload.clone());
            }
            Ok(Json(payload))
        }
    }
}

/// What to ask Notion for each section wanted, in order: the section's name, the tool that
/// lists it and the question. A teamspace is asked once, whatever it is called.
fn queue<'a>(
    wanted: &[String],
    teams: &'a [(String, String)],
    names: &[&'a str],
) -> Vec<(&'a str, &'a str, Value)> {
    let tool = |end: &str| names.iter().find(|name| name.ends_with(end)).copied();
    let mut reads: Vec<(&str, &str, Value)> = Vec::new();
    for section in wanted {
        if let Some((_, source, end, label)) = SHELVES.iter().find(|(id, ..)| id == section) {
            let any = tool(LIST).map(|tool| (tool, json!({"source": source, "limit": SHELF})));
            let own = || tool(end).map(|tool| (tool, json!({"limit": SHELF})));
            let read = any.or_else(own);
            if read.is_none() {
                eprintln!("widget notion: no tool lists the {section} pages");
            }
            reads.extend(read.map(|(tool, body)| (*label, tool, body)));
        } else if let Some(search) = search_tool(names) {
            // A teamspace has no list of its own: a search for nothing, kept to what is in it.
            let only = section.strip_prefix(TEAM);
            for (id, name) in teams {
                let asked = reads
                    .iter()
                    .any(|(.., body)| body["teamspace_id"] == id.as_str());
                if only.is_none_or(|only| plain(only) == plain(id)) && !asked {
                    let body = json!({"query": "", "teamspace_id": id, "page_size": 50, "max_highlight_length": 0});
                    reads.push((name, search, body));
                }
            }
        }
    }
    reads
}

/// An id as Notion writes it with or without dashes.
fn plain(id: &str) -> String {
    id.replace('-', "")
}

/// What a Notion tool answered: each text part that reads as JSON.
fn told(reply: &Value) -> impl Iterator<Item = Value> + '_ {
    let parts = reply["content"].as_array().into_iter().flatten();
    parts.filter_map(|part| serde_json::from_str(part["text"].as_str()?).ok())
}

/// The sections of the owner's sidebar that list pages, in its order across its tabs and each
/// once: a built-in one by Notion's id, a single teamspace as `teamspace:<id>`. Chats, agents
/// and the like are not pages.
fn sidebar(reply: &Value) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for told in told(reply) {
        let tabs = told["config"]["tabs"].as_array().into_iter().flatten();
        for section in tabs.flat_map(|tab| tab["sections"].as_array().into_iter().flatten()) {
            let team = section["teamspaceUrl"].as_str();
            let id = match (
                section.as_str(),
                team.and_then(|url| url.strip_prefix("teamspace://")),
            ) {
                (Some(id), _) => id.to_owned(),
                (_, Some(id)) => format!("{TEAM}{id}"),
                _ => continue,
            };
            let lists = id == "teamspaces"
                || id.starts_with(TEAM)
                || SHELVES.iter().any(|(shelf, ..)| *shelf == id);
            if lists && !found.contains(&id) {
                found.push(id);
            }
        }
    }
    found
}

/// The teamspaces the owner has joined: each one's id and name.
fn joined(reply: &Value) -> Vec<(String, String)> {
    told(reply)
        .flat_map(|told| told["joinedTeams"].as_array().cloned().unwrap_or_default())
        .filter_map(|team| {
            Some((
                team["id"].as_str()?.to_owned(),
                team["name"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

/// Notion names its tools itself. The one that searches pages ends in "search", and is the
/// shortest of those: `notion-search`, not `notion-memory-search`.
fn search_tool<'a>(names: &[&'a str]) -> Option<&'a str> {
    names
        .iter()
        .filter(|name| name.ends_with("search"))
        .min_by_key(|name| name.len())
        .copied()
}

/// The pages in a tool's reply, `most` at most: its text parts read as JSON `{results: [...]}`.
/// None when no part holds such a list, which is not the same as an empty one.
/// A section of the sidebar keeps only what sits at its top, and has no dates to show.
fn pages(reply: &Value, most: usize, section: bool) -> Option<Vec<Value>> {
    let mut lists = told(reply)
        .filter_map(|found| found["results"].as_array().cloned())
        .peekable();
    lists.peek()?;
    let pages = lists
        .flatten()
        .filter(|page| !section || page["path"].is_null())
        .filter_map(|page| {
            Some(json!({
                "title": page["title"].as_str().filter(|t| !t.is_empty())?,
                "url": page["url"],
                "edited": page["timestamp"].as_str().filter(|_| !section),
                "icon": page["icon"],
            }))
        })
        .take(most)
        .collect();
    Some(pages)
}

#[derive(Deserialize)]
pub struct PageAt {
    grant_id: Option<uuid::Uuid>,
    id: String,
}

/// A page as Notion's id, from its id with or without dashes or a Notion address. Nothing else
/// reaches Notion's tools: not `memory`, not its docs, not a database's `collection://`.
fn page_id(given: &str) -> Option<String> {
    let path = given.split(['?', '#']).next().unwrap_or("");
    let path = path
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .filter(|(host, _)| {
            *host == "notion.so" || host.ends_with(".notion.so") || host.ends_with(".notion.com")
        })
        .map_or(path, |(_, path)| path);
    let tail = plain(path.rsplit(['/', '-']).next().unwrap_or(""));
    let last = plain(path);
    let id = if tail.len() == 32 { tail } else { last };
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

/// One of Notion's tools, by the end of its name, with the owner's sign-in. What Notion says
/// when it refuses (a page it will not change, one that is gone) is what the owner reads.
async fn notion_tool(
    a: &App,
    end: &str,
    body: Value,
    grant_id: Option<uuid::Uuid>,
) -> Result<Value, crate::ApiError> {
    if a.connectors.notion_grant_id() != grant_id {
        return Err(bad("授权会话已经改变。"));
    }
    let tools = a
        .connectors
        .tool_catalog(a, "notion")
        .await
        .map_err(connector_error)?;
    let tool = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .find(|name| name.ends_with(end))
        .ok_or_else(|| bad("Notion 没有提供这项操作。"))?;
    // Whole, not cut to what a bot reads: a long page is still one the owner reads here.
    let data = a
        .connectors
        .notion_page_tool(a, tool, body, grant_id)
        .await
        .map_err(if end == "fetch" {
            connector_error
        } else {
            change_error
        })
        .inspect_err(failed("notion", tool))?;
    if data["isError"] == true {
        let said = data["content"][0]["text"].as_str().unwrap_or("").trim();
        let said: String = said.chars().take(400).collect();
        return Err(bad(if said.is_empty() {
            "Notion 没有完成这项操作。".into()
        } else {
            said
        }));
    }
    Ok(data)
}

/// A fetched page: its title, address and Markdown, and whether it can be written back whole.
/// Only a plain page whose whole content came back can: a database, a cut page or one with
/// blocks Notion would not show would lose what was not read.
fn page(reply: &Value) -> Option<Value> {
    let told = told(reply).next()?;
    let text = told["text"].as_str().unwrap_or("");
    let content = text
        .split_once("<content>")
        .and_then(|(_, rest)| rest.rsplit_once("</content>"))
        .map(|(content, _)| content.trim_matches('\n'));
    let read_only_reason = if told["metadata"]["type"] != "page" {
        Some("数据库或特殊页面暂不支持直接编辑。")
    } else if told["truncated"] == true {
        Some("页面内容过长被截断，暂不支持直接编辑。")
    } else if told["unknown_block_count"].as_u64().unwrap_or(0) > 0 {
        Some("包含暂不支持的特殊块，为避免丢失内容已锁定为只读。")
    } else if content.is_none() {
        Some("页面结构暂不支持直接编辑。")
    } else {
        None
    };
    Some(json!({
        "title": told["title"],
        "url": told["url"],
        "content": content.unwrap_or(""),
        "editable": read_only_reason.is_none(),
        "read_only_reason": read_only_reason,
    }))
}

/// `GET /api/connector-widgets/notion/page?id=`: one page to read in place of opening Notion.
pub async fn notion_page(State(a): State<App>, Query(at): Query<PageAt>) -> ApiResult {
    let id = page_id(&at.id).ok_or_else(|| bad("这不是 Notion 页面。"))?;
    let grant_id = a.connectors.notion_grant_id();
    let reply = notion_tool(&a, "fetch", json!({"id": id}), grant_id).await?;
    let mut page = page(&reply).ok_or_else(|| bad("Notion 没有返回这个页面。"))?;
    page["grant_id"] = json!(grant_id);
    Ok(Json(page))
}

#[derive(Deserialize)]
pub struct PageWrite {
    grant_id: Option<uuid::Uuid>,
    id: Option<String>,
    #[serde(default)]
    title: String,
    content: String,
    #[serde(default)]
    title_changed: bool,
    #[serde(default)]
    parent_id: Option<String>,
}

/// `POST /api/connector-widgets/notion/page {id?, title, content}`: with `id` the page's whole
/// content becomes `content`; without, a new private page (or child page under `parent_id`).
/// Notion refuses a change that would delete a child page or database, and that refusal is the
/// answer: it is never forced.
pub async fn notion_save(State(a): State<App>, Json(body): Json<PageWrite>) -> ApiResult {
    if let Some(id) = &body.id {
        let id = page_id(id).ok_or_else(|| bad("这不是 Notion 页面。"))?;
        let change = json!({"page_id": id, "command": "replace_content", "new_str": body.content, "allow_async": false});
        notion_tool(&a, "update-page", change, body.grant_id).await?;
        let title = body.title.trim();
        if body.title_changed && !title.is_empty() {
            let rename = json!({
                "page_id": id,
                "command": "update_properties",
                "properties": {"title": title},
                "allow_async": false,
            });
            notion_tool(&a, "update-page", rename, body.grant_id).await?;
        }
        clear_notion_cache(&a);
        return Ok(Json(json!({"id": id})));
    }
    let title = body.title.trim();
    if title.is_empty() {
        return Err(bad("请填写标题。"));
    }
    let page = json!({"properties": {"title": title}, "content": body.content});
    let parent_id = non_empty(body.parent_id.as_deref())
        .map(|raw| page_id(raw).ok_or_else(|| bad("无效的父页面 ID。")))
        .transpose()?;
    let made = if let Some(pid) = parent_id {
        json!({"pages": [page], "parent": {"page_id": pid}, "allow_async": false})
    } else {
        json!({"pages": [page], "creation_mode": "draft", "allow_async": false})
    };
    let reply = notion_tool(&a, "create-pages", made, body.grant_id).await?;
    clear_notion_cache(&a);
    // The new page's address, so it opens next.
    let url = told(&reply).find_map(|told| told["pages"][0]["url"].as_str().map(str::to_owned));
    Ok(Json(json!({"url": url})))
}

/// `POST /api/connector-widgets/notion/page/delete {id}`: the page goes to Notion's trash,
/// where it can be restored. The owner confirmed it in the card.
pub async fn notion_delete(State(a): State<App>, Json(at): Json<PageAt>) -> ApiResult {
    let id = page_id(&at.id).ok_or_else(|| bad("这不是 Notion 页面。"))?;
    notion_tool(
        &a,
        "delete-pages",
        json!({"page_ids": [id], "user_confirmed": true}),
        at.grant_id,
    )
    .await?;
    clear_notion_cache(&a);
    Ok(Json(json!({"id": id})))
}

const READ_FAILED: &str = "没能读取内容。";
const WRITE_FAILED: &str = "没能完成这次操作。";

/// A change whose answer was lost: it may have been made.
pub(crate) fn maybe_made() -> ApiError {
    ApiError(
        StatusCode::BAD_GATEWAY,
        "没收到结果，可能已经生效。先看看有没有变化，再决定要不要重试。".into(),
    )
}

fn status_error(status: u64, write: bool) -> ApiError {
    match status {
        // A gateway that lost the answer.
        502 | 504 if write => maybe_made(),
        401 => ApiError(
            StatusCode::UNAUTHORIZED,
            "连接授权已过期，请重新连接这个应用。".into(),
        ),
        403 => ApiError(
            StatusCode::FORBIDDEN,
            "应用权限不足，请重新连接并授予所需权限。".into(),
        ),
        404 | 410 => bad("这项内容已经不在了，刷新后再看。"),
        429 => ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "请求过于频繁，请稍后重试。".into(),
        ),
        500..=599 => ApiError(
            StatusCode::BAD_GATEWAY,
            "上游服务暂时不可用，请稍后重试。".into(),
        ),
        _ => bad(if write { WRITE_FAILED } else { READ_FAILED }),
    }
}

/// Google also answers 403 when it is asked too often and for a calendar the owner can only
/// read. Signing in again changes neither.
fn refused_reply(status: u64, data: &Value, write: bool) -> ApiError {
    let reason = data["error"]["errors"][0]["reason"].as_str();
    match reason.filter(|_| status == 403) {
        Some(
            "rateLimitExceeded" | "userRateLimitExceeded" | "quotaExceeded" | "dailyLimitExceeded",
        ) => status_error(429, write),
        Some(reason) if write && reason != "insufficientPermissions" => {
            ApiError(StatusCode::FORBIDDEN, "你没有修改这项内容的权限。".into())
        }
        _ => status_error(status, write),
    }
}

fn answered_http_status(lower: &str) -> Option<u64> {
    lower
        .rsplit_once(" answered http ")
        .map(|(_, rest)| rest.trim())
        .filter(|digits| digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|digits| digits.parse::<u64>().ok())
}

pub(crate) fn connector_error(error: String) -> ApiError {
    let lower = error.to_ascii_lowercase();
    if let Some(code) = answered_http_status(&lower) {
        if matches!(code, 401 | 403 | 429 | 500..=599) {
            return status_error(code, false);
        }
    }
    if lower.contains("invalid_grant")
        || lower.contains("token endpoint refused")
        || error.contains("授权已过期")
    {
        return status_error(401, false);
    }
    if lower.contains("too many requests") {
        return status_error(429, false);
    }
    if connectors::unreachable(&error) {
        return ApiError(
            StatusCode::BAD_GATEWAY,
            "连不上这个应用，检查网络后再试。".into(),
        );
    }
    if error.ends_with(" is not connected") {
        return bad("这个应用还没有连接。");
    }
    bad(error)
}

/// [`connector_error`] of a change. It may have been made when only its answer was lost, so the
/// owner is not told to try again.
pub(crate) fn change_error(error: String) -> ApiError {
    if answer_lost(&error) {
        return maybe_made();
    }
    connector_error(error)
}

/// Whether the request left and only its answer is missing.
pub(crate) fn answer_lost(error: &str) -> bool {
    // Without a connection or a token nothing leaves.
    if error.starts_with("Could not reach ") || error.starts_with("the token endpoint ") {
        return false;
    }
    connectors::unreachable(error)
        || error.ends_with(" returned an unreadable answer")
        || error == crate::mail::MAYBE_SENT
        || matches!(
            answered_http_status(&error.to_ascii_lowercase()),
            Some(502 | 504)
        )
}

/// Notes a failed call in the server's log: which app, what was asked and the status the widget
/// got. Never an address or the vendor's own words, which can hold what the owner keeps there.
pub(crate) fn failed<'a>(connector: &'a str, asked: &'a str) -> impl FnOnce(&ApiError) + 'a {
    move |error| eprintln!("widget {connector}: {asked} failed ({})", error.0.as_u16())
}

/// One read through the owner's connector; anything but a whole 2xx reply is an error.
async fn read(
    a: &App,
    connector: &str,
    method: &str,
    path: &str,
    query: BTreeMap<String, Value>,
    body: Option<Value>,
) -> Result<Value, crate::ApiError> {
    let asked = if method == "TOOL" { path } else { method };
    whole(a, connector, method, path, query, body)
        .await
        .inspect_err(failed(connector, asked))
}

async fn whole(
    a: &App,
    connector: &str,
    method: &str,
    path: &str,
    query: BTreeMap<String, Value>,
    body: Option<Value>,
) -> Result<Value, crate::ApiError> {
    let request = connectors::Request {
        connector: connector.into(),
        method: method.into(),
        path: path.into(),
        query,
        body,
    };
    let write = !matches!(method, "GET" | "HEAD" | "TOOL");
    let reply = a
        .connectors
        .request_whole(a, &request)
        .await
        .map_err(if write { change_error } else { connector_error })?;
    let status = reply["status"].as_u64().unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(refused_reply(status, &reply["data"], write));
    }
    // A change was made even when its answer came back cut: an error would have it made twice.
    if reply["truncated"] == true && !write {
        return Err(bad(READ_FAILED));
    }
    Ok(reply["data"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_notion_page_id_or_address_reaches_notion() {
        let id = "0123456789abcdef0123456789abcdef";
        for given in [
            id,
            "01234567-89ab-cdef-0123-456789abcdef",
            "https://app.notion.com/p/0123456789abcdef0123456789abcdef?pvs=204",
            "https://www.notion.so/team/Weekly-0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(page_id(given).as_deref(), Some(id), "{given}");
        }
        for not in [
            "memory",
            "notion://docs/x",
            "collection://89abcdef-0123-4567-89ab-cdef01234567x",
            "https://evil.example/0123456789abcdef0123456789abcdef/x",
            "",
        ] {
            assert_eq!(page_id(not), None, "{not}");
        }
    }

    #[test]
    fn a_fetched_page_is_editable_only_when_all_of_it_came_back() {
        let reply = |told: Value| json!({"content": [{"type": "text", "text": told.to_string()}]});
        let text = "<page url=\"u\">\n<properties>{}</properties>\n<content>\n# 周报\n\n- 一\n</content>\n</page>";
        let whole = json!({"metadata": {"type": "page"}, "title": "周报", "url": "https://app.notion.com/p/1", "text": text});
        let got = page(&reply(whole.clone())).unwrap();
        assert_eq!(got["content"], "# 周报\n\n- 一");
        assert_eq!(got["editable"], true);
        assert!(got["read_only_reason"].is_null());
        let mut cut = whole.clone();
        cut["truncated"] = json!(true);
        let cut = page(&reply(cut)).unwrap();
        assert_eq!(cut["editable"], false);
        assert_eq!(
            cut["read_only_reason"],
            "页面内容过长被截断，暂不支持直接编辑。"
        );
        let mut hidden = whole.clone();
        hidden["unknown_block_count"] = json!(2);
        let hidden = page(&reply(hidden)).unwrap();
        assert_eq!(hidden["editable"], false);
        assert_eq!(
            hidden["read_only_reason"],
            "包含暂不支持的特殊块，为避免丢失内容已锁定为只读。"
        );
        let mut table = whole.clone();
        table["metadata"]["type"] = json!("database");
        let table = page(&reply(table)).unwrap();
        assert_eq!(table["editable"], false);
        assert_eq!(
            table["read_only_reason"],
            "数据库或特殊页面暂不支持直接编辑。"
        );
        let mut bare = whole;
        bare["text"] = json!("<page url=\"u\"></page>");
        let bare = page(&reply(bare)).unwrap();
        assert_eq!(
            (
                bare["content"].clone(),
                bare["editable"].clone(),
                bare["read_only_reason"].clone()
            ),
            (json!(""), json!(false), json!("页面结构暂不支持直接编辑。"))
        );
    }

    #[test]
    fn a_week_of_events_keeps_titles_times_and_links_and_drops_cancelled_ones() {
        let long_desc = format!("  {}  ", "a".repeat(CALENDAR_DESC_LIMIT + 50));
        let mut many_attendees: Vec<Value> = (0..22)
            .map(|i| {
                json!({
                    "email": format!("u{i}@example.com"),
                    "displayName": if i == 0 { "Alice" } else { "" },
                    "responseStatus": "accepted",
                    "self": i == 21,
                })
            })
            .collect();
        many_attendees[21]["responseStatus"] = json!("tentative");
        let reply = json!({"items":[
            {
                "id": "evt-1",
                "summary": "周会",
                "start": {"dateTime": "2026-11-11T10:00:00+09:00"},
                "end": {"dateTime": "2026-11-11T11:00:00+09:00"},
                "htmlLink": "https://calendar.google.com/e1",
                "location": "Room A",
                "description": long_desc,
                "hangoutLink": "https://meet.google.com/old",
                "conferenceData": {"entryPoints": [
                    {"entryPointType": "phone", "uri": "tel:+123"},
                    {"entryPointType": "video", "uri": "https://zoom.us/j/12345"},
                ]},
                "organizer": {"displayName": "Lead", "email": "lead@example.com"},
                "attendees": many_attendees,
            },
            {"summary":"取消了","status":"cancelled","start":{"dateTime":"2026-11-11T12:00:00+09:00"}},
            {
                "id": "evt-2",
                "summary": "休假",
                "start": {"date": "2026-11-12"},
                "end": {"date": "2026-11-13"},
                "htmlLink": "javascript:alert(1)",
                "hangoutLink": "javascript:alert(1)",
                "organizer": {"email": "hr@example.com"},
            },
            {"summary":"没有时间"}
        ]});
        let got = events(&reply, "work@example.com");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0]["id"], "evt-1");
        assert_eq!(got[0]["calendar_id"], "work@example.com");
        assert_eq!(got[0]["title"], "周会");
        assert_eq!(got[0]["all_day"], false);
        assert_eq!(got[0]["url"], "https://calendar.google.com/e1");
        assert_eq!(
            got[0]["description"].as_str().unwrap().chars().count(),
            CALENDAR_DESC_LIMIT
        );
        assert_eq!(got[0]["meeting_url"], "https://zoom.us/j/12345");
        assert_eq!(got[0]["organizer"], "Lead");
        assert_eq!(got[0]["self_status"], "tentative");
        let attendees = got[0]["attendees"].as_array().unwrap();
        assert_eq!(attendees.len(), CALENDAR_ATTENDEES_LIMIT);
        assert_eq!(attendees[0]["name"], "Alice");
        assert_eq!(attendees[1]["name"], "u1@example.com");
        assert_eq!(got[1]["id"], "evt-2");
        assert_eq!(got[1]["start"], "2026-11-12");
        assert_eq!(got[1]["all_day"], true);
        assert!(got[1]["url"].is_null());
        assert!(got[1]["meeting_url"].is_null());
        assert_eq!(got[1]["organizer"], "hr@example.com");
    }

    #[test]
    fn structured_errors_map_http_statuses_and_connector_strings() {
        assert_eq!(status_error(401, false).0, StatusCode::UNAUTHORIZED);
        assert_eq!(status_error(403, false).0, StatusCode::FORBIDDEN);
        assert_eq!(status_error(429, false).0, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(status_error(500, false).0, StatusCode::BAD_GATEWAY);
        assert_eq!(status_error(503, false).0, StatusCode::BAD_GATEWAY);
        let read_err = status_error(400, false);
        assert_eq!(read_err.0, StatusCode::BAD_REQUEST);
        assert_eq!(read_err.1, READ_FAILED);
        assert_ne!(status_error(404, false).1, READ_FAILED);
        let write_err = status_error(400, true);
        assert_eq!(write_err.0, StatusCode::BAD_REQUEST);
        assert_eq!(write_err.1, WRITE_FAILED);
        assert_eq!(
            connector_error("Notion answered HTTP 401".into()).0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            connector_error("授权已过期，请重新连接。".into()).0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            connector_error("the token endpoint refused the request (invalid_grant)".into()).0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            connector_error("the token endpoint refused the request (400)".into()).0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            connector_error("Notion answered HTTP 403".into()).0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            connector_error("Notion answered HTTP 429".into()).0,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            connector_error("Notion answered HTTP 502".into()).0,
            StatusCode::BAD_GATEWAY
        );
        for offline in [
            "Connector request failed (network, TLS or timeout)",
            "Could not reach the token endpoint",
            "Notion did not answer",
        ] {
            assert_eq!(connector_error(offline.into()).0, StatusCode::BAD_GATEWAY);
        }
        // A change whose answer was lost may have been made; one never sent was not.
        for lost in [
            "Notion did not answer",
            "Notion returned an unreadable answer",
            "Notion answered HTTP 504",
        ] {
            assert!(
                change_error(lost.into()).1.contains("可能已经生效"),
                "{lost}"
            );
        }
        assert!(status_error(502, true).1.contains("可能已经生效"));
        assert!(status_error(502, false).1.contains("稍后重试"));
        assert!(change_error("Could not reach the token endpoint".into())
            .1
            .contains("连不上"));
        // Sentences this server wrote go on as they are: the client offers to reconnect by them.
        let reconnect = "请重新连接个人 GitHub，单独授权个人仓库";
        assert_eq!(connector_error(reconnect.into()).1, reconnect);
        // MCP tool-level messages mentioning "expired", "forbidden", or "unauthorized" stay 400.
        for tool_msg in [
            "Notion: Share link has expired",
            "Notion: Editing this page is forbidden",
            "Notion: Page 'Unauthorized' not found",
            "Notion: Page 'foo answered HTTP 401' not found",
        ] {
            let err = connector_error(tool_msg.into());
            assert_eq!(err.0, StatusCode::BAD_REQUEST, "{tool_msg}");
            assert_eq!(err.1, tool_msg);
        }
    }

    #[test]
    fn a_google_403_asks_to_reconnect_only_when_the_sign_in_lacks_a_permission() {
        let told = |reason: &str, write| {
            let data = json!({"error": {"errors": [{"reason": reason}]}});
            refused_reply(403, &data, write)
        };
        let reconnect = status_error(403, true).1;
        assert_eq!(told("insufficientPermissions", true).1, reconnect);
        assert_eq!(refused_reply(403, &Value::Null, true).1, reconnect);
        let limited = told("rateLimitExceeded", true);
        assert_eq!(limited.0, StatusCode::TOO_MANY_REQUESTS);
        let read_only = told("forbiddenForNonOrganizer", true);
        assert_eq!(read_only.0, StatusCode::FORBIDDEN);
        assert_ne!(read_only.1, reconnect);
    }

    #[test]
    fn calendar_validation_encoding_windows_and_rsvp_helpers() {
        assert_eq!(valid_calendar_id(None).unwrap(), "primary");
        assert_eq!(
            valid_calendar_id(Some("alice@example.com")).unwrap(),
            "alice@example.com"
        );
        let holiday = "en.usa#holiday@group.v.calendar.google.com";
        assert_eq!(valid_calendar_id(Some(holiday)).unwrap(), holiday);
        assert_eq!(
            encode_path_segment(holiday),
            "en.usa%23holiday%40group.v.calendar.google.com"
        );
        assert_eq!(
            encode_path_segment("alice@example.com"),
            "alice%40example.com"
        );
        for bad_id in [
            "",
            ".",
            "..",
            "a/b",
            "a?b",
            "a%20b",
            "a b",
            "a\nb",
            "a..b",
            &"x".repeat(201),
        ] {
            assert!(valid_calendar_id(Some(bad_id)).is_err(), "{bad_id}");
        }
        assert_eq!(valid_event_id("evt-1_abc").unwrap(), "evt-1_abc");
        for bad_event in ["", ".", "..", "a#b", "a/b", "a?b", "a..b"] {
            assert!(valid_event_id(bad_event).is_err(), "{bad_event}");
        }
        assert_eq!(calendar_window(10_000, 0), (10_000 - 3600, 10_000 + WEEK));
        assert_eq!(
            calendar_window(10_000, 2),
            (10_000 + 2 * WEEK, 10_000 + 3 * WEEK)
        );
        assert_eq!(calendar_window(10_000, -1), (10_000 - WEEK, 10_000));
        assert!(valid_date("2026-11-12"));
        assert!(!valid_date("2026-13-01"));
        assert!(!valid_date("2026-02-31"));
        assert!(valid_datetime("2026-11-11T10:00:00+09:00"));
        assert!(valid_datetime("2026-11-11T10:00:00.123Z"));
        assert!(!valid_datetime("2026-02-31T10:00:00Z"));
        assert!(!valid_datetime("2026-11-11"));
        assert!(!valid_datetime("not-a-date"));
        assert_eq!(
            parse_datetime("2026-11-11T10:00:00+09:00"),
            parse_datetime("2026-11-11T01:00:00Z")
        );
        assert!(
            parse_datetime("2026-11-11T01:00:00.5Z").unwrap()
                > parse_datetime("2026-11-11T01:00:00.123Z").unwrap()
        );
        let event = json!({"attendees":[
            {"email":"a@x.com","responseStatus":"needsAction","self":false},
            {"email":"me@x.com","responseStatus":"needsAction","self":true},
        ]});
        let updated = update_self_attendee(&event, "accepted").unwrap();
        assert_eq!(updated[0]["responseStatus"], "needsAction");
        assert_eq!(updated[1]["responseStatus"], "accepted");
        assert!(update_self_attendee(&json!({"attendees":[]}), "accepted").is_none());
        let omitted = json!({
            "attendeesOmitted": true,
            "attendees": [{"email":"me@x.com","responseStatus":"needsAction","self":true}]
        });
        assert!(update_self_attendee(&omitted, "accepted").is_none());
    }

    #[test]
    fn notion_search_is_the_page_search_whatever_order_the_tools_come_in() {
        let names = ["notion-memory-search", "notion-fetch", "notion-search"];
        assert_eq!(search_tool(&names), Some("notion-search"));
        assert_eq!(search_tool(&["search"]), Some("search"));
        assert_eq!(search_tool(&["notion-fetch"]), None);
    }

    fn text(told: Value) -> Value {
        json!({"content":[{"type":"text","text": told.to_string()}]})
    }

    #[test]
    fn the_sidebar_gives_its_page_sections_in_its_own_order_each_once() {
        let reply = text(json!({"config":{"version":1,"tabs":[
            {"id":"default-home","name":"主页","shortcuts":["new_page"],"sections":[
                "shared",
                {"type":"teamspace","teamspaceUrl":"teamspace://3f005e62-3bd4-81e3"},
                {"type":"database_view","viewUrl":"view://1"},
                "private"]},
            {"id":"default-chats","name":"对话","sections":["chats","private","recents"]}
        ]},"sectionCatalog":[{"id":"favorites"}]}));
        assert_eq!(
            sidebar(&reply),
            [
                "shared",
                "teamspace:3f005e62-3bd4-81e3",
                "private",
                "recents"
            ]
        );
        // Nothing it can list, or no answer at all: the caller falls back to the usual sections.
        assert!(sidebar(&text(json!({"config":{"tabs":[{"sections":["chats"]}]}}))).is_empty());
        assert!(sidebar(&json!({"content":[{"type":"text","text":"not json"}]})).is_empty());
    }

    #[test]
    fn a_teamspace_is_asked_once_by_its_id_whatever_it_is_called() {
        let names = ["notion-search", "notion-list-favorite-pages"];
        let team = |id: &str, name: &str| (id.to_owned(), name.to_owned());
        // One named like a built-in section, and two that share a name.
        let teams = [team("a-1", "收藏"), team("b2", "产品"), team("c3", "产品")];
        let wanted = ["favorites", "teamspace:a1", "private", "teamspaces"].map(str::to_owned);
        let asked: Vec<_> = queue(&wanted, &teams, &names)
            .into_iter()
            .map(|(label, tool, body)| (label, tool, body["teamspace_id"].clone()))
            .collect();
        // No tool lists private pages here, so that section is not asked for.
        assert_eq!(
            asked,
            [
                ("收藏", "notion-list-favorite-pages", Value::Null),
                ("收藏", "notion-search", json!("a-1")),
                ("产品", "notion-search", json!("b2")),
                ("产品", "notion-search", json!("c3")),
            ]
        );
    }

    #[test]
    fn one_tool_lists_every_section_by_its_source() {
        let wanted = SHELVES.map(|(id, ..)| id.to_owned());
        // Its own tool is only asked where Notion has no tool for all of them.
        let names = ["notion-list-private-pages", "notion-list-pages"];
        let asked = queue(&wanted, &[], &names);
        assert!(asked.iter().all(|(_, tool, _)| *tool == names[1]));
        let sources: Vec<_> = asked.iter().map(|(.., body)| &body["source"]).collect();
        assert_eq!(sources, ["favorites", "private", "shared", "recent"]);
        let own = queue(&wanted, &[], &names[..1]);
        assert_eq!(own, [("私人", names[0], json!({"limit": SHELF}))]);
    }

    #[test]
    fn joined_teamspaces_come_with_their_names() {
        let reply = text(
            json!({"joinedTeams":[{"type":"team","id":"3f00-5e62","name":"HQ","role":"owner"}],
            "otherTeams":[{"id":"x","name":"别人的"}]}),
        );
        assert_eq!(joined(&reply), [("3f00-5e62".to_owned(), "HQ".to_owned())]);
        assert_eq!(plain("3f00-5e62"), plain("3f005e62"));
    }

    #[test]
    fn a_section_keeps_what_sits_at_its_top_with_an_icon_and_no_date() {
        let reply = text(json!({"results":[
            {"type":"page","url":"https://app.notion.com/p/1","title":"周报","icon":"📊"},
            {"title":"项目","timestamp":"2026-10-05T17:01:00.000Z"},
            {"title":"网站重新设计","path":"项目"}
        ],"nextCursor":"offset:1"}));
        assert_eq!(
            pages(&reply, SHELF, true).unwrap(),
            vec![
                json!({"title":"周报","url":"https://app.notion.com/p/1","edited":null,"icon":"📊"}),
                json!({"title":"项目","url":null,"edited":null,"icon":null}),
            ]
        );
        assert_eq!(pages(&reply, 1, true).unwrap().len(), 1);
    }

    #[test]
    fn notion_pages_come_from_the_search_tools_json_text() {
        let reply = json!({"content":[
            {"type":"text","text":"{\"results\":[{\"title\":\"周报\",\"url\":\"https://www.notion.so/a\",\"timestamp\":\"2026-11-09\"},{\"title\":\"\"}]}"},
            {"type":"text","text":"not json"}
        ]});
        let got = pages(&reply, PAGES, false).unwrap();
        assert_eq!(
            got,
            vec![
                json!({"title":"周报","url":"https://www.notion.so/a","edited":"2026-11-09","icon":null})
            ]
        );
    }

    #[test]
    fn a_reply_without_a_list_is_not_an_empty_list() {
        assert_eq!(
            pages(&text(json!({"results":[]})), PAGES, false),
            Some(vec![])
        );
        for other in [
            text(json!({"items":[]})),
            json!({"content":[{"type":"text","text":"not json"}]}),
            json!({}),
        ] {
            assert_eq!(pages(&other, PAGES, false), None, "{other}");
        }
    }

    #[tokio::test]
    async fn calendar_handlers_support_list_create_rsvp_and_structured_errors() {
        use axum::{body::to_bytes, extract::Request, response::IntoResponse, Router};
        use std::sync::{Arc, Mutex};

        let seen: Arc<Mutex<Vec<(String, String, Value)>>> = Default::default();
        let mode: Arc<Mutex<u16>> = Arc::new(Mutex::new(200));

        let upstream = Router::new().fallback({
            let seen = seen.clone();
            let mode = mode.clone();
            move |req: Request| {
                let seen = seen.clone();
                let mode = mode.clone();
                async move {
                    let method = req.method().as_str().to_owned();
                    let path = req.uri().path().to_owned();
                    let raw = to_bytes(req.into_body(), 16384).await.unwrap();
                    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                    seen.lock().unwrap().push((method.clone(), path.clone(), body.clone()));
                    let status_override = *mode.lock().unwrap();
                    if status_override != 200 {
                        return StatusCode::from_u16(status_override).unwrap().into_response();
                    }
                    match (method.as_str(), path.as_str()) {
                        ("GET", "/users/me/calendarList") => Json(json!({
                            "items": [
                                {"id": "primary", "summary": "Personal", "primary": true, "backgroundColor": "#4285f4"},
                                {"id": "team@example.com", "summary": "Team", "summaryOverride": "My Team", "backgroundColor": "#0b8043"},
                                {"id": "gone@example.com", "summary": "Old", "deleted": true}
                            ]
                        }))
                        .into_response(),
                        ("GET", "/calendars/team%40example.com/events") => Json(json!({
                            "items": [{
                                "id": "e1",
                                "summary": "Standup",
                                "start": {"dateTime": "2026-11-11T10:00:00Z"},
                                "end": {"dateTime": "2026-11-11T10:30:00Z"},
                                "hangoutLink": "https://meet.google.com/abc"
                            }]
                        }))
                        .into_response(),
                        ("POST", "/calendars/team%40example.com/events") => Json(json!({
                            "id": "e2",
                            "summary": body["summary"],
                            "start": body["start"],
                            "end": body["end"],
                            "location": body["location"],
                            "description": body["description"],
                        }))
                        .into_response(),
                        ("GET", "/calendars/primary/events/evt-1") => Json(json!({
                            "id": "evt-1",
                            "attendees": [
                                {"email": "boss@example.com", "responseStatus": "accepted"},
                                {"email": "me@example.com", "responseStatus": "needsAction", "self": true}
                            ]
                        }))
                        .into_response(),
                        ("GET", "/calendars/primary/events/evt-omitted") => Json(json!({
                            "id": "evt-omitted",
                            "attendeesOmitted": true,
                            "attendees": [
                                {"email": "me@example.com", "responseStatus": "needsAction", "self": true}
                            ]
                        }))
                        .into_response(),
                        ("PATCH", "/calendars/primary/events/evt-1") => Json(json!({"id": "evt-1"})).into_response(),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        a.connectors
            .store
            .update("google", |e| {
                e.fields.insert("access_token".into(), "tok".into());
                e.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let Json(got) = calendar(
            State(a.clone()),
            Query(CalendarQuery {
                week_offset: 99,
                calendar_id: Some("team@example.com".into()),
                fresh: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(got["week_offset"], 8);
        assert_eq!(got["calendar_id"], "team@example.com");
        assert_eq!(got["events"].as_array().unwrap().len(), 1);
        assert_eq!(
            got["events"][0]["meeting_url"],
            "https://meet.google.com/abc"
        );
        assert_eq!(got["calendars"].as_array().unwrap().len(), 2);
        assert_eq!(got["calendars"][1]["name"], "My Team");

        let Json(created) = calendar_create(
            State(a.clone()),
            Json(CalendarCreate {
                calendar_id: Some("team@example.com".into()),
                title: "Design review".into(),
                start: "2026-11-12".into(),
                end: "2026-11-13".into(),
                all_day: true,
                place: Some("Room B".into()),
                description: Some("Notes".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(created["event"]["id"], "e2");
        assert_eq!(created["event"]["all_day"], true);
        assert_eq!(created["event"]["title"], "Design review");

        let Json(rsvp) = calendar_rsvp(
            State(a.clone()),
            Json(CalendarRsvp {
                calendar_id: None,
                event_id: "evt-1".into(),
                status: "accepted".into(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(rsvp, json!({"ok": true, "status": "accepted"}));
        let last_patch = seen.lock().unwrap().last().unwrap().clone();
        assert_eq!(last_patch.0, "PATCH");
        assert_eq!(last_patch.2["attendees"][1]["responseStatus"], "accepted");

        // All-day end == start and timed end <= start are rejected before hitting upstream.
        let before_invalid = seen.lock().unwrap().len();
        let bad_all_day = calendar_create(
            State(a.clone()),
            Json(CalendarCreate {
                calendar_id: None,
                title: "Zero day".into(),
                start: "2026-11-12".into(),
                end: "2026-11-12".into(),
                all_day: true,
                place: None,
                description: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_all_day.0, StatusCode::BAD_REQUEST);
        let bad_timed = calendar_create(
            State(a.clone()),
            Json(CalendarCreate {
                calendar_id: None,
                title: "Reversed".into(),
                start: "2026-11-11T10:00:00+09:00".into(),
                end: "2026-11-11T01:00:00Z".into(),
                all_day: false,
                place: None,
                description: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_timed.0, StatusCode::BAD_REQUEST);
        assert_eq!(seen.lock().unwrap().len(), before_invalid);

        // RSVP refuses to PATCH when attendeesOmitted is true.
        let omitted_err = calendar_rsvp(
            State(a.clone()),
            Json(CalendarRsvp {
                calendar_id: None,
                event_id: "evt-omitted".into(),
                status: "accepted".into(),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(omitted_err.0, StatusCode::BAD_REQUEST);
        assert_eq!(seen.lock().unwrap().last().unwrap().0, "GET");

        // Write 400 returns a write-appropriate fallback error string.
        *mode.lock().unwrap() = 400;
        let write_err = calendar_create(
            State(a.clone()),
            Json(CalendarCreate {
                calendar_id: Some("team@example.com".into()),
                title: "Upstream 400".into(),
                start: "2026-11-12".into(),
                end: "2026-11-13".into(),
                all_day: true,
                place: None,
                description: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(write_err.0, StatusCode::BAD_REQUEST);
        assert_eq!(write_err.1, WRITE_FAILED);

        for (upstream_status, expected) in [
            (401, StatusCode::UNAUTHORIZED),
            (403, StatusCode::FORBIDDEN),
            (429, StatusCode::TOO_MANY_REQUESTS),
            (503, StatusCode::BAD_GATEWAY),
        ] {
            *mode.lock().unwrap() = upstream_status;
            let err = calendar(
                State(a.clone()),
                Query(CalendarQuery {
                    week_offset: 0,
                    calendar_id: Some("team@example.com".into()),
                    fresh: false,
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0, expected, "upstream {upstream_status}");
        }
        server.abort();
    }

    #[tokio::test]
    async fn notion_sidebar_caches_includes_teamspaces_and_save_supports_rename_and_parent() {
        use axum::{body::to_bytes, extract::Request, response::IntoResponse, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        };

        let calls: Arc<Mutex<Vec<(String, Value)>>> = Default::default();
        let list_count = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let calls = calls.clone();
            let list_count = list_count.clone();
            move |req: Request| {
                let calls = calls.clone();
                let list_count = list_count.clone();
                async move {
                    let raw = to_bytes(req.into_body(), 32768).await.unwrap();
                    let msg: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                    let id = msg["id"].clone();
                    match msg["method"].as_str().unwrap_or("") {
                        "initialize" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-06-18"}})).into_response(),
                        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                        "tools/list" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"tools":[
                            {"name":"notion-get-sidebar-tabs"},
                            {"name":"notion-get-teams"},
                            {"name":"notion-list-pages"},
                            {"name":"notion-search"},
                            {"name":"notion-update-page"},
                            {"name":"notion-create-pages"},
                            {"name":"notion-delete-pages"}
                        ]}})).into_response(),
                        "tools/call" => {
                            let name = msg["params"]["name"].as_str().unwrap_or("").to_owned();
                            let args = msg["params"]["arguments"].clone();
                            calls.lock().unwrap().push((name.clone(), args));
                            let reply_json = match name.as_str() {
                                "notion-get-sidebar-tabs" => json!({"config":{"tabs":[{"sections":["private"]}]}}),
                                "notion-get-teams" => json!({"joinedTeams":[{"id":"team-1","name":"Engineering"}]}),
                                "notion-list-pages" => {
                                    list_count.fetch_add(1, Ordering::SeqCst);
                                    json!({"results":[{"title":"Doc","url":"https://app.notion.com/p/0123456789abcdef0123456789abcdef"}]})
                                }
                                "notion-create-pages" => json!({"pages":[{"url":"https://app.notion.com/p/new"}]}),
                                _ => json!({"ok":true}),
                            };
                            Json(json!({"jsonrpc":"2.0","id":id,"result":{
                                "content":[{"type":"text","text":reply_json.to_string()}]
                            }})).into_response()
                        }
                        _ => StatusCode::BAD_REQUEST.into_response(),
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        a.connectors
            .store
            .update("notion", |e| {
                e.fields.insert("access_token".into(), "tok".into());
                e.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let Json(first) = notion(
            State(a.clone()),
            Query(Search {
                q: String::new(),
                fresh: false,
                last: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            first["teamspaces"],
            json!([{"id":"team-1","name":"Engineering"}])
        );
        assert_eq!(list_count.load(Ordering::SeqCst), 1);

        // Second call hits 60s cache without calling upstream again.
        let Json(second) = notion(
            State(a.clone()),
            Query(Search {
                q: String::new(),
                fresh: false,
                last: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(second, first);
        assert_eq!(list_count.load(Ordering::SeqCst), 1);

        // Past its minute the list still comes at once to who asks for the last one, marked so.
        let entry = |a: &App| a.notion_cache.lock().unwrap().entry.take().unwrap();
        let (_, kept) = entry(&a);
        let old = std::time::Instant::now().checked_sub(NOTION_CACHE_TTL);
        a.notion_cache.lock().unwrap().entry = Some((old.unwrap(), kept));
        let Json(last) = notion(
            State(a.clone()),
            Query(Search {
                q: String::new(),
                fresh: false,
                last: true,
            }),
        )
        .await
        .unwrap();
        assert_eq!(last["stale"], true);
        assert_eq!(last["sections"], first["sections"]);
        assert_eq!(list_count.load(Ordering::SeqCst), 1);
        assert!(cached_notion(&a).is_none());

        // `fresh=true` bypasses cache.
        let _ = notion(
            State(a.clone()),
            Query(Search {
                q: String::new(),
                fresh: true,
                last: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(list_count.load(Ordering::SeqCst), 2);

        let workspace = uuid::Uuid::new_v4();
        a.connectors
            .store
            .update("notion", |entry| {
                entry
                    .fields
                    .insert("grant_id".into(), workspace.to_string());
            })
            .unwrap();
        let create = |grant: Option<uuid::Uuid>| {
            let page = serde_json::from_value(json!({
                "title":"Draft", "content":"For this workspace only", "grant_id": grant
            }))
            .unwrap();
            notion_save(State(a.clone()), Json(page))
        };
        let before = calls.lock().unwrap().len();
        for stale in [None, Some(uuid::Uuid::new_v4())] {
            assert!(create(stale).await.is_err());
            assert_eq!(calls.lock().unwrap().len(), before);
        }
        let Json(reconnected) = notion(
            State(a.clone()),
            Query(Search {
                q: String::new(),
                fresh: false,
                last: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(reconnected["grant_id"], json!(workspace));
        let _ = create(Some(workspace)).await.unwrap();
        assert!(calls
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .1
            .get("grant_id")
            .is_none());
        a.connectors
            .store
            .update("notion", |entry| {
                entry.fields.remove("grant_id");
            })
            .unwrap();

        // Save existing page with `title_changed: true` calls both replace_content and update_properties and clears cache.
        let page_hex = "0123456789abcdef0123456789abcdef";
        let _ = notion_save(
            State(a.clone()),
            Json(PageWrite {
                grant_id: None,
                id: Some(page_hex.into()),
                title: "Renamed".into(),
                content: "Body".into(),
                title_changed: true,
                parent_id: None,
            }),
        )
        .await
        .unwrap();
        assert!(cached_notion(&a).is_none());
        {
            let recorded = calls.lock().unwrap();
            let last_two = &recorded[recorded.len() - 2..];
            assert_eq!(last_two[0].1["command"], "replace_content");
            assert_eq!(last_two[1].1["command"], "update_properties");
            assert_eq!(last_two[1].1["properties"]["title"], "Renamed");
        }

        // Create child page under `parent_id` passes `"parent": {"page_id": ...}` without draft mode.
        let Json(created) = notion_save(
            State(a.clone()),
            Json(PageWrite {
                grant_id: None,
                id: None,
                title: "Child".into(),
                content: "Hi".into(),
                title_changed: false,
                parent_id: Some("01234567-89ab-cdef-0123-456789abcdef".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(created["url"], "https://app.notion.com/p/new");
        {
            let recorded = calls.lock().unwrap();
            let last = recorded.last().unwrap();
            assert_eq!(last.0, "notion-create-pages");
            assert_eq!(last.1["parent"], json!({"page_id": page_hex}));
            assert!(last.1.get("creation_mode").is_none());
        }

        // Invalid non-empty `parent_id` is rejected with 400 instead of silently creating a draft.
        let calls_before = calls.lock().unwrap().len();
        let bad_parent = notion_save(
            State(a.clone()),
            Json(PageWrite {
                grant_id: None,
                id: None,
                title: "Bad parent".into(),
                content: "Hi".into(),
                title_changed: false,
                parent_id: Some("team-1".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_parent.0, StatusCode::BAD_REQUEST);
        assert_eq!(calls.lock().unwrap().len(), calls_before);

        // Delete clears cache.
        let gen_before_delete = notion_cache_generation(&a);
        assert!(store_notion_cache(
            &a,
            gen_before_delete,
            json!({"sections": []}),
        ));
        let _ = notion_delete(
            State(a.clone()),
            Json(PageAt {
                grant_id: None,
                id: page_hex.into(),
            }),
        )
        .await
        .unwrap();
        assert!(cached_notion(&a).is_none());
        // Stale generation from before clear_notion_cache cannot repopulate the cache.
        assert!(!store_notion_cache(
            &a,
            gen_before_delete,
            json!({"sections": [{"label": "stale"}]}),
        ));
        assert!(cached_notion(&a).is_none());

        // Disconnecting Notion prevents serving any cached data even if an entry exists.
        let gen_now = notion_cache_generation(&a);
        assert!(store_notion_cache(
            &a,
            gen_now,
            json!({"sections": [{"label": "private"}]}),
        ));
        a.connectors.disconnect("notion").unwrap();
        let unlinked_err = notion(
            State(a.clone()),
            Query(Search {
                q: String::new(),
                fresh: false,
                last: false,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(unlinked_err.0, StatusCode::BAD_REQUEST);

        server.abort();
    }

    #[test]
    fn clear_notion_cache_bumps_generation_and_rejects_stale_inflight_writes() {
        let a = crate::solo_app();
        let stale_gen = notion_cache_generation(&a);
        clear_notion_cache(&a);
        assert_ne!(notion_cache_generation(&a), stale_gen);
        assert!(!store_notion_cache(
            &a,
            stale_gen,
            json!({"sections": [{"label": "stale"}]}),
        ));
        assert!(cached_notion(&a).is_none());
        let fresh_gen = notion_cache_generation(&a);
        assert!(store_notion_cache(
            &a,
            fresh_gen,
            json!({"sections": [{"label": "fresh"}]}),
        ));
        assert_eq!(
            cached_notion(&a),
            Some(json!({"sections": [{"label": "fresh"}]}))
        );
    }

    #[tokio::test]
    async fn a_busy_calendar_week_is_read_whole() {
        let items: Vec<Value> = (0..EVENTS)
            .map(|n| {
                json!({
                    "id": format!("e{n}"),
                    "summary": "Fixture",
                    "description": "x".repeat(8 * 1024),
                    "start": {"dateTime": "2026-11-11T10:00:00Z"},
                    "end": {"dateTime": "2026-11-11T10:30:00Z"}
                })
            })
            .collect();
        let upstream = axum::Router::new().fallback(move || async move {
            Json(json!({"kind": "calendar#events", "items": items}))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        a.connectors
            .store
            .update("google", |e| {
                e.fields.insert("access_token".into(), "tok".into());
                e.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let query = CalendarQuery {
            week_offset: 0,
            calendar_id: None,
            fresh: false,
        };
        let week = calendar(State(a), Query(query)).await.unwrap().0;
        assert_eq!(week["events"].as_array().unwrap().len(), EVENTS);
        server.abort();
    }

    #[tokio::test]
    async fn calendar_caches_list_across_weeks_and_invalidates_on_write_and_token_change() {
        use axum::{extract::Request, response::IntoResponse, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let list_calls = Arc::new(AtomicUsize::new(0));
        let event_calls = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().fallback({
            let list_calls = list_calls.clone();
            let event_calls = event_calls.clone();
            move |req: Request| {
                let list_calls = list_calls.clone();
                let event_calls = event_calls.clone();
                async move {
                    match (req.method().as_str(), req.uri().path()) {
                        ("GET", "/users/me/calendarList") => {
                            list_calls.fetch_add(1, Ordering::SeqCst);
                            Json(json!({
                                "items": [{"id": "primary", "summary": "Personal", "primary": true}]
                            }))
                            .into_response()
                        }
                        ("GET", "/calendars/primary/events") => {
                            let n = event_calls.fetch_add(1, Ordering::SeqCst) + 1;
                            Json(json!({
                                "kind": "calendar#events",
                                "items": [{
                                    "id": format!("e{n}"),
                                    "summary": format!("Event {n}"),
                                    "start": {"dateTime": "2026-11-11T10:00:00Z"},
                                    "end": {"dateTime": "2026-11-11T10:30:00Z"}
                                }]
                            }))
                            .into_response()
                        }
                        ("POST", "/calendars/primary/events") => Json(json!({
                            "id": "created",
                            "summary": "New",
                            "start": {"date": "2026-11-12"},
                            "end": {"date": "2026-11-13"}
                        }))
                        .into_response(),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        a.connectors
            .store
            .update("google", |e| {
                e.fields.insert("access_token".into(), "tok-1".into());
                e.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

        let read_week = |week_offset: i32, fresh: bool| {
            let a = a.clone();
            async move {
                calendar(
                    State(a),
                    Query(CalendarQuery {
                        week_offset,
                        calendar_id: None,
                        fresh,
                    }),
                )
                .await
                .unwrap()
                .0
            }
        };

        // First read populates both calendarList and week 0 events.
        let w0 = read_week(0, false).await;
        assert_eq!(w0["events"][0]["id"], "e1");
        assert_eq!(list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(event_calls.load(Ordering::SeqCst), 1);

        // Repeat read of week 0 hits both caches (0 upstream calls).
        let w0_cached = read_week(0, false).await;
        assert_eq!(w0_cached["events"][0]["id"], "e1");
        assert_eq!(list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(event_calls.load(Ordering::SeqCst), 1);

        // Week 1 reuses cached calendarList (only 1 events call, 0 list calls).
        let w1 = read_week(1, false).await;
        assert_eq!(w1["events"][0]["id"], "e2");
        assert_eq!(list_calls.load(Ordering::SeqCst), 1);
        assert_eq!(event_calls.load(Ordering::SeqCst), 2);

        // fresh=true bypasses both caches.
        let w0_fresh = read_week(0, true).await;
        assert_eq!(w0_fresh["events"][0]["id"], "e3");
        assert_eq!(list_calls.load(Ordering::SeqCst), 2);
        assert_eq!(event_calls.load(Ordering::SeqCst), 3);

        // Creating an event invalidates cached events while keeping calendarList warm.
        let _ = calendar_create(
            State(a.clone()),
            Json(CalendarCreate {
                calendar_id: None,
                title: "New".into(),
                start: "2026-11-12".into(),
                end: "2026-11-13".into(),
                all_day: true,
                place: None,
                description: None,
            }),
        )
        .await
        .unwrap();
        let w0_after_create = read_week(0, false).await;
        assert_eq!(w0_after_create["events"][0]["id"], "e4");
        assert_eq!(list_calls.load(Ordering::SeqCst), 2);
        assert_eq!(event_calls.load(Ordering::SeqCst), 4);

        // Switching the Google token invalidates both calendarList and events.
        a.connectors
            .store
            .update("google", |e| {
                e.fields.insert("access_token".into(), "tok-2".into());
            })
            .unwrap();
        let w0_new_tok = read_week(0, false).await;
        assert_eq!(w0_new_tok["events"][0]["id"], "e5");
        assert_eq!(list_calls.load(Ordering::SeqCst), 3);
        assert_eq!(event_calls.load(Ordering::SeqCst), 5);

        server.abort();
    }

    /// A Bot's own request, a write whose answer was lost and a read that began before a
    /// refresh: none of them may leave an older week behind.
    #[tokio::test]
    async fn no_calendar_write_or_slow_read_leaves_an_older_week_cached() {
        use axum::{extract::Request, response::IntoResponse, Router};
        use std::sync::{
            atomic::{AtomicU64, AtomicUsize, Ordering},
            Arc,
        };
        use std::time::Duration;

        let asked = Arc::new(AtomicUsize::new(0));
        let wait = Arc::new(AtomicU64::new(0));
        let upstream = Router::new().fallback({
            let (asked, wait) = (asked.clone(), wait.clone());
            move |req: Request| {
                let (asked, wait) = (asked.clone(), wait.clone());
                async move {
                    match (req.method().as_str(), req.uri().path()) {
                        ("GET", "/users/me/calendarList") => {
                            Json(json!({"items": [{"id": "primary", "primary": true}]}))
                                .into_response()
                        }
                        ("GET", _) => {
                            let n = asked.fetch_add(1, Ordering::SeqCst) + 1;
                            let wait = wait.swap(0, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(wait)).await;
                            Json(json!({"kind": "calendar#events", "items": [{
                                "id": format!("e{n}"),
                                "start": {"date": "2026-11-11"},
                                "end": {"date": "2026-11-12"}
                            }]}))
                            .into_response()
                        }
                        _ => StatusCode::GATEWAY_TIMEOUT.into_response(),
                    }
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = crate::solo_app();
        a.connectors
            .store
            .update("google", |e| {
                e.fields.insert("access_token".into(), "tok-1".into());
                e.fields.insert("expires_at".into(), "0".into());
            })
            .unwrap();
        a.connectors
            .oauth_test_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let week = |fresh: bool| {
            let a = a.clone();
            async move {
                let query = CalendarQuery {
                    week_offset: 0,
                    calendar_id: None,
                    fresh,
                };
                let reply = calendar(State(a), Query(query)).await.unwrap().0;
                reply["events"][0]["id"].as_str().unwrap().to_owned()
            }
        };

        assert_eq!(week(false).await, "e1");
        assert_eq!(week(false).await, "e1");
        // The widget's own write, unanswered.
        let lost = calendar_create(
            State(a.clone()),
            Json(CalendarCreate {
                calendar_id: None,
                title: "New".into(),
                start: "2026-11-12".into(),
                end: "2026-11-13".into(),
                all_day: true,
                place: None,
                description: None,
            }),
        )
        .await;
        assert!(lost.is_err());
        assert_eq!(week(false).await, "e2");
        // A Bot's request past the widget.
        let request = serde_json::from_value(json!({
            "connector": "calendar",
            "method": "POST",
            "path": "/calendars/primary/events",
            "body": {"summary": "New"}
        }))
        .unwrap();
        let lost = a.connectors.request(&a, &request).await;
        assert_eq!(lost.unwrap()["status"], 504);
        assert_eq!(week(false).await, "e3");

        // A refresh overtakes a slow read: what the slow one brings is not kept.
        a.connectors.clear_calendar_cache();
        wait.store(300, Ordering::SeqCst);
        let slow = tokio::spawn(week(false));
        while asked.load(Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(week(true).await, "e5");
        assert_eq!(slow.await.unwrap(), "e4");
        assert_eq!(week(false).await, "e5");
        server.abort();
    }

    #[tokio::test]
    async fn a_change_that_never_left_is_not_said_to_be_possibly_made() {
        let a = crate::solo_app();
        for vault in ["google", "notion"] {
            a.connectors
                .store
                .update(vault, |e| {
                    e.fields.insert("access_token".into(), "tok-1".into());
                    e.fields.insert("expires_at".into(), "0".into());
                })
                .unwrap();
        }
        a.connectors.oauth_test_base("http://127.0.0.1:1".into());
        let page = a
            .connectors
            .notion_page_tool(&a, "notion-create-pages", json!({}), None)
            .await
            .map_err(change_error);
        assert!(page.unwrap_err().1.contains("连不上"));

        // Takes each request and hangs up.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let taken = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut [0; 4096]).await;
            }
        });
        for (base, told) in [
            ("http://127.0.0.1:1".to_owned(), "连不上"),
            (taken, "可能已经生效"),
        ] {
            a.connectors.oauth_test_base(base);
            let event = calendar_create(
                State(a.clone()),
                Json(CalendarCreate {
                    calendar_id: None,
                    title: "New".into(),
                    start: "2026-11-12".into(),
                    end: "2026-11-13".into(),
                    all_day: true,
                    place: None,
                    description: None,
                }),
            )
            .await;
            let error = event.unwrap_err();
            assert!(error.1.contains(told), "{told}: {}", error.1);
        }
        server.abort();
    }
}
