//! Virtual message rows and safe approval/question cards.
use super::*;
use crate::composition::{MessageReply, ReplyFrom};

#[path = "timeline/approvals.rs"]
pub(crate) mod approvals;

pub(super) const REPLY_WIDTH: f32 = 740.0;

pub(super) fn owner_gutter(s: &State) -> f32 {
    if s.avatars_owner { 40.0 } else { 0.0 }
}

fn stamp(message: &Value) -> Option<&str> {
    message["created_at"]
        .as_str()
        .or_else(|| message["timestamp"].as_str())
}

#[derive(Clone)]
struct CachedTimestamp {
    date: Option<chrono::NaiveDate>,
    hhmm: Option<std::sync::Arc<str>>,
}

const TIMESTAMP_CACHE_CAP: usize = 512;
const TZ_OFFSET_REFRESH: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Default)]
struct TimestampCache {
    tz_offset_secs: i32,
    tz_checked_at: Option<std::time::Instant>,
    entries: std::collections::HashMap<String, CachedTimestamp>,
    order: std::collections::VecDeque<String>,
}

impl TimestampCache {
    fn refresh_tz(&mut self) {
        let now = std::time::Instant::now();
        if self
            .tz_checked_at
            .is_some_and(|at| now.saturating_duration_since(at) < TZ_OFFSET_REFRESH)
        {
            return;
        }
        let offset = chrono::Local::now().offset().local_minus_utc();
        self.tz_checked_at = Some(now);
        if offset != self.tz_offset_secs {
            self.tz_offset_secs = offset;
            self.entries.clear();
            self.order.clear();
        }
    }

    fn get_or_parse(&mut self, raw: &str) -> CachedTimestamp {
        self.refresh_tz();
        if let Some(hit) = self.entries.get(raw) {
            return hit.clone();
        }
        use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, Timelike};
        let naive = DateTime::parse_from_rfc3339(raw)
            .map(|time| time.with_timezone(&Local).naive_local())
            .or_else(|_| {
                NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
                    .map(|time| time.and_utc().with_timezone(&Local).naive_local())
            })
            .ok();
        let date = naive.map(|t| t.date()).or_else(|| {
            raw.get(..10)
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        });
        let hhmm = naive.map(|t| {
            let formatted = format!("{:02}:{:02}", t.hour(), t.minute());
            std::sync::Arc::<str>::from(formatted)
        });
        let parsed = CachedTimestamp { date, hhmm };
        let key = raw.to_owned();
        if self.entries.insert(key.clone(), parsed.clone()).is_none() {
            self.order.push_back(key);
            while self.entries.len() > TIMESTAMP_CACHE_CAP {
                let Some(evict) = self.order.pop_front() else {
                    break;
                };
                self.entries.remove(&evict);
            }
        }
        parsed
    }
}

thread_local! {
    static TIMESTAMP_CACHE: std::cell::RefCell<TimestampCache> =
        std::cell::RefCell::new(TimestampCache::default());
}

fn cached_timestamp(message: &Value) -> Option<CachedTimestamp> {
    let raw = stamp(message)?;
    Some(TIMESTAMP_CACHE.with(|cache| cache.borrow_mut().get_or_parse(raw)))
}

fn message_day(message: &Value) -> Option<chrono::NaiveDate> {
    cached_timestamp(message).and_then(|ts| ts.date)
}

/// One to three emoji and nothing else: said large, with no bubble around them.
fn emoji_only(text: &str) -> bool {
    let (mut count, mut joined) = (0, false);
    for c in text.trim().chars() {
        match c as u32 {
            0x200D => joined = true,
            // A variation mark and a skin tone belong to the emoji before them.
            0xFE0F | 0x1F3FB..=0x1F3FF => {}
            0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF => {
                count += usize::from(!joined);
                joined = false;
            }
            _ => return false,
        }
    }
    (1..=3).contains(&count)
}

fn system_note(s: &State, message: &Value, k: &Kit) -> El {
    if message["notice"] == true {
        if s.developer
            && message["ssh_deployment_setup"] == true
            && s.hooks.session().is_team_admin(s)
            && let Some(bot) = s.bots.iter().find(|bot| {
                bot["team"]["role"] == "admin" && bot["id"].as_str() == s.selected.as_deref()
            })
            && let Some(id) = bot["id"].as_str()
        {
            let id = id.to_owned();
            return row().child(
                link_capsule(
                    k,
                    "ssh-deployment-setup",
                    &tr("配置 SSH / SFTP"),
                    k.c.text_accent,
                    None,
                )
                .on_press(move |s: &mut State| {
                    if s.selected.as_deref() == Some(id.as_str()) {
                        vault::open_ssh_form(s, &id);
                    }
                }),
            );
        }
        let body = message["text"].as_str().unwrap_or("");
        let warning = reply_warning(
            k,
            text(body)
                .key("system-notice")
                .font(font(k, 12.0, 400.0).lh(line(k, 19.2)))
                .color(k.c.text_weak)
                .min_w(0.0)
                .wrap_anywhere()
                .selectable(true),
            true,
        );
        if message["execution_permission"] == true
            && let Some(id) = s.selected.as_deref()
            && let Some(bot) = s.bots.iter().find(|bot| bot["id"] == id)
            && let Some(action) =
                super::notice::recovery_button(s, k, body, Some(bot), Some(message))
        {
            return row()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(warning)
                .child(action);
        }
        return warning;
    }
    let origin = message["origin"].as_str().unwrap_or("");
    if origin == "compact" {
        let body_text = message["text"].as_str().unwrap_or("").trim();
        let running = message["running"] == true;
        let label = if running {
            tr("正在压缩上下文…")
        } else {
            tr("已压缩上下文")
        };
        let key = format!("compact-note-{}-{}", s.draft_key(), message["id"]);
        let opened = !running && !body_text.is_empty() && s.edits.contains_key(&key);
        let toggle = key.clone();
        let can_open = !running && !body_text.is_empty();
        let change = move |s: &mut State| {
            if !can_open {
                return;
            }
            if s.edits.remove(&toggle).is_none() {
                s.edits.insert(toggle.clone(), rune::TextEdit::default());
            }
        };
        let mut chip = row()
            .key(key.clone())
            .label(&label)
            .min_w(0.0)
            .shrink()
            .min_h(24.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .fill(crate::theme::well_fill(k))
            .child(
                rune::icon(&super::icons::SPARKLES, 13.0)
                    .color(k.c.text_muted)
                    .a11y_hidden(),
            )
            .child(
                text(label)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .shrink()
                    .truncate()
                    .max_lines(1),
            );
        if can_open {
            chip = chip
                .role("button")
                .expanded(opened)
                .focusable(true)
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::PILL)
                .child(disclosure_chevron(k, opened))
                .on_press(change.clone())
                .on_key(move |s, event, tx| {
                    if event.key != rune::Key::Enter || event.mods != rune::Mods::default() {
                        return false;
                    }
                    if !tx.key_repeat() {
                        change(s);
                    }
                    true
                });
        }
        let divider = row()
            .w_full()
            .py(4.0)
            .gap(10.0)
            .center_y()
            .child(el().grow(1.0).h(1.0).fill(k.c.border_muted).a11y_hidden())
            .child(chip)
            .child(el().grow(1.0).h(1.0).fill(k.c.border_muted).a11y_hidden());
        let mut block = col().w_full().min_w(0.0).gap(4.0).child(divider);
        if opened {
            let body = super::markdown::render(s, body_text, false, 12.0, k);
            block = block.child(
                row()
                    .key(format!("{key}-body"))
                    .ml(12.0)
                    .py(4.0)
                    .gap(10.0)
                    .min_w(0.0)
                    .items_stretch()
                    .child(el().w(1.0).fill(k.c.border_muted).a11y_hidden())
                    .child(body.min_w(0.0).shrink()),
            );
        }
        return block;
    }
    let from = message["from"].as_str().unwrap_or("");
    let title = match origin {
        "setup" => tr("本地对话总结"),
        "routine" => tr("定时任务"),
        "pulls" => tr("PR 有新进展"),
        "delegate" => genmubot_client_core::i18n::t("{0} 派来的活", &[from]),
        "report" => genmubot_client_core::i18n::t("{0} 交回的结果", &[from]),
        _ => return el(),
    };
    let key = format!("system-note-{}-{}", s.draft_key(), message["id"]);
    let opened = s.edits.contains_key(&key);
    let toggle = key.clone();
    let change = move |s: &mut State| {
        if s.edits.remove(&toggle).is_none() {
            s.edits.insert(toggle.clone(), rune::TextEdit::default());
        }
    };
    let summary = row()
        .key(key.clone())
        .role("button")
        .label(&title)
        .expanded(opened)
        .focusable(true)
        .min_h(24.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .self_start()
        .radius(crate::theme::radius::XS)
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::XS)
        .child(
            text(title)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap(),
        )
        .child(disclosure_chevron(k, opened))
        .on_press(change.clone())
        .on_key(move |s, event, tx| {
            if event.key != rune::Key::Enter || event.mods != rune::Mods::default() {
                return false;
            }
            if !tx.key_repeat() {
                change(s);
            }
            true
        });
    let mut note = col().w_full().min_w(0.0).gap(2.0).child(summary);
    if opened {
        let body = message["text"].as_str().unwrap_or("");
        let body = if matches!(origin, "setup" | "delegate" | "report") {
            super::markdown::render(s, body, false, 12.0, k)
        } else {
            text(body)
                .font(font(k, 12.0, 400.0).lh(line(k, 19.2)))
                .color(k.c.text_muted)
                .wrap_anywhere()
                .selectable(true)
        };
        note = note.child(
            row()
                .key(format!("{key}-body"))
                .ml(12.0)
                .py(2.0)
                .gap(10.0)
                .min_w(0.0)
                .items_stretch()
                .child(el().w(1.0).fill(k.c.border_muted).a11y_hidden())
                .child(body.min_w(0.0).shrink()),
        );
    }
    note
}

const MESSAGE_LINE: &str = "message-line";
const MESSAGE_BUBBLE: &str = "message-bubble";

fn tools_entry(s: &State, message: &Value) -> Option<i64> {
    if !s.ready
        || !matches!(
            message["role"].as_str(),
            Some("user" | "assistant" | "file")
        )
    {
        return None;
    }
    message["entry"].as_i64().filter(|id| *id > 0)
}

fn reply_part(message: &Value, entry: i64) -> Option<(usize, &Value)> {
    let parts = message["parts"].as_array()?;
    // Single messages and large emoji are drawn as one body.
    if parts.len() < 2 || emoji_only(message["text"].as_str().unwrap_or_default()) {
        return None;
    }
    parts
        .iter()
        .enumerate()
        .find(|(_, part)| part["id"].as_i64() == Some(entry))
}

/// The virtual row prefix lets Rune mount a reply before centring the part inside it.
/// Multipart replies put their actions below the bubble, so there is no hover wrapper.
pub(crate) fn message_search_target(s: &State, index: usize, entry: i64) -> String {
    let message = &s.messages[index];
    let row = s.message_key_at(index);
    let Some((index, part)) = reply_part(message, entry) else {
        return row.into_owned();
    };
    let part = crate::presentation::message_key(part, index);
    format!("{row}/{MESSAGE_LINE}/{MESSAGE_BUBBLE}/{part}")
}

fn highlight_search_match(node: El, k: &Kit) -> El {
    node.radius(crate::theme::radius::MD)
        .fill(k.c.bg_accent.alpha(0.16))
}

pub(super) struct TimelineIndex {
    task_host: std::collections::HashMap<String, (usize, bool)>,
    task_changes: std::collections::HashMap<String, usize>,
    pub(super) pull_rows: Vec<usize>,
    task_authors: std::collections::HashMap<String, Vec<usize>>,
    reactions_by_entry: std::collections::HashMap<i64, Vec<usize>>,
    last_user: Option<usize>,
    prev_assistant: Vec<Option<usize>>,
    selected_bot: Option<usize>,
    unread_divider_row: Option<usize>,
}

struct TimelineIndexKey {
    session: Option<u32>,
    selected: Option<String>,
    thread: Option<String>,
    private_thread: Option<String>,
    message_keys_revision: u64,
    messages_len: usize,
    reactions_len: usize,
    unread_divider_after: Option<i64>,
    fingerprint: Option<(u64, u64)>,
    shape: u64,
}

impl TimelineIndexKey {
    fn same_list(&self, s: &State) -> bool {
        self.session == s.backend_session
            && self.fingerprint.is_some() == s.chat_ui_fingerprint.is_some()
            && self.message_keys_revision == s.message_keys_revision
            && self.messages_len == s.messages.len()
            && self.reactions_len == s.reactions.len()
            && self.unread_divider_after == s.unread_divider_after
            && self.selected.as_deref() == s.selected.as_deref()
            && self.thread.as_deref() == s.thread.as_deref()
            && self.private_thread.as_deref() == s.private_thread.as_deref()
    }

    // A snapshot has no controller fingerprint. A new streaming chunk has a new
    // fingerprint but usually leaves all positions in the index intact.
    fn shape(s: &State) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        for message in &s.messages {
            let role = message["role"].as_str();
            role.hash(&mut hash);
            match role {
                Some("assistant" | "plan") => {
                    message["task_id"].as_str().hash(&mut hash);
                    (message["notice"] == true).hash(&mut hash);
                    (message["activity"].is_object() || message["steps"].is_array())
                        .hash(&mut hash);
                }
                Some("changes") => message["task_id"].as_str().hash(&mut hash),
                Some("user") => message["author"].hash(&mut hash),
                _ => {}
            }
            if s.chat_ui_fingerprint.is_some() {
                message["result"]["pulls"].is_array().hash(&mut hash);
                authored_task(message).hash(&mut hash);
            }
            if s.unread_divider_after.is_some() {
                crate::model::message_entry_id(message).hash(&mut hash);
            }
        }
        for reaction in &s.reactions {
            reaction["entry"].as_i64().hash(&mut hash);
        }
        hash.finish()
    }

    fn of(s: &State, shape: u64) -> Self {
        Self {
            session: s.backend_session,
            selected: s.selected.clone(),
            thread: s.thread.clone(),
            private_thread: s.private_thread.clone(),
            message_keys_revision: s.message_keys_revision,
            messages_len: s.messages.len(),
            reactions_len: s.reactions.len(),
            unread_divider_after: s.unread_divider_after,
            fingerprint: s.chat_ui_fingerprint,
            shape,
        }
    }
}

fn authored_task(message: &Value) -> Option<&str> {
    message["author"]["user"].as_str()?;
    message["task_id"].as_str()
}

fn selected_bot_index(s: &State) -> Option<usize> {
    let id = s.selected.as_deref()?;
    s.bots.iter().position(|bot| bot["id"].as_str() == Some(id))
}

thread_local! {
    static TIMELINE_INDEX_CACHE: std::cell::RefCell<
        Option<(TimelineIndexKey, std::sync::Arc<TimelineIndex>)>,
    > = const { std::cell::RefCell::new(None) };
    #[cfg(test)]
    static TIMELINE_INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn clear_cache() {
    TIMELINE_INDEX_CACHE.with(|cache| *cache.borrow_mut() = None);
    TIMESTAMP_CACHE.with(|cache| *cache.borrow_mut() = TimestampCache::default());
}

#[cfg(test)]
pub(crate) fn reset_timeline_index_cache_for_test() {
    clear_cache();
    TIMELINE_INDEX_BUILDS.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn timeline_index_build_count() -> usize {
    TIMELINE_INDEX_BUILDS.with(std::cell::Cell::get)
}

impl TimelineIndex {
    pub(super) fn cached(s: &State) -> std::sync::Arc<Self> {
        TIMELINE_INDEX_CACHE.with(|cache| {
            let mut slot = cache.borrow_mut();
            let shape = if let Some((key, index)) = slot.as_mut()
                && key.same_list(s)
                && index.selected_bot == selected_bot_index(s)
            {
                // The controller already fingerprinted every message and reaction
                // off the UI thread. Typing or hovering need not walk the history.
                if key.fingerprint.is_some() && key.fingerprint == s.chat_ui_fingerprint {
                    return std::sync::Arc::clone(index);
                }
                let shape = TimelineIndexKey::shape(s);
                if shape == key.shape {
                    key.fingerprint = s.chat_ui_fingerprint;
                    return std::sync::Arc::clone(index);
                }
                shape
            } else {
                TimelineIndexKey::shape(s)
            };
            let key = TimelineIndexKey::of(s, shape);
            let built = std::sync::Arc::new(Self::build(s));
            *slot = Some((key, std::sync::Arc::clone(&built)));
            built
        })
    }

    pub(super) fn build(s: &State) -> Self {
        #[cfg(test)]
        TIMELINE_INDEX_BUILDS.with(|count| count.set(count.get() + 1));
        let mut task_host: std::collections::HashMap<String, (usize, bool)> =
            std::collections::HashMap::new();
        let mut task_changes = std::collections::HashMap::new();
        let mut pull_rows = Vec::new();
        let mut task_authors = std::collections::HashMap::<String, Vec<usize>>::new();
        let mut prev_assistant = Vec::with_capacity(s.messages.len());
        let mut last_assistant = None;
        let mut last_user = None;
        for (i, m) in s.messages.iter().enumerate() {
            prev_assistant.push(last_assistant);
            if s.chat_ui_fingerprint.is_some() {
                if m["result"]["pulls"].is_array() {
                    pull_rows.push(i);
                }
                if let Some(task) = authored_task(m) {
                    task_authors.entry(task.to_owned()).or_default().push(i);
                }
            }
            let role = m["role"].as_str().unwrap_or("");
            if role == "assistant" {
                last_assistant = Some(i);
            } else if role == "user" {
                last_user = Some(i);
            }
            if let Some(task) = m["task_id"].as_str().filter(|id| !id.is_empty()) {
                if matches!(role, "assistant" | "plan") && m["notice"] != true {
                    let rich = m["activity"].is_object() || m["steps"].is_array();
                    task_host
                        .entry(task.to_owned())
                        .and_modify(|(best_idx, best_rich)| {
                            if rich >= *best_rich {
                                *best_idx = i;
                                *best_rich = rich;
                            }
                        })
                        .or_insert((i, rich));
                } else if role == "changes" {
                    task_changes.entry(task.to_owned()).or_insert(i);
                }
            }
        }
        let mut reactions_by_entry: std::collections::HashMap<i64, Vec<usize>> =
            std::collections::HashMap::new();
        for (idx, mark) in s.reactions.iter().enumerate() {
            if let Some(entry) = mark["entry"].as_i64() {
                reactions_by_entry.entry(entry).or_default().push(idx);
            }
        }
        let selected_bot = selected_bot_index(s);
        let unread_divider_row = unread_divider_row(s);
        Self {
            task_host,
            task_changes,
            pull_rows,
            task_authors,
            reactions_by_entry,
            last_user,
            prev_assistant,
            selected_bot,
            unread_divider_row,
        }
    }

    pub(super) fn has_other_author(s: &State, task: &str) -> bool {
        if s.chat_ui_fingerprint.is_none() {
            return s
                .messages
                .iter()
                .any(|m| m["task_id"] == task && s.other_author(m).is_some());
        }
        // Index positions only. The current user's identity is checked at use time.
        Self::cached(s).task_authors.get(task).is_some_and(|rows| {
            rows.iter()
                .any(|&i| s.other_author(&s.messages[i]).is_some())
        })
    }

    pub(super) fn host<'a>(&self, s: &'a State, task: &Value) -> Option<&'a Value> {
        let task = task.as_str().filter(|id| !id.is_empty())?;
        let (idx, _) = *self.task_host.get(task)?;
        s.messages.get(idx)
    }

    pub(super) fn changes<'a>(&self, s: &'a State, task: &Value) -> Option<&'a Value> {
        let task = task.as_str().filter(|id| !id.is_empty())?;
        let idx = *self.task_changes.get(task)?;
        s.messages.get(idx)
    }

    fn reaction_indices(&self, m: &Value) -> std::borrow::Cow<'_, [usize]> {
        if self.reactions_by_entry.is_empty() {
            return std::borrow::Cow::Borrowed(&[]);
        }
        let mut single: Option<(i64, &[usize])> = None;
        let mut merged: Option<Vec<usize>> = None;
        for id in m["id"]
            .as_i64()
            .into_iter()
            .chain(crate::presentation::entry_ids(m))
        {
            let Some(indices) = self.reactions_by_entry.get(&id) else {
                continue;
            };
            match (&mut merged, single) {
                (Some(vec), _) => vec.extend_from_slice(indices),
                (None, None) => single = Some((id, indices.as_slice())),
                (None, Some((first_id, first))) => {
                    if id == first_id {
                        continue;
                    }
                    let mut vec = Vec::with_capacity(first.len() + indices.len());
                    vec.extend_from_slice(first);
                    vec.extend_from_slice(indices);
                    merged = Some(vec);
                }
            }
        }
        if let Some(mut vec) = merged {
            vec.sort_unstable();
            vec.dedup();
            std::borrow::Cow::Owned(vec)
        } else if let Some((_, slice)) = single {
            std::borrow::Cow::Borrowed(slice)
        } else {
            std::borrow::Cow::Borrowed(&[])
        }
    }
}

#[cfg(test)]
pub(super) fn message_row(s: &State, i: usize, k: &Kit, settings_width: f32) -> El {
    message_row_indexed(s, i, k, settings_width, None)
}

pub(super) fn message_row_indexed(
    s: &State,
    i: usize,
    k: &Kit,
    settings_width: f32,
    index: Option<&TimelineIndex>,
) -> El {
    let m = &s.messages[i];
    let role = m["role"].as_str().unwrap_or("");
    let task_host = |task: &Value| match index {
        Some(idx) => idx.host(s, task),
        None => super::changes::host(s, task),
    };
    // A run's changes sit on its reply's own line; alone, they keep close under what is above.
    // Outside developer mode only what the run delivered, if anything.
    if role == "changes"
        && (task_host(&m["task_id"]).is_some() || super::changes::shown(s, m).is_none())
    {
        return col();
    }
    let noted = s.messages.get(i + 1).is_some_and(|next| {
        next["role"] == "changes"
            && next["task_id"] == m["task_id"]
            && task_host(&next["task_id"]).is_none()
            && super::changes::shown(s, next).is_some()
    });
    let mut entry = col()
        .w_full()
        .min_w(0.0)
        .pb(if noted { 2.0 } else { 16.0 })
        .gap(8.0);
    let search_hit = s.search.highlight.map(|(id, _)| id);
    let highlighted_part = search_hit.and_then(|id| reply_part(m, id).map(|(index, _)| index));
    if highlighted_part.is_none()
        && search_hit.is_some_and(|id| crate::presentation::has_entry(m, id))
    {
        entry = highlight_search_match(entry, k);
    }
    // Over a bot's first reply of each day: the date and when it answered.
    let prev_assistant_msg = match index {
        Some(idx) => idx
            .prev_assistant
            .get(i)
            .copied()
            .flatten()
            .and_then(|j| s.messages.get(j)),
        None => s.messages[..i]
            .iter()
            .rev()
            .find(|before| before["role"] == "assistant"),
    };
    let timestamp = cached_timestamp(m);
    if role == "assistant"
        && let Some(ts) = &timestamp
        && let (Some(date), Some(hhmm)) = (ts.date, ts.hhmm.as_deref())
        && Some(date) != prev_assistant_msg.and_then(message_day)
    {
        let day = super::written_day(date, &s.language, true);
        entry = entry.child(
            text(format!("{day} {hhmm}"))
                .key("message-day")
                .font(crate::theme::tnum(font(k, 12.0, 400.0)).lh(line(k, 18.0)))
                .color(k.c.text_muted)
                .self_center(),
        );
    } else if i == 0 {
        // Room for the hover tools over the first bubble, where the date line would be.
        entry = entry.pt(26.0);
    }
    let show_unread_divider = match index {
        Some(idx) => idx.unread_divider_row == Some(i),
        None => unread_divider_row(s) == Some(i),
    };
    if show_unread_divider {
        entry = entry.child(unread_divider(k));
    }
    if role == "system" {
        // Under the replies, past the avatar column, like a finished task's list.
        return entry.child(system_note(s, m, k));
    }
    if role == "changes" {
        let Some(m) = super::changes::shown(s, m) else {
            return col();
        };
        let (head, files) = super::changes::line(s, &m, k);
        return entry.child(head.self_start()).children(files);
    }
    let checklist = matches!(role, "plan" | "assistant")
        .then(|| steps::Checklist::read(s, m))
        .flatten();
    if role == "plan" {
        if let Some(list) = checklist {
            entry = entry.child(
                list.render(
                    s,
                    k,
                    text(tr("任务清单"))
                        .font(font(k, 13.0, 600.0))
                        .color(k.c.text_base),
                ),
            );
        }
        return entry.children(super::conversation::task_summary_indexed(s, m, k, index));
    }
    if role == "approval" {
        return entry.child(action_card(s, m, k));
    }
    let user = role == "user";
    let body = m["text"].as_str().unwrap_or("");
    let bot = match index {
        Some(idx) => idx.selected_bot.and_then(|j| s.bots.get(j)),
        None => s
            .bots
            .iter()
            .find(|b| b["id"].as_str() == s.selected.as_deref()),
    };
    let bot_name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let speaker = m["speaker"]
        .as_str()
        .filter(|id| {
            bot.and_then(|b| b["members"].as_array())
                .is_some_and(|members| members.iter().any(|member| member == *id))
        })
        .and_then(|id| s.bots.iter().find(|b| b["id"] == id));
    let speaker_name = speaker.and_then(|b| b["name"].as_str());
    let sent_chips = super::conversation::mentions::sent_chips(s, &m["mentions"], k);
    let plain = m["reply"].is_null()
        && m["failed"] != true
        && m["widgets_removed"] != true
        && m["mode"] != "plan"
        && sent_chips.is_none();
    let big = plain
        && matches!(role, "user" | "assistant")
        && m["streaming"] != true
        && m["steps"].is_null()
        && m["run_steps"].is_null()
        && m["end_note"].is_null()
        && m["memory_receipt"].is_null()
        && m["attachments"].as_array().is_none_or(Vec::is_empty)
        && emoji_only(body);
    // An owner message with only pictures shows them with no bubble.
    let bare = big
        || user
            && body.is_empty()
            && plain
            && m["attachments"].as_array().is_some_and(|files| {
                !files.is_empty() && files.iter().all(|f| shows_picture(s, f))
            });
    let mut content = col()
        .key(MESSAGE_BUBBLE)
        .gap(6.0)
        .min_w(0.0)
        .corners(if user {
            [
                crate::theme::radius::MD,
                crate::theme::radius::MD,
                crate::theme::radius::XS,
                crate::theme::radius::MD,
            ]
        } else {
            [
                crate::theme::radius::MD,
                crate::theme::radius::MD,
                crate::theme::radius::MD,
                crate::theme::radius::XS,
            ]
        });
    // A Bot's reply keeps its actions in a row below its bubble; other messages float them.
    let bot_reply = matches!(role, "assistant" | "file");
    let prose = bot_reply && !big;
    if prose {
        content = content.gap(8.0);
    }
    if !bare {
        content =
            crate::theme::raised_on(k, content.px(10.0).py(6.0), crate::theme::raised_fill(k));
    }
    // Keep the speaker and the model with the reply, including in a group.
    let speaks = bot_reply || role == "question";
    let live = m["task_id"]
        .as_str()
        .filter(|_| role == "assistant" && m["streaming"] == true);
    let has_steps = checklist.is_some();
    let summary = (role == "assistant")
        .then(|| super::conversation::task_summary_indexed(s, m, k, index))
        .flatten();
    if speaks {
        let who = speaker.or(bot);
        // The live dots and step sit by the model; the process list stays below.
        let working = live
            .filter(|_| m["activity"]["finished"] != true)
            .and_then(|task| super::conversation::working(s, k, task));
        let (beside, below) = if has_steps {
            (None, working)
        } else {
            (working, None)
        };
        let head = reply_head(
            s,
            (who, speaker_name.unwrap_or(bot_name)),
            s.avatars_bot.then(|| {
                let size = crate::theme::line(k, HEAD_FACE);
                let face = face_for(s, who, i, size, settings_width, k);
                match &checklist {
                    Some(list) => list.avatar(k, face, size),
                    None => face,
                }
            }),
            checklist.is_some() && island_dock::narrow(s),
            beside,
            m.get("run"),
            k,
        );
        content = content
            .child(match checklist {
                Some(list) => list.render(s, k, head),
                None => head,
            })
            .children(below);
    }
    content = content.children(summary);
    // Keep actual replies above the message. Dropped items sit together below it.
    let reference = m
        .get("reply")
        .filter(|raw| raw.is_object())
        .and_then(|raw| MessageReply::from_value(raw).ok());
    if let Some(quote) = reference.as_ref().filter(|quote| quote.card.is_none()) {
        content = content.child(message_quote(s, quote, bot_name, false, k));
    }
    let cat_actions = !user
        && role == "assistant"
        && speaker.is_none()
        && m["speaker"].is_null()
        && bot.is_some_and(|b| b["special"] == "cat");
    if user {
        if m["mode"] == "plan" {
            content = content.child(
                super::badge::badge(tr("方案模式"), super::badge::Tone::Iris, k)
                    .key("message-plan-mode")
                    .self_start(),
            );
        }
        if let Some(chips) = sent_chips {
            content = content.child(chips);
        }
        if m["widgets_removed"] == true {
            content = content.child(
                text(tr("重试时已跳过不可用的挂件。"))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted),
            );
        }
        // The owner's words go through Markdown too.
        if big {
            content = content.child(large(body, k));
        } else if !body.is_empty() {
            content = content.child(super::markdown::said(s, body, k));
        }
    } else if role == "question" {
        // A question is the Bot speaking: its words, then where the owner answers.
        content = content.child(action_card(s, m, k));
    } else if big {
        content = content.child(large(body, k));
    } else if let Some(parts) = m["parts"].as_array() {
        for (index, part) in parts.iter().enumerate() {
            let part_key = crate::presentation::message_key(part, index);
            let mut words = super::markdown::reply(
                s,
                part["text"].as_str().unwrap_or(""),
                part["streaming"] == true,
                k,
                m["speaker"].as_str(),
                cat_actions,
                Some(&part_key),
            )
            .key(part_key);
            if highlighted_part == Some(index) {
                words = highlight_search_match(words, k);
            }
            content = content.child(words);
        }
    } else if role != "file" && !body.is_empty() {
        let technical_failure = !s.developer
            && m["failed"] == true
            && m["end_note"].is_null()
            && (body.chars().count() > 160
                || body.contains("HTTP 5")
                || body.contains("HTTP 4")
                || body.contains("CLI")
                || body.contains("stderr")
                || body.contains("ENOENT")
                || body.contains("Cannot launch"));
        if technical_failure {
            let task = m["task_id"].as_str().unwrap_or("");
            let flag = format!("error-details-open-{task}-{i}");
            let open = s.edits.contains_key(&flag);
            let toggle_flag = flag.clone();
            let details =
                super::markdown::reply(s, body, false, k, m["speaker"].as_str(), false, None);
            let summary = col()
                .w_full()
                .gap(6.0)
                .child(
                    text(tr("执行遇到问题，你可以重试或点击下方按钮排查。"))
                        .font(font(k, 14.0, 400.0))
                        .color(k.c.text_base)
                        .wrap_anywhere(),
                )
                .child(
                    super::quiet_disclosure(
                        k,
                        format!("error-details-{task}-{i}"),
                        tr("查看错误详情"),
                        open,
                    )
                    .on_press(move |s: &mut State| {
                        if s.edits.remove(&toggle_flag).is_none() {
                            s.edits
                                .insert(toggle_flag.clone(), rune::TextEdit::default());
                        }
                    }),
                )
                .children(open.then_some(details));
            content = content.child(reply_warning(k, summary, true));
        } else {
            let words = super::markdown::reply(
                s,
                body,
                m["streaming"] == true,
                k,
                m["speaker"].as_str(),
                cat_actions,
                Some(&s.message_key_at(i)),
            );
            // A run that stopped early says so behind a warning mark.
            content = content.child(reply_warning(
                k,
                words,
                m["failed"] == true && m["end_note"].is_null(),
            ));
        }
    }
    if let Some(quote) = reference.as_ref().filter(|quote| quote.card.is_some()) {
        content = content.child(message_quote(s, quote, bot_name, false, k));
    }
    let sent_file = (role == "file").then_some(&m["file"]);
    for file in m["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(sent_file)
    {
        content = content.child(file_card(s, file, k, 320.0));
    }
    if let Some(note) = m["end_note"].as_str() {
        let words = super::markdown::reply(s, note, false, k, m["speaker"].as_str(), false, None);
        content = content.child(reply_warning(k, words, m["failed"] == true));
    }
    if m["failed"] == true {
        let task = m["task_id"].as_str().unwrap_or("").to_owned();
        let retry = (m["retryable"] == true).then(|| {
            // In a group it is a member's reply, not the owner's message, that is asked for again.
            let room = bot.is_some_and(|bot| bot["members"].is_array());
            let task_id = task.clone();
            button_off(
                format!("retry-{task}"),
                tr("重试"),
                k,
                !s.ready || s.busy,
                move |s| {
                    s.dispatch(if room {
                        Action::RetryRoomTurn(task_id.clone())
                    } else {
                        Action::Retry(task_id.clone())
                    })
                },
            )
        });
        let error_text = m["end_note"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| m["text"].as_str())
            .unwrap_or("");
        let setup_models = if user {
            None
        } else {
            super::notice::recovery_button(s, k, error_text, speaker.or(bot), Some(m))
        };
        let ask_cat = (!user
            && bot.is_none_or(|b| b["special"] != "cat")
            && speaker.is_none_or(|b| b["special"] != "cat")
            && super::sidebar::can_ask_cat(s))
        .then(|| {
            let ask_key = if task.is_empty() {
                "ask-cat-failed".to_owned()
            } else {
                format!("ask-cat-error-{task}")
            };
            ask_cat_failed_button(k, ask_key, failed_turn_cat_prompt(m))
        });
        if retry.is_some() || setup_models.is_some() || ask_cat.is_some() {
            content = content.child(
                row()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .self_start()
                    .children(retry)
                    .children(setup_models)
                    .children(ask_cat),
            );
        }
    }
    if role == "assistant"
        && m["notice"] != true
        && let Some(pills) = memory_receipt_pills(s, m, i, bot, k)
    {
        content = content.child(pills);
    }
    let face = if user {
        crate::art::owner_avatar(s, k, 32.0).key("message-owner-avatar")
    } else {
        face_for(s, speaker.or(bot), i, 20.0, settings_width, k)
    };
    let mut bubble = col().min_w(0.0).shrink().gap(4.0);
    if let Some(name) = speaker_name.filter(|_| !speaks) {
        bubble = bubble.child(text(name).font(font(k, 12.0, 600.0)).color(k.c.text_muted));
    }
    // Someone else in a department's shared workbench: their name, and not this person's face.
    let author = user.then(|| s.other_author(m)).flatten();
    if let Some(name) = author {
        bubble = bubble.child(
            // The main account is stored as Admin, a word of the interface.
            text(crate::theme::tr(name))
                .key("message-author")
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_muted)
                .self_end(),
        );
    }
    if has_steps {
        bubble = bubble.w_full();
    }
    bubble = bubble.child(content);
    let mut tools = None;
    let mut editable = false;
    // A picture, a file or a reply still on its way is answered and marked like any other.
    if let Some(id) = tools_entry(s, m) {
        // Read the displayed message only on a press. Quoting already builds its
        // own excerpt, and a reused row must never target a different conversation.
        let chat = s.chat_view;
        let action_text = move |s: &State| {
            let message = s.messages.get(i)?;
            (s.chat_view == chat && tools_entry(s, message) == Some(id))
                .then(|| message["text"].as_str().unwrap_or_default().to_owned())
        };
        let from = if user {
            ReplyFrom::User
        } else {
            ReplyFrom::Bot
        };
        let name = (!user).then(|| {
            speaker_name
                .or(m["from"].as_str())
                .unwrap_or(bot_name)
                .to_owned()
        });
        let open = s.panel.as_deref() == Some("message-tools")
            && s.message_menu.as_ref().is_some_and(|menu| menu.entry == id);
        let copy_key = format!("message-copy-{id}");
        let done = s.copied(&copy_key);
        let time = timestamp
            .as_ref()
            .and_then(|ts| ts.hhmm.as_deref())
            .map(|hhmm| {
                text(hhmm)
                    .key("message-time")
                    .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                    .color(k.c.text_muted)
            });
        let (before, after) = if prose {
            (None, time.map(|time| time.ml(6.0)))
        } else {
            (time.map(|time| time.pl(8.0).pr(4.0)), None)
        };
        // The newest turn can be taken back: its reply asked for again, its message edited.
        let latest = match index {
            Some(idx) => idx
                .last_user
                .map(|i| &s.messages[i])
                .filter(|user| user["task_id"] == m["task_id"])
                .and_then(|user| latest_turn_for(s, user)),
            None => latest_turn(s),
        };
        let regenerate = regenerable_turn(m, latest).map(|task| {
            let task = task.to_owned();
            tool_key(
                format!("message-regenerate-{id}"),
                "重新生成",
                &icons::REFRESH,
                k,
            )
            .on_press(move |s: &mut State| {
                if s.ready && !s.busy {
                    s.dispatch(Action::Retry(task.clone()));
                }
            })
        });
        let edit = editable_turn(s, m, latest).map(|task| {
            let task = task.to_owned();
            tool_key(
                format!("message-edit-{id}"),
                "编辑",
                &super::panels::icons::PENCIL,
                k,
            )
            .on_press(move |s: &mut State| edit_turn(s, &task))
        });
        editable = edit.is_some();
        let controls = row()
            .center_y()
            .children(before)
            .children(edit)
            .child(
                tool_key(format!("message-reply-{id}"), "回复", &icons::REPLY, k).on_press(
                    move |s: &mut State| {
                        if let Some(text) = action_text(s) {
                            s.queue_reply(id, from, &text, name.clone());
                        }
                    },
                ),
            )
            .children((!body.is_empty()).then(|| {
                tool_key(
                    copy_key.clone(),
                    if done { "已复制" } else { "复制" },
                    if done { &icons::CHECK } else { &icons::COPY },
                    k,
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    if let Some(text) = action_text(s) {
                        tx.copy(text);
                        s.mark_copied(&copy_key);
                    }
                })
            }))
            .children(regenerate)
            .child(
                tool_key(format!("message-react-{id}"), "贴表情", &icons::SMILE, k)
                    .on_press(move |s: &mut State| open_reactions(s, id)),
            )
            .child(
                tool_key(format!("message-tools-{id}"), "更多操作", &icons::DOTS, k)
                    .on_press(move |s: &mut State| open_tools(s, id, None)),
            )
            .children(after);
        // The virtual row's key (conversation.rs), which every text in this message sits under.
        let row_key = format!("{}/", s.message_key_at(i));
        bubble = bubble.on_secondary_press(move |s: &mut State, p, tx| {
            open_tools(s, id, Some([p.x, p.y]));
            let picked = tx.text_selection().filter(|selection| {
                selection
                    .texts()
                    .iter()
                    .any(|text| text.path().contains(&row_key))
            });
            if let (Some(menu), Some(picked)) = (&mut s.message_menu, picked) {
                menu.selected = Some(picked.text().to_owned()).filter(|t| !t.is_empty());
            }
        });
        if prose {
            // Keep reply actions visible below the words. A touch can reach them without
            // discovering a hover gesture, and they stay clear of text selection.
            bubble = bubble.child(controls.key("reply-actions").self_start().gap(2.0));
        } else {
            tools = Some(
                crate::theme::surface(
                    controls.radius(crate::theme::radius::PILL).padding(2.0),
                    s,
                    k,
                    1000000 + (id % 1000000) as u32,
                )
                .key("message-tools")
                .pin(user.then_some(6.0), Some(0.0), (!user).then_some(6.0), None)
                .radius(crate::theme::radius::PILL)
                .group_opacity(if open { 1.0 } else { 0.0 }, 1.0),
            );
        }
        let mut marks = row().gap(4.0).flex_wrap();
        if user {
            marks = marks.self_end();
        }
        let mut has_marks = false;
        let reaction_pill = |mark: &Value, index: usize, id: i64| -> Option<El> {
            let emoji = mark["emoji"].as_str()?;
            let mine = mark["who"] == "user";
            let mut pill = el()
                .min_w(28.0)
                .h(24.0)
                .px(6.0)
                .radius(crate::theme::radius::SM)
                .fill(if mine {
                    crate::theme::accent_wash(k, crate::theme::raised_fill(k))
                } else {
                    crate::theme::raised_fill(k)
                })
                .border(0.5, k.c.border_base)
                .center()
                .child(text(emoji).font(font(k, 14.0, 400.0)));
            if mine {
                let emoji = emoji.to_owned();
                pill = pill
                    .key(format!("reaction-remove-{id}"))
                    .role("button")
                    .label(format!("{} {emoji}", tr("移除")))
                    .focusable(!s.busy)
                    .disabled(s.busy)
                    .focus_halo(k, crate::theme::radius::SM)
                    .hover(crate::theme::hover_fill(k))
                    .on_press(move |s: &mut State| react(s, id, &emoji));
            } else {
                pill = pill.key(format!("reaction-{id}-{index}"));
            }
            Some(pill)
        };
        if let Some(idx) = index {
            for &r_idx in idx.reaction_indices(m).as_ref() {
                let mark = &s.reactions[r_idx];
                let Some(entry_id) = mark["entry"].as_i64() else {
                    continue;
                };
                if let Some(pill) = reaction_pill(mark, r_idx, entry_id) {
                    has_marks = true;
                    marks = marks.child(pill);
                }
            }
        } else {
            for (r_idx, mark) in s.reactions.iter().enumerate() {
                let Some(entry_id) = mark["entry"]
                    .as_i64()
                    .filter(|id| crate::presentation::has_entry(m, *id))
                else {
                    continue;
                };
                if let Some(pill) = reaction_pill(mark, r_idx, entry_id) {
                    has_marks = true;
                    marks = marks.child(pill);
                }
            }
        }
        let bookmarked_entry = s
            .selected
            .as_deref()
            .and_then(|bot| s.cached_bookmarks(bot))
            .and_then(|items| {
                items
                    .iter()
                    .filter_map(|item| item["entry_id"].as_i64())
                    .find(|&entry_id| entry_id == id || crate::presentation::has_entry(m, entry_id))
            });
        if let Some(entry_id) = bookmarked_entry {
            has_marks = true;
            let bot_id = s.selected.clone().unwrap_or_default();
            let writable = !bot_id.is_empty() && bookmark_writable(s, &bot_id);
            let off = !s.ready || s.busy;
            let mut mark = row()
                .key(format!("message-bookmarked-{entry_id}"))
                .h(24.0)
                .px(6.0)
                .gap(3.0)
                .center_y()
                .radius(crate::theme::radius::SM)
                .fill(crate::theme::accent_wash(k, crate::theme::raised_fill(k)))
                .border(0.5, k.c.border_base)
                .child(
                    rune::icon(&icons::BOOKMARK, 14.0)
                        .color(k.c.text_accent)
                        .a11y_hidden(),
                );
            if writable {
                mark = mark
                    .role("button")
                    .label(tr("取消收藏"))
                    .focusable(!off)
                    .focus_halo(k, crate::theme::radius::SM)
                    .disabled(off);
                if !off {
                    mark =
                        mark.hover(crate::theme::hover_fill(k))
                            .on_press(move |s: &mut State| {
                                if s.ready && !s.busy {
                                    s.dispatch(Action::ToggleBookmark {
                                        bot: bot_id.clone(),
                                        entry_id,
                                        bookmarked: false,
                                    });
                                }
                            });
                }
            } else {
                mark = mark.role("status").label(tr("已收藏"));
            }
            marks = marks.child(mark);
        }
        if has_marks {
            bubble = bubble.child(marks);
        }
    }
    // A hover group only counts its own box, so it reaches up over the bar: on the way to the
    // bar the pointer would otherwise leave the bubble and the bar fade before it is pressed.
    // It is as wide as the bar too (the time, four 24pt keys, a fifth with Edit, and the 6pt
    // inset), so over a one-word bubble the bar stays inside it, clear of the avatar, with every
    // key in reach.
    if let Some(tools) = tools {
        bubble = col()
            .key("message-hover")
            .shrink()
            .min_w(if editable { 184.0 } else { 160.0 })
            .pt(24.0)
            .mt(-24.0)
            .hover_group()
            // In a row the bubble gives way to the column: a long line of code scrolls in its
            // block instead of pushing the bubble out past the window.
            .child(if user { row().justify_end() } else { row() }.child(bubble))
            .child(tools);
    }
    let mut line = row().key(MESSAGE_LINE).w_full().gap(8.0).min_w(0.0);
    if user {
        line = line.justify_end().child(
            row()
                .w_frac(0.78)
                .max_w(560.0)
                .min_w(0.0)
                .justify_end()
                .child(bubble),
        );
        if s.avatars_owner {
            line = line.child(
                match author {
                    // A colleague's own initial on a tile, where this person's face would be.
                    Some(name) => el()
                        .size(32.0, 32.0)
                        .radius(crate::theme::radius::MD)
                        .fill(crate::theme::tint(k))
                        .center()
                        .child(
                            text(crate::theme::tr(name).chars().take(1).collect::<String>())
                                .font(font(k, 14.0, 600.0))
                                .color(k.c.text_accent)
                                .a11y_hidden(),
                        ),
                    None => face,
                }
                .mt(-6.0),
            );
        }
    } else {
        // A reply carries its small face in its bubble.
        if s.avatars_bot && !speaks {
            line = line.child(face.mt(if speaker_name.is_some() { 1.0 } else { -6.0 }));
        }
        // The owner's avatar column stays clear, so a long reply ends where the owner's does.
        line = line.pr(owner_gutter(s)).child(bubble.max_w(REPLY_WIDTH));
    }
    // The text paces its own reveal. Reserve the full line immediately so the
    // growing row never clips the bottom half of a new line or a code block.
    entry.child(line)
}

fn memory_receipt_pills(
    s: &State,
    m: &Value,
    index: usize,
    bot: Option<&Value>,
    k: &Kit,
) -> Option<El> {
    let receipt = m.get("memory_receipt").filter(|v| v.is_object())?;
    let memory_updated = receipt["memory_updated"] == true;
    let shared_updated = receipt["shared_updated"] == true;
    let skills: Vec<&str> = receipt["skills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|name| crate::presentation::valid_receipt_skill(name))
        .take(3)
        .collect();
    if !memory_updated && !shared_updated && skills.is_empty() {
        return None;
    }
    let bot_id = m["speaker"]
        .as_str()
        .or_else(|| {
            bot.filter(|b| b["members"].is_null())
                .and_then(|b| b["id"].as_str())
        })
        .or_else(|| {
            s.selected
                .as_deref()
                .filter(|_| bot.is_none_or(|b| b["members"].is_null()))
        });
    let resolved_bot = bot_id.and_then(|id| {
        s.bots
            .iter()
            .find(|b| b["id"].as_str() == Some(id))
            .or_else(|| bot.filter(|b| b["id"].as_str() == Some(id)))
    });
    let bot_accessible = bot_id.filter(|id| {
        crate::presentation::valid_receipt_skill(id)
            && resolved_bot.is_none_or(|b| b["market"].is_null() && b["special"].is_null())
    });
    let msg_id = m["id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| m["id"].as_i64().map(|id| id.to_string()))
        .unwrap_or_else(|| index.to_string());
    let mut pills = Vec::new();
    if memory_updated && let Some(id) = bot_accessible {
        let path = format!("bots/{id}/memory");
        pills.push(
            link_capsule(
                k,
                &format!("receipt-memory-{msg_id}"),
                &tr("已更新记忆"),
                k.c.text_weak,
                Some(&icons::SPARKLES),
            )
            .on_press(move |s: &mut State| super::space::reveal(s, &path)),
        );
    }
    if shared_updated {
        pills.push(
            link_capsule(
                k,
                &format!("receipt-shared-{msg_id}"),
                &tr("已更新共享记忆"),
                k.c.text_weak,
                Some(&icons::SPARKLES),
            )
            .on_press(|s: &mut State| super::space::reveal(s, "shared")),
        );
    }
    if let Some(id) = bot_accessible {
        for (skill_idx, skill) in skills.into_iter().enumerate() {
            let file = if skill.ends_with(".md") {
                skill.to_owned()
            } else {
                format!("{skill}.md")
            };
            let path = format!("bots/{id}/skills/{file}");
            let label = genmubot_client_core::i18n::t("已学会技能：{0}", &[skill]);
            pills.push(
                link_capsule(
                    k,
                    &format!("receipt-skill-{msg_id}-{skill_idx}"),
                    &label,
                    k.c.text_weak,
                    Some(&icons::SPARKLES),
                )
                .on_press(move |s: &mut State| super::space::show(s, &path)),
            );
        }
    }
    if pills.is_empty() {
        return None;
    }
    Some(
        row()
            .key(format!("memory-receipt-{msg_id}"))
            .gap(6.0)
            .flex_wrap()
            .center_y()
            .self_start()
            .children(pills),
    )
}

fn reply_warning(k: &Kit, words: El, failed: bool) -> El {
    if !failed {
        return words;
    }
    row()
        .gap(6.0)
        .min_w(0.0)
        .child(
            el().h(line(k, 14.0 * 1.6)).center().child(
                rune::icon(&icons::TRIANGLE_ALERT, 16.0)
                    .color(k.c.warning.fg)
                    .a11y_hidden(),
            ),
        )
        .child(words.shrink())
}

/// The small face that opens a Bot's bubble, before the font size: it grows and shrinks with
/// the font size, as the name and the model beside it do.
pub(super) const HEAD_FACE: f32 = 20.0;
/// The model's mark beside the name, before the font size.
const HEAD_MARK: f32 = 16.0;

/// The first line of a Bot's bubble: its small face, its name, the model it is set to, and while
/// it works, the dots and what it is doing.
pub(super) fn reply_head(
    s: &State,
    (who, name): (Option<&Value>, &str),
    face: Option<El>,
    stacked: bool,
    working: Option<El>,
    run: Option<&Value>,
    k: &Kit,
) -> El {
    let model = who.and_then(|b| super::panels::reply_model(s, b, run));
    let identity = if stacked {
        col().gap(1.0)
    } else {
        row().gap(6.0).center_y()
    }
    .min_w(0.0)
    .shrink()
    .child(
        text(name)
            .font(font(k, 12.0, 600.0))
            .color(k.c.text_base)
            .max_lines(1)
            .shrink(),
    )
    .children(model.map(|(source, name)| {
        row()
            .key("message-model")
            .gap(4.0)
            .center_y()
            .min_w(0.0)
            .child(
                super::panels::providers::provider_mark_at(
                    &source,
                    k,
                    crate::theme::line(k, HEAD_MARK),
                )
                .a11y_hidden(),
            )
            .child(
                text(name)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .max_lines(1)
                    .shrink(),
            )
    }));
    row()
        .key("message-head")
        .gap(6.0)
        .center_y()
        .min_w(0.0)
        .children(face)
        .child(identity)
        .children(working.map(|working| working.ml(4.0)))
}

/// A Bot's face by its words; pressed, the chat's own settings (a group's members and name).
fn face_for(
    s: &State,
    bot: Option<&Value>,
    i: usize,
    size: f32,
    settings_width: f32,
    k: &Kit,
) -> El {
    el().size(size, size)
        .center()
        .key("message-bot-avatar")
        .role("button")
        .label(tr("Bot 设置"))
        .focusable(true)
        .radius(crate::theme::radius::MD)
        .focus_halo(k, crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .children(bot.map(|b| crate::art::message_avatar(s, b, i, size, k.dark)))
        .on_press(move |s: &mut State| {
            let Some(id) = s.selected.clone() else { return };
            if s.bots
                .iter()
                .any(|bot| bot["id"] == id.as_str() && bot["members"].is_array())
            {
                super::room::open(s, Some(&id));
            } else {
                super::bot_details::open(s, &id, settings_width);
            }
        })
}

fn large(body: &str, k: &Kit) -> El {
    text(body.trim().to_owned())
        .font(font(k, 32.0, 400.0))
        .selectable(true)
}

/// Whether `file_card` shows this file as just its picture.
fn shows_picture(s: &State, file: &Value) -> bool {
    let id = file["id"].as_str().unwrap_or("");
    let name = file["filename"].as_str().unwrap_or("");
    let bot = file["bot_id"]
        .as_str()
        .or(s.selected.as_deref())
        .unwrap_or("");
    s.ready
        && !id.is_empty()
        && !bot.is_empty()
        && crate::attachments::attachment_kind(name) == Some("image")
        && crate::desktop::downloads::thumbnail(bot, id).is_some()
}

/// The same actions apply to files sent by a Bot and attachments on an owner message.
/// A file in a message; a picture shows itself, at most `most` points either way.
pub(in crate::view) fn file_card(s: &State, file: &Value, k: &Kit, most: f32) -> El {
    let id = file["id"].as_str().unwrap_or("").to_owned();
    let name = file["filename"]
        .as_str()
        .map_or_else(|| tr("附件"), str::to_owned);
    let kind = crate::attachments::attachment_kind(&name);
    if kind == Some("mail") {
        return source_card::mail_card(s, file, k, most, None);
    }
    let bot = file["bot_id"]
        .as_str()
        .or(s.selected.as_deref())
        .unwrap_or("")
        .to_owned();
    let can_download = s.ready && !id.is_empty() && !bot.is_empty();
    let preview = kind.is_some() && can_download;
    let (open_bot, open_id, open_name) = (bot.clone(), id.clone(), name.clone());
    let picture = kind == Some("image") && can_download;
    if picture && let Some(image) = crate::desktop::downloads::thumbnail(&bot, &id) {
        // In the chat a picture is just the picture.
        let [w, h] = image.size().unwrap_or([320, 320]).map(|v| v.max(1) as f32);
        let fit = (most / w).min(most / h).min(1.0);
        return el()
            .key(format!("file-picture-{id}"))
            .role("button")
            .label(format!("{} {name}", tr("打开")))
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .size(w * fit, h * fit)
            .clip_rounded(crate::theme::radius::MD)
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fit)
            .on_secondary_press({
                let target = super::context_menu::Target::Picture {
                    bot: bot.clone(),
                    id: id.clone(),
                    name: name.clone(),
                };
                move |s: &mut State, at, _| super::context_menu::open(s, target.clone(), at)
            })
            .on_press(move |s: &mut State| {
                super::content::open_file(s, open_bot.clone(), open_id.clone(), open_name.clone())
            });
    }
    // A long name gives way to the bubble's width and ends in an ellipsis.
    let mut caption = col().shrink().gap(2.0).child(
        text(&name)
            .font(font(k, 14.0, 500.0))
            .color(if preview {
                k.c.text_accent
            } else {
                k.c.text_base
            })
            .max_lines(1),
    );
    if let Some(bytes) = file["size_bytes"].as_u64() {
        caption = caption.child(
            text(super::composer_attachments::file_size(bytes))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    let (want_bot, want_id) = (bot.clone(), id.clone());
    let target = super::context_menu::Target::File {
        bot: bot.clone(),
        id: id.clone(),
        name: name.clone(),
        open: preview,
    };
    row()
        .on_secondary_press(move |s: &mut State, at, _| {
            super::context_menu::open(s, target.clone(), at)
        })
        .key(format!("file-card-{id}"))
        .center_y()
        .gap(4.0)
        .on_layout_tx(move |s: &mut State, _, tx| {
            if !picture || !crate::desktop::downloads::want_thumbnail(s, &want_bot, &want_id, tx) {
                tx.live_only();
            }
        })
        .child({
            let open_row = row()
                .key(format!("file-open-{id}"))
                .role("button")
                .label(format!("{} {name}", tr("打开")))
                .focusable(preview)
                .radius(crate::theme::radius::MD)
                .focus_halo(k, crate::theme::radius::MD)
                .disabled(!preview)
                .gap(6.0)
                .shrink()
                .center_y()
                .child(rune::icon(&panels::icons::FILE_TEXT, 16.0).color(k.c.text_muted))
                .child(caption)
                .on_press(move |s: &mut State| {
                    if preview {
                        super::content::open_file(
                            s,
                            open_bot.clone(),
                            open_id.clone(),
                            open_name.clone(),
                        );
                    }
                });
            if preview {
                open_row.hover(crate::theme::hover_fill(k))
            } else {
                open_row
            }
        })
        .child(
            icon_button(
                format!("file-download-{id}"),
                format!("{} {name}", tr("下载")),
                &icons::DOWNLOAD,
                28.0,
                k,
                move |s| {
                    s.dispatch(Action::DownloadFile {
                        bot: bot.clone(),
                        id: id.clone(),
                        name: name.clone(),
                    })
                },
            )
            .disabled(!can_download)
            .focusable(can_download)
            .focus_halo(k, crate::theme::radius::MD),
        )
}

/// A key of the bar over a message: its glyph alone, a round tint under the pointer. It records
/// where it is, so the menu it opens hangs from it.
fn tool_key(key: String, label: &str, glyph: &'static rune::Icon, k: &Kit) -> El {
    let clay = crate::theme::is_clay(k);
    let anchor = key.clone();
    row()
        .key(key)
        .role("button")
        .label(tr(label))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .size(24.0, 24.0)
        .center()
        .radius(crate::theme::radius::PILL)
        .hover_group()
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .child(
            rune::icon(icons::for_button(glyph, true), 14.0)
                .color(if clay { k.c.text_accent } else { k.c.text_weak })
                .group_color(if clay { k.c.text_accent } else { k.c.text_base }),
        )
        .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.motion.record_anchor(&anchor, rect);
            tx.live_only();
        })
}

fn open_reactions(s: &mut State, entry: i64) {
    s.menu_at = None;
    if let Some(scope) = s.composition_scope() {
        s.message_menu = Some(crate::model::MessageMenu {
            scope,
            entry,
            confirm_delete: false,
            reactions_only: true,
            selected: None,
        });
        s.panel = Some("message-tools".into());
    }
}

/// Opens a message's menu: at `at` for a right-click or a long press, from its More actions key
/// otherwise.
fn open_tools(s: &mut State, entry: i64, at: Option<[f32; 2]>) {
    s.menu_at = at;
    if let Some(scope) = s.composition_scope() {
        s.message_menu = Some(crate::model::MessageMenu {
            scope,
            entry,
            confirm_delete: false,
            reactions_only: false,
            selected: None,
        });
        s.panel = Some("message-tools".into());
    }
}

/// The key a message's menu hangs from; none for one opened at a point.
pub(super) fn tools_anchor(s: &State) -> Option<String> {
    let menu = s.message_menu.as_ref()?;
    s.menu_at.is_none().then(|| {
        if menu.reactions_only {
            format!("message-react-{}", menu.entry)
        } else {
            format!("message-tools-{}", menu.entry)
        }
    })
}

fn tools_target(s: &State) -> Option<(&crate::model::MessageMenu, &Value)> {
    let menu = s.message_menu.as_ref()?;
    if s.composition_scope().as_ref() != Some(&menu.scope) {
        return None;
    }
    s.messages
        .iter()
        .find(|message| crate::presentation::has_entry(message, menu.entry))
        .map(|message| (menu, message))
}

pub(super) fn react(s: &mut State, entry: i64, emoji: &str) {
    let Some(body) = s
        .messages
        .iter()
        .find(|message| crate::presentation::has_entry(message, entry))
        .and_then(|message| message["text"].as_str())
        .map(str::to_owned)
    else {
        return;
    };
    s.queue_reaction(entry, emoji, &body);
}

fn archived_thread(s: &State) -> bool {
    s.thread.as_deref().is_some_and(|id| {
        s.threads
            .iter()
            .any(|tab| tab["id"] == id && tab["archived"] == true)
    })
}

/// The owner's newest turn, once it has ended and while its message can be sent again.
fn latest_turn(s: &State) -> Option<&str> {
    latest_turn_for(s, s.messages.iter().rev().find(|m| m["role"] == "user")?)
}

// Retry sources and team membership can change independently of the conversation.
fn latest_turn_for<'a>(s: &State, message: &'a Value) -> Option<&'a str> {
    let (task, _) = deletable(message)?;
    if s.running
        || s.chat_loading
        || !s.retry_sources.contains_key(task)
        || s.is_room_selected()
        || archived_thread(s)
        || s.other_author(message).is_some()
    {
        return None;
    }
    Some(task)
}

fn editable_turn<'a>(s: &'a State, message: &Value, latest: Option<&'a str>) -> Option<&'a str> {
    latest.filter(|task| {
        message["role"] == "user"
            && message["task_id"] == *task
            && message["failed"] != true
            && s.retry_sources
                .get(*task)
                .is_some_and(|sent| sent.attachment_ids.is_empty())
    })
}

fn regenerable_turn<'a>(message: &Value, latest: Option<&'a str>) -> Option<&'a str> {
    latest.filter(|task| {
        message["role"] == "assistant" && message["task_id"] == *task && message["failed"] != true
    })
}

/// First visible message strictly after `s.unread_divider_after`, provided an earlier message exists.
fn unread_divider_row(s: &State) -> Option<usize> {
    let after = s.unread_divider_after?;
    let mut seen_earlier = false;
    for (i, m) in s.messages.iter().enumerate() {
        if m["role"] == "changes" {
            continue;
        }
        if let Some(id) = crate::model::message_entry_id(m)
            && id > after
        {
            return seen_earlier.then_some(i);
        }
        seen_earlier = true;
    }
    None
}

fn unread_divider(k: &Kit) -> El {
    let line_color = k.c.bg_accent.alpha(0.35);
    row()
        .key("unread-divider")
        .w_full()
        .py(4.0)
        .gap(10.0)
        .center_y()
        .child(el().h(1.0).grow(1.0).fill(line_color).a11y_hidden())
        .child(
            el().px(10.0)
                .py(2.0)
                .radius(crate::theme::radius::PILL)
                .fill(crate::theme::accent_wash(k, crate::theme::raised_fill(k)))
                .border(0.5, k.c.bg_accent.alpha(0.35))
                .child(
                    text(tr("以下为新消息"))
                        .font(font(k, 12.0, 500.0).lh(line(k, 16.0)))
                        .color(k.c.text_accent),
                ),
        )
        .child(el().h(1.0).grow(1.0).fill(line_color).a11y_hidden())
}

fn edit_turn(s: &mut State, task: &str) {
    s.begin_edit_turn(task);
}

fn deletable(message: &Value) -> Option<(&str, Option<&str>)> {
    let status = message["task_status"].as_str();
    let task = message["task_id"]
        .as_str()
        .filter(|task| !task.is_empty())?;
    (!matches!(status, Some("queued" | "running")) && message["streaming"] != true)
        .then_some((task, status))
}

fn bookmark_writable(s: &State, bot_id: &str) -> bool {
    let archived = s.thread.as_deref().is_some_and(|id| {
        s.threads
            .iter()
            .any(|tab| tab["id"] == id && tab["archived"] == true)
    });
    if archived {
        return false;
    }
    let private_member_tab = !s.chat_only()
        && s.thread.as_deref().is_some_and(|id| id.starts_with("u-"))
        && s.bots
            .iter()
            .find(|b| b["id"] == bot_id)
            .is_some_and(|b| b["team"].is_object());
    !private_member_tab
}

fn forkable_task(s: &State, message: &Value, bot_id: &str) -> Option<String> {
    if !s.can_fork_thread(bot_id) {
        return None;
    }
    if message["origin"] == "notice" {
        return None;
    }
    if message["pending"] == true || message["failed"] == true || message["streaming"] == true {
        return None;
    }
    if matches!(message["task_status"].as_str(), Some("queued" | "running")) {
        return None;
    }
    let task_id = message["task_id"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())?;
    Some(task_id.to_owned())
}

pub(super) fn tools_menu(s: &State, k: &Kit) -> Option<super::menu::Menu> {
    let (menu, message) = tools_target(s)?;
    if menu.confirm_delete {
        return None;
    }
    let off = !s.ready || s.busy;
    let mut emojis = row()
        .key("message-reactions")
        .gap(4.0)
        .padding(4.0)
        .center_y();
    for (index, emoji) in crate::composition::QUICK_REACTIONS
        .iter()
        .copied()
        .enumerate()
    {
        // Message.css: a raised key, no stroke.
        let mut pill = crate::theme::raised_on(k, el(), crate::theme::face_fill(k))
            .key(format!("message-reaction-{index}"))
            .role("button")
            .label(emoji)
            .focusable(!off)
            .focus_halo(k, crate::theme::radius::SM)
            .size(28.0, 24.0)
            .radius(crate::theme::radius::SM)
            .center()
            .child(text(emoji).font(font(k, 14.0, 400.0)));
        if !off {
            pill = pill
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| {
                    if let Some(entry) = tools_target(s).map(|(menu, _)| menu.entry) {
                        react(s, entry, emoji);
                        super::panels::close(s);
                    }
                });
        }
        emojis = emojis.child(pill);
    }
    emojis = emojis.child(
        icon_button(
            "message-reaction-more",
            tr("更多表情"),
            &icons::PLUS,
            24.0,
            k,
            |s| {
                if let Some((menu, _)) = tools_target(s) {
                    let target = super::emoji_picker::Target::Reaction {
                        scope: menu.scope.clone(),
                        entry: menu.entry,
                    };
                    super::emoji_picker::open(s, target, String::new());
                }
            },
        )
        .disabled(off),
    );
    if menu.reactions_only {
        return Some(super::menu::Menu::new(148.0).raw(emojis, 128.0, 32.0));
    }
    let mut list = super::menu::Menu::new(232.0)
        .raw(emojis, 128.0, 32.0)
        .item("message-reply", tr("回复"), |s| {
            let Some((menu, message)) = tools_target(s) else {
                return;
            };
            let entry = menu.entry;
            let user = message["role"] == "user";
            let text = message["text"].as_str().unwrap_or_default().to_owned();
            let name = (!user).then(|| {
                message["from"]
                    .as_str()
                    .or_else(|| {
                        s.bots
                            .iter()
                            .find(|b| b["id"].as_str() == s.selected.as_deref())
                            .and_then(|b| b["name"].as_str())
                    })
                    .unwrap_or("Bot")
                    .to_owned()
            });
            let from = if user {
                ReplyFrom::User
            } else {
                ReplyFrom::Bot
            };
            s.queue_reply(entry, from, &text, name);
            super::panels::close(s);
        })
        .icon(&icons::REPLY)
        .item_tx("message-copy", tr("复制"), |s, tx| {
            let picked = s
                .message_menu
                .as_ref()
                .and_then(|menu| menu.selected.clone());
            let body = tools_target(s).and_then(|(_, message)| message["text"].as_str());
            if let Some(text) = picked.or_else(|| body.map(str::to_owned)) {
                tx.copy(text);
                super::panels::close(s);
            }
        })
        .icon(&icons::COPY);
    let latest = latest_turn(s);
    if let Some(task) = editable_turn(s, message, latest).map(str::to_owned) {
        list = list
            .item("message-edit", tr("编辑"), move |s| {
                let valid = s.ready
                    && !s.busy
                    && !s.running
                    && !s.chat_loading
                    && tools_target(s)
                        .and_then(|(_, message)| editable_turn(s, message, latest_turn(s)))
                        == Some(task.as_str());
                if valid {
                    edit_turn(s, &task);
                }
                super::panels::close(s);
            })
            .icon(&super::panels::icons::PENCIL)
            .disabled(off);
    }
    if let Some(task) = regenerable_turn(message, latest).map(str::to_owned) {
        list = list
            .item("message-regenerate", tr("重新生成"), move |s| {
                let valid = s.ready
                    && !s.busy
                    && !s.running
                    && !s.chat_loading
                    && tools_target(s)
                        .and_then(|(_, message)| regenerable_turn(message, latest_turn(s)))
                        == Some(task.as_str());
                if valid {
                    s.dispatch(Action::Retry(task.clone()));
                }
                super::panels::close(s);
            })
            .icon(&icons::REFRESH)
            .disabled(off);
    }
    list = list
        .item("message-save", tr("存到资料空间"), |s| {
            let text = tools_target(s)
                .and_then(|(_, message)| message["text"].as_str().map(str::to_owned));
            super::panels::close(s);
            if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                super::space::save(s, &text);
            }
        })
        .icon(&super::panels::icons::FOLDER);
    if menu.entry > 0 && bookmark_writable(s, &menu.scope.conversation.bot) {
        let entry_id = menu.entry;
        let bot_id = menu.scope.conversation.bot.clone();
        let bookmarked = s.is_bookmarked(&bot_id, entry_id);
        list = list
            .item(
                "message-bookmark",
                tr(if bookmarked {
                    "取消收藏"
                } else {
                    "收藏消息"
                }),
                move |s| {
                    super::panels::close(s);
                    if s.ready && !s.busy {
                        s.dispatch(Action::ToggleBookmark {
                            bot: bot_id.clone(),
                            entry_id,
                            bookmarked: !bookmarked,
                        });
                    }
                },
            )
            .icon(&icons::BOOKMARK)
            .disabled(off);
    }
    if let Some(task_id) = forkable_task(s, message, &menu.scope.conversation.bot) {
        let fork_off = off || s.handoff_in_flight.is_some();
        list = list
            .item("message-fork", tr("从此处分叉"), move |s| {
                super::panels::close(s);
                s.queue_fork_thread(task_id.clone());
            })
            .icon(&icons::GIT_BRANCH)
            .disabled(fork_off);
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "ios",
        target_os = "android"
    ))]
    {
        list = if crate::desktop::speech::reading() {
            list.item("message-read-stop", tr("停止朗读"), |s| {
                crate::desktop::speech::stop();
                super::panels::close(s);
            })
            .icon(&icons::SQUARE)
        } else {
            // What is selected, as it is shown, or the whole message's words.
            list.item("message-read", tr("朗读"), |s| {
                use crate::desktop::speech;
                let picked = s
                    .message_menu
                    .as_ref()
                    .and_then(|menu| menu.selected.clone());
                let body = tools_target(s).and_then(|(_, message)| message["text"].as_str());
                if let Some(words) = picked.or_else(|| body.map(speech::words)) {
                    speech::read(&words);
                    super::panels::close(s);
                }
            })
            .icon(&icons::VOLUME)
        };
    }
    if deletable(message).is_some() {
        list = list
            .item("message-delete-open", tr("删除"), |s| {
                if let Some(menu) = &mut s.message_menu {
                    menu.confirm_delete = true;
                }
            })
            .icon(&icons::TRASH_2)
            .disabled(off);
    }
    Some(list)
}

pub(super) const DELETE_TITLE: &str = "删除这轮对话？";
pub(super) const DELETE_DETAILS: &str = "同一轮的提问和回复会一起删除，删除后无法恢复。";

/// The question before a message is deleted; its tools hang as `tools_menu`.
pub(super) fn tools_panel(s: &State, k: &Kit) -> El {
    let Some((_, message)) = tools_target(s) else {
        return col().padding(14.0).gap(10.0).min_w(0.0).child(button(
            "message-tools-close",
            tr("关闭面板"),
            k,
            super::panels::close,
        ));
    };
    super::confirm_dialog::Confirm {
        title: &tr(DELETE_TITLE),
        body: super::confirm_dialog::consequence(k, tr(DELETE_DETAILS)),
        confirm: &tr("删除"),
        danger: true,
        busy: s.busy,
        blocked: !s.ready || deletable(message).is_none(),
        cancel_key: "message-tools-cancel",
        confirm_key: "message-delete-confirm",
    }
    .build(s, k, super::panels::close, |s| {
        let Some((task, status)) = tools_target(s)
            .and_then(|(_, message)| deletable(message))
            .map(|(task, status)| (task.to_owned(), status.map(str::to_owned)))
        else {
            return;
        };
        s.queue_forget_turn(&task, status.as_deref());
        super::panels::close(s);
    })
}

pub(super) fn message_quote(
    s: &State,
    quote: &MessageReply,
    bot_name: &str,
    draft: bool,
    k: &Kit,
) -> El {
    if let Some(card) = &quote.card {
        return source_card::widget_card(s, quote, card, draft, k);
    }
    let name = quote.name.clone().unwrap_or_else(|| match quote.from {
        ReplyFrom::Bot => bot_name.to_owned(),
        ReplyFrom::Selection => tr("选中的文字"),
        _ => tr("我"),
    });
    let mut line = row()
        .key(if draft {
            "composer-reply"
        } else {
            "message-quote"
        })
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            el().size(2.0, 32.0)
                .radius(crate::theme::radius::PILL)
                .fill(k.c.bg_accent)
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(name)
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_base)
                        .max_lines(1),
                )
                .child(
                    text(&quote.text)
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .max_lines(1),
                ),
        );
    if draft {
        line = line.child(icon_button(
            "composer-cancel-reply",
            tr("取消回复"),
            &icons::X,
            28.0,
            k,
            State::clear_reply,
        ));
    }
    line
}

fn action_card(s: &State, m: &Value, k: &Kit) -> El {
    use super::action_card::{ActionCard, QUESTION, app_mark, shelf_note};
    use super::choice_group::{Choice, ChoiceGroup};
    let question = m["role"] == "question";
    let action = &m["action"];
    let id = action["id"].as_str().unwrap_or("").to_owned();
    if let Some(reason) = action["approval_notice"].as_str() {
        return approvals::label(
            tr(if action["status"] == "pending" {
                reason
            } else {
                approvals::ended(action)
            }),
            k,
        )
        .key(format!("approval-status-{id}"));
    }
    let payload_hash = action["payload_hash"].as_str().unwrap_or("").to_owned();
    let pending = action["status"] == "pending" && !id.is_empty() && !payload_hash.is_empty();
    let mut body: Vec<El> = approvals::source(action, k).into_iter().collect();
    body.extend(approvals::why(action, k));
    let mut footer: Vec<El> = Vec::new();
    let mut app = None;
    let mut title = None;
    let mut detail = None;
    let mut terminal_card_view = false;
    if question {
        let questions = action["request"]["body"]["questions"].as_array();
        let secret = questions
            .and_then(|q| q.first())
            .is_some_and(|q| q["secret"] == true);
        let terminal_command = questions.and_then(|q| q.first()).and_then(|q| {
            let cmd = q["command"]
                .as_str()
                .map(str::trim)
                .filter(|c| !c.is_empty())?;
            let cwd = q["cwd"].as_str().map(str::trim).filter(|c| !c.is_empty());
            let prompt = q["question"].as_str().map(str::trim).unwrap_or("");
            Some((prompt, cmd, cwd))
        });
        if let Some((prompt, command, cwd)) = terminal_command {
            terminal_card_view = true;
            let mut header_copy = col().grow(1.0).min_w(0.0).gap(1.0).child(
                // A finished card names the tool; the status line below says how it ended.
                text(tr(if pending {
                    "需在终端执行"
                } else {
                    "终端"
                }))
                .font(font(k, 14.0, 600.0))
                .color(k.c.text_base),
            );
            if let Some(dir) = cwd {
                header_copy = header_copy.child(
                    text(dir)
                        .key(format!("terminal-cwd-{id}"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .max_lines(1)
                        .truncate(),
                );
            }
            body.push(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(10.0)
                    .center_y()
                    .child(app_mark(
                        rune::icon(&super::icons::TERMINAL, 16.0).color(k.c.text_base),
                        k,
                    ))
                    .child(header_copy),
            );
            if pending {
                terminal_card(
                    s,
                    k,
                    &id,
                    &payload_hash,
                    prompt,
                    command,
                    cwd,
                    &mut body,
                    &mut footer,
                );
            } else {
                let key = format!("terminal-asked-{id}");
                let open = s.edits.contains_key(&key);
                let toggle = key.clone();
                body.push(
                    super::quiet_disclosure(k, key, tr("查看命令"), open)
                        .self_start()
                        .ml(-6.0)
                        .on_press(move |s: &mut State| {
                            if s.edits.remove(&toggle).is_none() {
                                s.edits.insert(toggle.clone(), rune::TextEdit::default());
                            }
                        }),
                );
                if open {
                    if !prompt.is_empty() {
                        body.push(super::rich_links::prompt(
                            s,
                            k,
                            format!("terminal-asked-prompt-{id}"),
                            &format!("terminal-asked-{id}"),
                            prompt,
                            13.0,
                        ));
                    }
                    body.push(terminal_command_block(s, k, &id, command).0);
                }
            }
        } else if secret && pending {
            let question = questions
                .and_then(|questions| questions.first())
                .and_then(|question| question["question"].as_str());
            secret_card(s, k, action, question, &mut body, &mut footer);
        } else if pending {
            let questions = questions.cloned().unwrap_or_default();
            let instant = questions.len() == 1 && questions[0]["multiple"] != true;
            // Several questions come one at a time, like Codex: answer one, the next takes its place.
            let count = questions.len();
            let step_key = format!("step-{id}-{payload_hash}");
            let step = s
                .edit(&step_key)
                .text
                .parse::<usize>()
                .unwrap_or(0)
                .min(count.saturating_sub(1));
            if count > 1 {
                body.push(
                    text(format!("{}/{count}", step + 1))
                        .key(format!("question-step-{id}"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                );
            }
            for (index, q) in questions.iter().enumerate() {
                if count > 1 && index != step {
                    continue;
                }
                let prompt = q["question"].as_str().unwrap_or("");
                let multiple = q["multiple"] == true;
                let chosen_key = format!("choices-{id}-{payload_hash}-{index}");
                let text_key = format!("answer-{id}-{payload_hash}-{index}");
                let chosen: Vec<String> =
                    serde_json::from_str(&s.edit(&chosen_key).text).unwrap_or_default();
                let mut field = col().gap(4.0).child(super::rich_links::prompt(
                    s,
                    k,
                    format!("question-prompt-{id}-{index}"),
                    &format!("question-{id}-{index}"),
                    prompt,
                    14.0,
                ));
                let mut options =
                    ChoiceGroup::new(format!("question-choices-{id}-{index}"), prompt)
                        .multiple(multiple)
                        .disabled(!s.ready || s.busy);
                let mut has_options = false;
                for (option_index, option) in q["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .enumerate()
                {
                    has_options = true;
                    let option = option.to_owned();
                    let selected = chosen.contains(&option);
                    let choose = chosen_key.clone();
                    let typed = text_key.clone();
                    let next = step_key.clone();
                    let action_id = id.clone();
                    let hash = payload_hash.clone();
                    options = options.choice(Choice::new(
                        format!("question-option-{id}-{index}-{option_index}"),
                        option.clone(),
                        selected,
                        move |s| {
                            if instant {
                                s.dispatch(Action::Answer {
                                    id: action_id.clone(),
                                    payload_hash: hash.clone(),
                                    answer: option.clone(),
                                    secret: None,
                                    skip: false,
                                    bot: None,
                                });
                            } else {
                                let mut chosen: Vec<String> =
                                    serde_json::from_str(&s.edit(&choose).text).unwrap_or_default();
                                if !multiple {
                                    chosen = vec![option.clone()];
                                    s.edits.remove(&typed);
                                } else if chosen.contains(&option) {
                                    chosen.retain(|v| v != &option);
                                } else {
                                    chosen.push(option.clone());
                                }
                                *s.edit_mut(&choose) = rune::TextEdit::new(
                                    serde_json::to_string(&chosen).unwrap_or_default(),
                                );
                                if !multiple && index + 1 < count {
                                    *s.edit_mut(&next) =
                                        rune::TextEdit::new((index + 1).to_string());
                                }
                            }
                        },
                    ));
                }
                if has_options {
                    field = field.child(options.build(k));
                }
                let disclosure = format!("direct-{id}-{payload_hash}-{index}");
                let toggle = disclosure.clone();
                footer.push(
                    super::quiet_disclosure(
                        k,
                        format!("question-direct-{id}-{index}"),
                        tr("直接回答"),
                        s.edits.contains_key(&disclosure),
                    )
                    .ml(-6.0)
                    .on_press(move |s: &mut State| {
                        if s.edits.remove(&toggle).is_none() {
                            s.edits.insert(toggle.clone(), rune::TextEdit::new("open"));
                        }
                    }),
                );
                footer.push(el().grow(1.0));
                if s.edits.contains_key(&disclosure) {
                    let bind = text_key.clone();
                    let clear_choices = chosen_key.clone();
                    let submit_id = id.clone();
                    let hash = payload_hash.clone();
                    let submit_questions = questions.clone();
                    let next = step_key.clone();
                    field = field
                        .children(has_options.then(|| crate::theme::hairline(k)))
                        .child(
                            crate::theme::well(
                                k,
                                TextInput::new(&s.edit(&text_key))
                                    .width(None)
                                    .label(format!("{prompt}：{}", tr("直接回答")))
                                    .placeholder(tr("直接回答"))
                                    .disabled(!s.ready || s.busy)
                                    .on_edit(move |s: &mut State| s.edit_mut(&bind))
                                    .on_change(move |s: &mut State, _| {
                                        if !multiple {
                                            s.edits.remove(&clear_choices);
                                        }
                                    })
                                    .on_submit(move |s: &mut State, _| {
                                        // Enter on an earlier question moves on; only the last sends.
                                        if index + 1 < count {
                                            *s.edit_mut(&next) =
                                                rune::TextEdit::new((index + 1).to_string());
                                        } else {
                                            submit_answers(s, &submit_id, &hash, &submit_questions)
                                        }
                                    })
                                    .plain()
                                    .build(k),
                                s.edit(&text_key).focused,
                            )
                            .key(format!("question-answer-{id}-{index}")),
                        );
                }
                body.push(field);
            }
            let skip_id = id.clone();
            let skip_hash = payload_hash.clone();
            footer.push(ghost_off(
                format!("question-skip-{id}"),
                tr("跳过"),
                k,
                !s.ready || s.busy,
                move |s| {
                    s.dispatch(Action::Answer {
                        id: skip_id.clone(),
                        payload_hash: skip_hash.clone(),
                        answer: tr("跳过"),
                        secret: None,
                        skip: false,
                        bot: None,
                    });
                },
            ));
            if step > 0 {
                let back = step_key.clone();
                footer.push(button_off(
                    format!("question-back-{id}"),
                    tr("上一题"),
                    k,
                    !s.ready || s.busy,
                    move |s| *s.edit_mut(&back) = rune::TextEdit::new((step - 1).to_string()),
                ));
            }
            let ready = answer_parts(s, &id, &payload_hash, &questions)
                .iter()
                .any(|v| !v.is_empty());
            if step + 1 < count {
                let next = step_key.clone();
                footer.push(
                    crate::theme::Button::new(tr("下一题"))
                        .variant(rune_kit::ButtonVariant::Submit)
                        .disabled(!s.ready || s.busy)
                        .on_press(move |s: &mut State| {
                            *s.edit_mut(&next) = rune::TextEdit::new((step + 1).to_string());
                        })
                        .build(k)
                        .key(format!("question-next-{id}")),
                );
            } else if !instant
                || !s
                    .edit(&format!("answer-{id}-{payload_hash}-0"))
                    .text
                    .trim()
                    .is_empty()
            {
                let submit_id = id.clone();
                let hash = payload_hash.clone();
                footer.push(
                    crate::theme::Button::new(tr("发送"))
                        .variant(rune_kit::ButtonVariant::Submit)
                        .disabled(!ready || !s.ready || s.busy)
                        .on_press(move |s: &mut State| {
                            submit_answers(s, &submit_id, &hash, &questions)
                        })
                        .build(k)
                        .key(format!("answer-submit-{id}")),
                );
            }
        }
    } else if action["request"].is_object() {
        let parts = approvals::details(s, action, k);
        app = Some(parts.app);
        title = Some(parts.title);
        detail = parts.detail;
        body.extend(parts.body);
        if pending {
            body.extend(approvals::rule_preview(s, action, k));
            footer.extend(approvals::expiry(action, k));
            footer.extend(approvals::buttons(s, action, &id, &payload_hash, true, k));
        }
    } else if pending {
        body.push(
            text(tr("正在读取操作详情…"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    if !pending {
        let asked = action["request"]["body"]["questions"]
            .as_array()
            .filter(|q| {
                question && !terminal_card_view && q.first().is_some_and(|q| q["secret"] != true)
            });
        if let Some(asked) = asked {
            let key = format!("asked-{id}");
            let open = s.edits.contains_key(&key);
            let toggle = key.clone();
            body.push(
                super::quiet_disclosure(k, key, tr("查看问题"), open)
                    .self_start()
                    .ml(-6.0)
                    .on_press(move |s: &mut State| {
                        if s.edits.remove(&toggle).is_none() {
                            s.edits.insert(toggle.clone(), rune::TextEdit::default());
                        }
                    }),
            );
            if open {
                for (i, q) in asked.iter().enumerate() {
                    let line = format!("{}. {}", i + 1, q["question"].as_str().unwrap_or(""));
                    body.push(super::rich_links::prompt(
                        s,
                        k,
                        format!("asked-{id}-{i}"),
                        &format!("asked-{id}-{i}"),
                        &line,
                        13.0,
                    ));
                }
            }
        }
        if question {
            footer.push(
                shelf_note(
                    tr(match action["status"].as_str().unwrap_or("") {
                        "answered" if terminal_card_view => "已完成",
                        "answered" => "已回答",
                        "denied" | "rejected" => "已拒绝",
                        "cancelled" => "已取消",
                        "failed" => "执行失败",
                        "expired" => "已过期",
                        _ => "正在读取…",
                    }),
                    false,
                    k,
                )
                .grow(1.0),
            );
        } else {
            let (shelf, error) = approvals::outcome(action, k);
            body.extend(error);
            footer.push(shelf);
        }
    }
    if question {
        return col()
            .key(format!("action-{id}"))
            .w_full()
            .min_w(0.0)
            .gap(if terminal_card_view { 10.0 } else { 8.0 })
            .children(body)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .justify_end()
                    .flex_wrap()
                    .children(footer),
            );
    }
    let card = ActionCard {
        key: format!("action-{id}"),
        app: app.unwrap_or_else(|| app_mark(rune::icon(&QUESTION, 20.0).color(k.c.text_muted), k)),
        title: title.unwrap_or_else(|| {
            text(tr("需要你的批准"))
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
        }),
        detail,
        pending,
        body,
        footer,
    };
    // In the replies' column: past the Bot's face, short of the owner's, no wider than a reply.
    col()
        .w_full()
        .max_w(REPLY_WIDTH)
        .pr(owner_gutter(s))
        .child(card.build(k))
}

/// A waiting approval on the phone's Bot list: what the chat's card says, and the two plain
/// decisions. `from` names its Bot when that Bot's row is not the one right above.
pub(super) fn waiting_card(s: &State, action: &Value, from: Option<&str>, k: &Kit) -> El {
    let id = action["id"].as_str().unwrap_or("");
    let hash = action["payload_hash"].as_str().unwrap_or("");
    let parts = approvals::details(s, action, k);
    let mut body: Vec<El> = from
        .map(|name| approvals::label(name, k).key("waiting-from"))
        .into_iter()
        .collect();
    body.extend(approvals::source(action, k));
    body.extend(approvals::why(action, k));
    body.extend(parts.body);
    body.extend(approvals::rule_preview(s, action, k));
    let mut footer: Vec<El> = approvals::expiry(action, k).into_iter().collect();
    footer.extend(approvals::buttons(s, action, id, hash, false, k));
    super::action_card::ActionCard {
        key: format!("waiting-{id}"),
        app: parts.app,
        title: parts.title,
        detail: parts.detail,
        pending: true,
        body,
        footer,
    }
    .build(k)
}

fn answer_parts(s: &State, id: &str, hash: &str, questions: &[Value]) -> Vec<String> {
    questions
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let mut chosen: Vec<String> =
                serde_json::from_str(&s.edit(&format!("choices-{id}-{hash}-{i}")).text)
                    .unwrap_or_default();
            let typed = s
                .edit(&format!("answer-{id}-{hash}-{i}"))
                .text
                .trim()
                .to_owned();
            if !typed.is_empty() {
                chosen.push(typed);
            }
            chosen.join(&tr("、"))
        })
        .collect()
}
fn submit_answers(s: &mut State, id: &str, hash: &str, questions: &[Value]) {
    const MAX_ANSWER_BYTES: usize = 32_000;

    if !s.ready || s.busy {
        return;
    }
    let parts = answer_parts(s, id, hash, questions);
    if !parts.iter().any(|v| !v.is_empty()) {
        return;
    }
    let answer = if questions.len() == 1 {
        parts[0].clone()
    } else {
        let unanswered = tr("（没答）");
        let mut answer = questions
            .iter()
            .zip(&parts)
            .map(|(question, part)| {
                format!(
                    "{}：{}",
                    question["question"].as_str().unwrap_or(""),
                    if part.is_empty() { &unanswered } else { part }
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if answer.len() > MAX_ANSWER_BYTES {
            let numbered = |omit_unanswered| {
                parts
                    .iter()
                    .enumerate()
                    .filter(|(_, part)| !(omit_unanswered && part.is_empty()))
                    .map(|(i, part)| {
                        format!(
                            "{}. {}",
                            i + 1,
                            if part.is_empty() { &unanswered } else { part }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            answer = numbered(false);
            if answer.len() > MAX_ANSWER_BYTES && parts.iter().any(String::is_empty) {
                answer = numbered(true);
            }
            if answer.len() > MAX_ANSWER_BYTES {
                s.error = Some(tr("答复超过 32,000 字节，请缩短后再发送。"));
                return;
            }
        }
        answer
    };
    if crate::composition::protected_chat_text(&answer) {
        s.error = Some(crate::composition::protected_chat_notice());
        return;
    }
    s.dispatch(Action::Answer {
        id: id.to_owned(),
        payload_hash: hash.to_owned(),
        answer,
        secret: None,
        skip: false,
        bot: None,
    });
}

fn terminal_command_block(s: &State, k: &Kit, id: &str, command: &str) -> (El, String) {
    let block = super::code_block::CodeBlock::new(format!("terminal-cmd-{id}"), command);
    let key = block.copy_key();
    let copy_key = key.clone();
    let el = block
        .language("sh")
        .sunken()
        .wrap(true)
        .copied(s.copied(&key))
        .build_in(k, move |s: &mut State, code, tx| {
            s.mark_copied(&key);
            tx.copy(code.to_owned());
            tx.wake_after(std::time::Duration::from_secs(2));
        });
    (el, copy_key)
}

#[allow(clippy::too_many_arguments)]
fn terminal_card(
    s: &State,
    k: &Kit,
    id: &str,
    payload_hash: &str,
    prompt: &str,
    command: &str,
    cwd: Option<&str>,
    body: &mut Vec<El>,
    footer: &mut Vec<El>,
) {
    const MAX_ANSWER_BYTES: usize = 32_000;
    let opened_key = format!("terminal-opened-{id}-{payload_hash}");
    let out_toggle_key = format!("terminal-out-open-{id}-{payload_hash}");
    let out_edit_key = format!("terminal-out-{id}-{payload_hash}");

    if !prompt.is_empty() {
        body.push(super::rich_links::prompt(
            s,
            k,
            format!("terminal-prompt-{id}"),
            &format!("terminal-{id}"),
            prompt,
            14.0,
        ));
    }
    let (block, copy_key) = terminal_command_block(s, k, id, command);
    body.push(block);
    if s.copied(&copy_key) || s.edits.contains_key(&opened_key) {
        body.push(
            text(tr("已复制命令，请在终端粘贴执行后点「已执行，继续」"))
                .key(format!("terminal-hint-{id}"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_accent)
                .wrap_anywhere(),
        );
    }
    let output_open = s.edits.contains_key(&out_toggle_key);
    if output_open {
        let bind = out_edit_key.clone();
        let edit_state = s.edit(&out_edit_key);
        let focused = edit_state.focused;
        let area = rune_kit::TextArea::new(&edit_state)
            .width(None)
            .auto_grow(3, 6)
            .label(tr("终端输出或备注（可选）"))
            .placeholder(tr("粘贴终端输出或备注（可选）"))
            .disabled(!s.ready || s.busy)
            .on_edit(move |s: &mut State| s.edit_mut(&bind))
            .build(k);
        body.push(
            crate::theme::well(k, area.w_full(), focused)
                .pl(8.0)
                .key(format!("terminal-output-{id}")),
        );
    }

    let toggle = out_toggle_key.clone();
    footer.push(
        super::quiet_disclosure(
            k,
            format!("terminal-output-toggle-{id}"),
            tr("附带输出"),
            output_open,
        )
        .ml(-6.0)
        .on_press(move |s: &mut State| {
            if s.edits.remove(&toggle).is_none() {
                s.edits.insert(toggle.clone(), rune::TextEdit::new("open"));
            }
        }),
    );
    footer.push(el().grow(1.0));

    let skip_id = id.to_owned();
    let skip_hash = payload_hash.to_owned();
    footer.push(
        crate::theme::Button::new(tr("跳过"))
            .variant(rune_kit::ButtonVariant::Ghost)
            .disabled(!s.ready || s.busy)
            .on_press(move |s: &mut State| {
                s.dispatch(Action::Answer {
                    id: skip_id.clone(),
                    payload_hash: skip_hash.clone(),
                    answer: tr("已跳过该终端命令。"),
                    secret: None,
                    skip: false,
                    bot: None,
                });
            })
            .build(k)
            .key(format!("terminal-skip-{id}")),
    );

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let cmd_text = command.to_owned();
        let copy_id = copy_key;
        let mark_opened = opened_key.clone();
        let open_cwd = cwd.map(str::to_owned);
        footer.push(
            crate::theme::Button::new(tr("打开终端"))
                .disabled(!s.ready || s.busy)
                .on_press_tx(move |s: &mut State, tx| {
                    tx.copy(cmd_text.clone());
                    s.mark_copied(&copy_id);
                    s.edits
                        .insert(mark_opened.clone(), rune::TextEdit::new("1"));
                    tx.wake_after(std::time::Duration::from_secs(2));
                    s.dispatch(Action::OpenTerminal {
                        cwd: open_cwd.clone(),
                    });
                })
                .build(k)
                .key(format!("terminal-open-{id}")),
        );
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let _ = cwd;

    let done_id = id.to_owned();
    let done_hash = payload_hash.to_owned();
    let read_out = out_edit_key.clone();
    footer.push(
        crate::theme::Button::new(tr("已执行，继续"))
            .variant(rune_kit::ButtonVariant::Submit)
            .disabled(!s.ready || s.busy)
            .on_press(move |s: &mut State| {
                if !s.ready || s.busy {
                    return;
                }
                let output = s.edit(&read_out).text.trim().to_owned();
                let answer = if output.is_empty() {
                    tr("已在终端执行该命令，请继续。")
                } else {
                    format!(
                        "{}\n\n```\n{}\n```",
                        tr("已在终端执行该命令，终端输出如下："),
                        output
                    )
                };
                if answer.len() > MAX_ANSWER_BYTES {
                    s.error = Some(tr("答复超过 32,000 字节，请缩短后再发送。"));
                    return;
                }
                if crate::composition::protected_chat_text(&answer) {
                    s.error = Some(crate::composition::protected_chat_notice());
                    return;
                }
                s.edits.remove(&read_out);
                s.dispatch(Action::Answer {
                    id: done_id.clone(),
                    payload_hash: done_hash.clone(),
                    answer,
                    secret: None,
                    skip: false,
                    bot: None,
                });
            })
            .build(k)
            .key(format!("terminal-done-{id}")),
    );
}

fn secret_card(
    s: &State,
    k: &Kit,
    action: &Value,
    question: Option<&str>,
    body: &mut Vec<El>,
    footer: &mut Vec<El>,
) {
    use super::vault::{Destination, chat_destination, key_input};
    let id = action["id"].as_str().unwrap_or_default().to_owned();
    let hash = action["payload_hash"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let bot = action["bot_id"].as_str().or(s.selected.as_deref());
    let fallback = tr("安全输入");
    let question = question.unwrap_or(&fallback);
    body.push(super::rich_links::prompt(
        s,
        k,
        format!("secret-prompt-{id}"),
        &format!("secret-{id}"),
        question,
        14.0,
    ));
    let Some((bot, destination)) = bot
        .filter(|bot| Some(*bot) == s.selected.as_deref())
        .and_then(|bot| chat_destination(s, bot).map(|destination| (bot.to_owned(), destination)))
    else {
        body.push(super::notice::danger(k, tr("此对话无权填写密钥。")));
        return;
    };
    let key = format!("secret-{id}-{hash}");
    let can_submit = s.ready && !s.busy && !s.edit(&key).text.trim().is_empty();
    let chat_view = s.chat_view;
    let (submit_key, submit_id, submit_hash, submit_bot) =
        (key.clone(), id.clone(), hash.clone(), bot.clone());
    let submit = move |s: &mut State| {
        if !s.ready
            || s.busy
            || s.chat_view != chat_view
            || s.selected.as_deref() != Some(submit_bot.as_str())
            || chat_destination(s, &submit_bot) != Some(destination)
        {
            return;
        }
        // Keep the masked value while this exact question is pending. This allows a
        // manual retry after failure. Navigation or a changed reply clears it.
        if let Some(edit) = s
            .edits
            .get(&submit_key)
            .filter(|edit| !edit.text.trim().is_empty())
        {
            s.dispatch(Action::Answer {
                id: submit_id.clone(),
                payload_hash: submit_hash.clone(),
                answer: "secret".into(),
                secret: Some(edit.text.clone()),
                skip: false,
                bot: Some(submit_bot.clone()),
            });
        }
    };
    let submit_input = submit.clone();
    body.push(key_input(
        s,
        k,
        &key,
        question,
        &fallback,
        !s.ready || s.busy,
        move |s, _| submit_input(s),
    ));
    let skip_id = id.clone();
    footer.push(ghost_off(
        format!("secret-skip-{id}"),
        tr("跳过"),
        k,
        !s.ready || s.busy,
        move |s| {
            if !s.ready
                || s.busy
                || s.chat_view != chat_view
                || s.selected.as_deref() != Some(bot.as_str())
                || chat_destination(s, &bot) != Some(destination)
            {
                return;
            }
            s.edits.remove(&key);
            s.dispatch(Action::Answer {
                id: skip_id.clone(),
                payload_hash: hash.clone(),
                answer: tr("跳过"),
                secret: None,
                skip: true,
                bot: Some(bot.clone()),
            });
        },
    ));
    let caption = tr(match destination {
        Destination::Personal => "保存到个人保险箱",
        Destination::Team => "保存到团队保险箱",
    });
    footer.push(
        crate::theme::Button::new(caption)
            .variant(rune_kit::ButtonVariant::Submit)
            .disabled(!can_submit)
            .on_press(submit)
            .build(k)
            .key(format!("secret-submit-{id}")),
    );
}

fn failed_turn_cat_prompt(m: &Value) -> String {
    let raw = m["end_note"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            m["text"]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
        .unwrap_or("");
    let cleaned = crate::presentation::redact_text(raw, &[]);
    let excerpt: String = cleaned
        .chars()
        .filter(|&c| !c.is_control() || c == '\n')
        .take(320)
        .collect();
    let excerpt = excerpt.trim();
    let summary = if excerpt.is_empty() {
        tr("没有完成，点开看看")
    } else {
        excerpt.to_owned()
    };
    genmubot_client_core::i18n::bundled_t("遇到这个报错，该怎么办？\n\n{0}", &[&summary])
}

fn ask_cat_failed_button(k: &Kit, key: String, prompt: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(tr("问小猫"))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .h(28.0)
        .px(10.0)
        .gap(5.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .fill(crate::theme::face_fill(k))
        .border(0.5, k.c.border_base)
        .hover(crate::theme::key_hover(k))
        .press(k.c.pressed)
        .press_scale(0.96)
        .child(
            rune::icon(&icons::PAW, 13.0)
                .color(k.c.text_weak)
                .a11y_hidden(),
        )
        .child(
            text(tr("问小猫"))
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1),
        )
        .on_press(move |s: &mut State| super::sidebar::ask_cat(s, Some(prompt.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn a_few_emoji_alone_are_said_large() {
        for yes in ["👌", " 🎉🎉 ", "👍🏽", "👨‍👩‍👧", "❤️", "😀😀😀"]
        {
            assert!(emoji_only(yes), "{yes}");
        }
        for no in ["", "好 👌", "ok", "😀😀😀😀", "1️⃣"] {
            assert!(!emoji_only(no), "{no}");
        }
    }

    fn notes(s: &State, _: &mut rune::Cx<State>) -> El {
        (0..s.messages.len()).fold(col().w_full(), |page, index| {
            page.child(message_row(s, index, &crate::theme::kit(false), 1200.0))
        })
    }

    #[test]
    fn chat_and_mail_dates_use_the_selected_month_name() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        assert_eq!(crate::view::written_day(day, "fr", true), "3 décembre 2026");
        assert_eq!(crate::view::written_day(day, "fr", false), "3 déc.");
        assert_eq!(crate::view::written_day(day, "en", false), "Dec 3");
        assert_eq!(crate::view::written_day(day, "pl", true), "3 grudnia 2026");
        assert_eq!(crate::view::written_day(day, "ru", true), "3 декабря 2026");
        assert_eq!(crate::view::written_day(day, "ko", true), "2026년 12월 3일");
    }

    #[test]
    fn a_bots_first_reply_each_day_shows_the_date_and_time() {
        let at = |id: i64, role: &str, day: u32| serde_json::json!({"id":id,"role":role,"text":"hi","created_at":format!("2026-11-{day}T12:00:00Z")});
        let state = State {
            selected: Some("alpha".into()),
            messages: vec![
                at(1, "user", 21),
                at(2, "assistant", 21),
                at(3, "assistant", 21),
                at(4, "user", 22),
                at(5, "assistant", 22),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(state, notes, (540.0, 1200.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let stamps = rt
            .elements()
            .iter()
            .filter(|element| {
                element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.contains("2026"))
            })
            .count();
        assert_eq!(stamps, 2);
    }

    #[test]
    fn system_notes_start_closed_and_open_without_revealing_raw_setup_prompts() {
        let state = State {
            selected: Some("alpha".into()),
            messages: vec![
                serde_json::json!({"id":1,"task_id":"setup","role":"system","origin":"setup","text":"Approved local summary"}),
                serde_json::json!({"id":2,"task_id":"routine","role":"system","origin":"routine","text":"literal **task prompt**"}),
                // An approved action's result goes back to the Bot; the card already shows it.
                serde_json::json!({"id":3,"task_id":"approval","role":"system","origin":"system","text":"executed"}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(state, notes, (540.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("message-bubble").is_none());
        assert!(rt.find("system-note-alpha-1-body").is_none());
        assert!(rt.find("system-note-alpha-3").is_none());
        assert!(
            !rt.elements()
                .iter()
                .any(|element| element.text.as_deref() == Some("Approved local summary"))
        );
        let (x, y) = rt.find("system-note-alpha-1").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("system-note-alpha-1-body").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|element| element.text.as_deref() == Some("Approved local summary"))
        );
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("system-note-alpha-1-body").is_none());
        let (x, y) = rt.find("system-note-alpha-2").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|element| element.text.as_deref() == Some("literal **task prompt**"))
        );
    }

    #[test]
    fn compact_divider_shows_running_state_and_toggles_markdown_summary() {
        let state = State {
            selected: Some("alpha".into()),
            messages: vec![
                serde_json::json!({"id":1,"task_id":"cmp-done","role":"system","origin":"compact","text":"Saved decision summary"}),
                serde_json::json!({"id":2,"task_id":"cmp-live","role":"system","origin":"compact","text":"","running":true}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(state, notes, (540.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("compact-note-alpha-1").is_some());
        assert!(rt.find("compact-note-alpha-2").is_some());
        assert!(rt.find("compact-note-alpha-1-body").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(crate::theme::tr("已压缩上下文").as_str()))
        );
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(crate::theme::tr("正在压缩上下文…").as_str()))
        );
        assert!(
            !rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Saved decision summary"))
        );
        // Clicking the completed divider expands the Markdown summary.
        let (x, y) = rt.find("compact-note-alpha-1").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.find("compact-note-alpha-1-body").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Saved decision summary"))
        );
        // Pressing Enter collapses it again.
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("compact-note-alpha-1-body").is_none());
    }

    #[test]
    fn the_chat_never_says_a_new_session_started() {
        let state = State {
            messages: vec![
                serde_json::json!({"id":1,"task_id":"one","role":"user","text":"Question","continuation":"fresh","continuation_reason":"Fresh conversation"}),
                serde_json::json!({"id":2,"task_id":"one","role":"assistant","text":"Answer","continuation":"fresh","continuation_reason":"Fresh conversation"}),
                serde_json::json!({"id":3,"task_id":"setup","role":"system","origin":"setup","text":"Summary","continuation":"fresh","continuation_reason":"Hidden setup handover"}),
                serde_json::json!({"id":4,"task_id":"two","role":"assistant","text":"Continued answer","continuation":"handoff","continuation_reason":"Changed model"}),
                serde_json::json!({"id":5,"task_id":"three","role":"user","text":"Queued","continuation":"queued","continuation_reason":"Hidden queue reason"}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(state, notes, (540.0, 1000.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let shown: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|element| {
                matches!(
                    element.text.as_deref(),
                    Some("Fresh conversation" | "Changed model")
                )
            })
            .filter_map(|element| element.text)
            .collect();
        // Starting a new session is the backend's business; memory carries over either way.
        assert!(shown.is_empty());
    }

    #[test]
    fn long_replies_and_owner_messages_end_at_the_same_right_edge() {
        let right = |view: fn(&State, &mut rune::Cx<State>) -> El| {
            let long = "long conversation ".repeat(60);
            let s = State {
                avatars_owner: true,
                avatars_bot: true,
                messages: vec![
                    serde_json::json!({"role":"assistant","text":long}),
                    serde_json::json!({"role":"user","text":long}),
                ],
                ..State::default()
            };
            let mut rt = Runtime::new(s, view, (600.0, 900.0), Env::new(false, 1.0));
            rt.set_system_reduced_motion(true);
            rt.frame(0.0);
            let ([x, _, w, _], _) = rt.presented("message-bubble").unwrap();
            x + w
        };
        let reply = right(|s, _| message_row(s, 0, &crate::theme::kit(false), 1200.0));
        let owner = right(|s, _| message_row(s, 1, &crate::theme::kit(false), 1200.0));
        assert_eq!(reply, owner);
    }

    #[test]
    fn a_long_owner_message_stays_within_the_reading_width() {
        let s = State {
            avatars_owner: true,
            messages: vec![
                serde_json::json!({"role":"user","text":"long conversation ".repeat(60)}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| message_row(s, 0, &crate::theme::kit(false), 1200.0),
            (390.0, 720.0),
            Env::new(false, 1.0),
        );
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        let (line, _) = rt.presented("message-line").unwrap();
        let (bubble, _) = rt.presented("message-bubble").unwrap();
        assert!(bubble[2] <= line[2] * 0.78 + 1.0, "{line:?} {bubble:?}");
        assert!(bubble[2] > line[2] * 0.70, "{line:?} {bubble:?}");
        assert!(bubble[3] > 60.0);
    }

    #[test]
    fn timeline_positions_track_streams_local_replacements_and_session_changes() {
        use serde_json::json;
        use std::sync::Arc;
        for versioned in [false, true] {
            let mut s = State {
                selected: Some("bot".into()),
                bots: vec![json!({"id":"bot"}), json!({"id":"other"})],
                backend_session: Some(1),
                unread_divider_after: Some(1),
                reactions: vec![json!({"entry":2})],
                ..State::default()
            };
            let version = |n| versioned.then_some((1, n));
            s.replace_messages(vec![
                json!({"id":1,"role":"user","task_id":"a"}),
                json!({"id":2,"role":"assistant","task_id":"a"}),
                json!({"id":3,"role":"assistant","task_id":"a","streaming":true}),
            ]);
            s.chat_ui_fingerprint = version(1);
            let original = TimelineIndex::cached(&s);
            s.composer.text.push('x');
            assert!(Arc::ptr_eq(&original, &TimelineIndex::cached(&s)));
            s.messages[2]["text"] = json!("more");
            s.chat_ui_fingerprint = version(2);
            assert!(Arc::ptr_eq(&original, &TimelineIndex::cached(&s)));
            assert_eq!(original.host(&s, &json!("a")).unwrap()["text"], "more");

            s.messages[1]["steps"] = json!([]);
            s.chat_ui_fingerprint = version(3);
            let richer = TimelineIndex::cached(&s);
            assert_eq!(richer.host(&s, &json!("a")).unwrap()["id"], 2);
            s.reactions[0]["entry"] = json!(3);
            s.chat_ui_fingerprint = version(4);
            let moved = TimelineIndex::cached(&s);
            assert_eq!(moved.reaction_indices(&s.messages[2]).as_ref(), &[0]);
            assert!(moved.reaction_indices(&s.messages[1]).is_empty());

            let mut local = s.messages.clone();
            local[1]["role"] = json!("changes");
            s.replace_messages(local);
            assert_eq!(s.chat_ui_fingerprint, None);
            let replaced = TimelineIndex::cached(&s);
            assert_eq!(replaced.changes(&s, &json!("a")).unwrap()["id"], 2);
            assert_eq!(replaced.host(&s, &json!("a")).unwrap()["id"], 3);
            assert_eq!(replaced.unread_divider_row, Some(2));

            s.chat_ui_fingerprint = version(5);
            s.bots.swap(0, 1);
            let reordered = TimelineIndex::cached(&s);
            assert_eq!(reordered.selected_bot, Some(1));
            s.backend_session = Some(2);
            assert!(!Arc::ptr_eq(&reordered, &TimelineIndex::cached(&s)));
        }
    }

    #[test]
    fn timeline_index_matches_linear_lookups() {
        use serde_json::json;
        let s = State {
            selected: Some("b2".into()),
            bots: vec![json!({"id": "b1"}), json!({"id": "b2"})],
            messages: vec![
                json!({"id": 10, "role": "user", "task_id": "t1", "text": "hi"}),
                json!({"id": 11, "role": "assistant", "task_id": "t1", "steps": []}),
                json!({"id": 12, "role": "assistant", "task_id": "t1", "text": "plain"}),
                json!({"id": 13, "role": "changes", "task_id": "t1", "files": []}),
                json!({"id": 20, "entry_ids": [21, 22], "role": "assistant", "task_id": "t2", "text": "next"}),
            ],
            reactions: vec![
                json!({"entry": 22, "emoji": "👍", "who": "user"}),
                json!({"entry": 20, "emoji": "🎉", "who": "bot"}),
                json!({"entry": 21, "emoji": "🔥", "who": "user"}),
            ],
            ..State::default()
        };
        let index = TimelineIndex::build(&s);
        assert_eq!(index.selected_bot, Some(1));
        assert!(std::ptr::eq(
            index.host(&s, &json!("t1")).unwrap(),
            super::super::changes::host(&s, &json!("t1")).unwrap()
        ));
        assert!(std::ptr::eq(
            index.changes(&s, &json!("t1")).unwrap(),
            &s.messages[3]
        ));
        assert_eq!(
            index.prev_assistant,
            vec![None, None, Some(1), Some(2), Some(2)]
        );
        assert_eq!(index.reaction_indices(&s.messages[4]).as_ref(), &[0, 1, 2]);
        assert!(index.reaction_indices(&s.messages[0]).is_empty());
    }

    #[test]
    fn failed_non_cat_turn_sends_its_error_to_the_cat_only_on_press() {
        use serde_json::json;

        let s = State {
            ready: true,
            bots_loaded: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "main", "name": "主助手", "main": true}),
                json!({"id": "cat", "name": "小猫", "special": "cat", "hidden": false}),
            ],
            selected: Some("main".into()),
            messages: vec![json!({
                "id": 1,
                "role": "assistant",
                "task_id": "t-err",
                "text": "连接模型超时，请检查网络",
                "failed": true,
                "retryable": true
            })],
            ..State::default()
        };
        let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);

        assert!(rt.find("retry-t-err").is_some());
        let (x, y) = rt
            .find("ask-cat-error-t-err")
            .expect("ask-cat button should appear beside retry on failed non-cat turn");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);

        assert_eq!(rt.state.selected.as_deref(), Some("cat"));
        assert!(rt.state.composer.text.is_empty());
        assert!(rt.state.actions.iter().any(|a| matches!(
            a, Action::Send { bot, sent, .. }
                if bot == "cat" && sent.contains("连接模型超时，请检查网络")
        )));

        // Failed cat turn must NOT show the ask-cat button.
        let cat_state = State {
            ready: true,
            bots_loaded: true,
            bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat", "hidden": false})],
            selected: Some("cat".into()),
            messages: vec![json!({
                "id": 2,
                "role": "assistant",
                "task_id": "t-cat-err",
                "text": "小猫出错了",
                "failed": true,
                "retryable": true
            })],
            ..State::default()
        };
        let mut cat_rt = Runtime::new(cat_state, notes, (640.0, 400.0), Env::new(false, 1.0));
        cat_rt.frame(0.0);
        assert!(cat_rt.find("retry-t-cat-err").is_some());
        assert!(
            cat_rt.find("ask-cat-error-t-cat-err").is_none(),
            "failed cat turn must not show ask-cat button"
        );
    }

    #[test]
    fn cat_action_pills_only_render_for_cat_assistant_replies_not_other_bots_or_end_notes() {
        use serde_json::json;

        const ACTION_MD: &str = "试试这样：\n\n```genmubot-cat-actions\n[{\"type\":\"open\",\"target\":\"general\",\"label\":\"通用设置\"}]\n```";

        // Non-Cat assistant reply must render the fence as a normal code block, never pills.
        let other_state = State {
            ready: true,
            bots_loaded: true,
            bots: vec![json!({"id": "main", "name": "主助手", "main": true})],
            selected: Some("main".into()),
            messages: vec![json!({
                "id": 1,
                "role": "assistant",
                "text": ACTION_MD
            })],
            ..State::default()
        };
        let mut other_rt = Runtime::new(other_state, notes, (640.0, 400.0), Env::new(false, 1.0));
        other_rt.frame(0.0);
        assert!(other_rt.find("cat-actions-1").is_none());
        assert!(other_rt.find("cat-action-1-0").is_none());
        assert!(other_rt.find("code-copy-1").is_some());

        // Cat assistant reply renders pills in body, while end_note stays a normal code block.
        let cat_state = State {
            ready: true,
            bots_loaded: true,
            bots: vec![json!({"id": "cat", "name": "小猫", "special": "cat"})],
            selected: Some("cat".into()),
            messages: vec![json!({
                "id": 2,
                "role": "assistant",
                "text": ACTION_MD,
                "end_note": ACTION_MD
            })],
            ..State::default()
        };
        let mut cat_rt = Runtime::new(cat_state, notes, (640.0, 500.0), Env::new(false, 1.0));
        cat_rt.frame(0.0);
        assert!(cat_rt.find("cat-actions-1").is_some());
        assert!(cat_rt.find("cat-action-1-0").is_some());
        assert!(
            cat_rt.find("code-copy-1").is_some(),
            "end_note must never render Cat action pills"
        );
    }

    #[test]
    fn memory_receipt_pills_render_and_open_space_targets() {
        use serde_json::json;

        let s = State {
            ready: true,
            bots_loaded: true,
            bots: vec![json!({"id": "main", "name": "主助手", "main": true})],
            selected: Some("main".into()),
            messages: vec![json!({
                "id": 42,
                "role": "assistant",
                "task_id": "t-receipt",
                "text": "已经记下你的发布规范，并学会了新技能。",
                "memory_receipt": {
                    "memory_updated": true,
                    "shared_updated": true,
                    "skills": ["deploy", "triage", "review", "ignored-fourth"]
                }
            })],
            ..State::default()
        };
        let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
        rt.frame(0.0);

        assert!(rt.find("memory-receipt-42").is_some());
        assert!(rt.find("receipt-memory-42").is_some());
        assert!(rt.find("receipt-shared-42").is_some());
        assert!(rt.find("receipt-skill-42-0").is_some());
        assert!(rt.find("receipt-skill-42-1").is_some());
        assert!(rt.find("receipt-skill-42-2").is_some());
        assert!(
            rt.find("receipt-skill-42-3").is_none(),
            "receipt should cap skill pills at 3"
        );

        let (mx, my) = rt.find("receipt-memory-42").unwrap();
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(0.0);
        assert_eq!(rt.state.space_shown().as_deref(), Some("bots/main/memory"));

        let (sx, sy) = rt.find("receipt-shared-42").unwrap();
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert_eq!(rt.state.space_shown().as_deref(), Some("shared"));

        let (kx, ky) = rt.find("receipt-skill-42-0").unwrap();
        rt.pointer_down(kx, ky);
        rt.pointer_up(kx, ky);
        rt.frame(0.0);
        assert_eq!(
            rt.state.space_shown().as_deref(),
            Some("bots/main/skills/deploy.md")
        );
    }

    #[test]
    fn memory_receipt_pills_hide_bot_pills_for_traded_and_special_bots_and_reject_bad_skill_names()
    {
        use serde_json::json;

        for (id, bot) in [
            (
                "traded",
                json!({"id": "traded", "name": "市场助手", "market": {"listing": "x"}}),
            ),
            (
                "cat",
                json!({"id": "cat", "name": "小猫", "special": "cat"}),
            ),
        ] {
            let s = State {
                ready: true,
                bots_loaded: true,
                bots: vec![bot],
                selected: Some(id.into()),
                messages: vec![json!({
                    "id": 70,
                    "role": "assistant",
                    "text": "完成",
                    "memory_receipt": {
                        "memory_updated": true,
                        "shared_updated": true,
                        "skills": ["secret-skill"]
                    }
                })],
                ..State::default()
            };
            let mut rt = Runtime::new(s, notes, (640.0, 400.0), Env::new(false, 1.0));
            rt.frame(0.0);
            assert!(rt.find("receipt-memory-70").is_none());
            assert!(rt.find("receipt-skill-70-0").is_none());
            assert!(rt.find("receipt-shared-70").is_some());
        }

        // Group speaker that is a traded bot must also suppress bot-scoped pills.
        let group_state = State {
            ready: true,
            bots_loaded: true,
            bots: vec![
                json!({"id": "room1", "name": "群聊", "provider": "room", "members": ["traded"]}),
                json!({"id": "traded", "name": "市场助手", "market": {"listing": "x"}}),
            ],
            selected: Some("room1".into()),
            messages: vec![json!({
                "id": 71,
                "role": "assistant",
                "speaker": "traded",
                "text": "群内回复",
                "memory_receipt": {
                    "memory_updated": true,
                    "shared_updated": false,
                    "skills": ["hidden-skill"]
                }
            })],
            ..State::default()
        };
        let mut group_rt = Runtime::new(group_state, notes, (640.0, 400.0), Env::new(false, 1.0));
        group_rt.frame(0.0);
        assert!(group_rt.find("memory-receipt-71").is_none());

        // Malformed skill names are rejected before constructing space::show paths.
        let bad_skill_state = State {
            ready: true,
            bots_loaded: true,
            bots: vec![json!({"id": "main", "name": "主助手", "main": true})],
            selected: Some("main".into()),
            messages: vec![json!({
                "id": 72,
                "role": "assistant",
                "text": "已尝试",
                "memory_receipt": {
                    "memory_updated": false,
                    "shared_updated": false,
                    "skills": ["../escape", "a/b", "a\\b", "a\0b", ".dot", "foo..bar", "valid"]
                }
            })],
            ..State::default()
        };
        let mut bad_rt = Runtime::new(bad_skill_state, notes, (640.0, 400.0), Env::new(false, 1.0));
        bad_rt.frame(0.0);
        assert!(bad_rt.find("receipt-skill-72-0").is_some());
        assert!(bad_rt.find("receipt-skill-72-1").is_none());
        let (x, y) = bad_rt.find("receipt-skill-72-0").unwrap();
        bad_rt.pointer_down(x, y);
        bad_rt.pointer_up(x, y);
        bad_rt.frame(0.0);
        assert_eq!(
            bad_rt.state.space_shown().as_deref(),
            Some("bots/main/skills/valid.md")
        );
    }

    #[test]
    fn tools_menu_toggles_message_bookmark_and_marks_bookmarked_messages() {
        use serde_json::json;

        fn unwrap_action(action: &Action) -> &Action {
            match action {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }
        let mut s = State {
            ready: true,
            bots_loaded: true,
            backend_session: Some(2),
            bots: vec![json!({"id": "b1", "name": "助手"})],
            selected: Some("b1".into()),
            messages: vec![json!({
                "id": 42,
                "entry": 42,
                "role": "assistant",
                "text": "重要结论"
            })],
            ..State::default()
        };
        open_tools(&mut s, 42, None);

        let mut rt = Runtime::new(
            s,
            |s, cx| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .gap(8.0)
                    .child(notes(s, cx))
                    .children(tools_menu(s, &k).map(|m| m.build(&k)))
            },
            (640.0, 560.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("message-bookmarked-42").is_none());
        assert!(rt.find("message-bookmark").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == &tr("收藏消息")));

        let (bx, by) = rt.find("message-bookmark").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ToggleBookmark {
                bot,
                entry_id: 42,
                bookmarked: true,
            } if bot == "b1"
        )));

        rt.update(|s, _| {
            s.actions.clear();
            s.panel_cache.insert(
                crate::model::bookmarks_path("b1"),
                json!({
                    "bookmarks": [{
                        "entry_id": 42,
                        "thread": "",
                        "from": "bot",
                        "preview": "重要结论",
                        "created_at": "2026-12-08T00:00:00Z"
                    }]
                }),
            );
            open_tools(s, 42, None);
        });
        rt.frame(0.0);

        assert!(rt.find("message-bookmarked-42").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == &tr("取消收藏")));

        let (bx, by) = rt.find("message-bookmark").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ToggleBookmark {
                bot,
                entry_id: 42,
                bookmarked: false,
            } if bot == "b1"
        )));

        // Archived threads and watch-only private member tabs for Team Bot admins hide bookmark write.
        rt.update(|s, _| {
            s.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "admin"}})];
            s.threads = vec![
                json!({"id": "team-main-original", "archived": true}),
                json!({"id": "u-tanaka-b1", "archived": false}),
            ];
            s.thread = Some("team-main-original".into());
            open_tools(s, 42, None);
        });
        rt.frame(0.0);
        assert!(rt.find("message-bookmark").is_none());

        rt.update(|s, _| {
            s.thread = Some("u-tanaka-b1".into());
            open_tools(s, 42, None);
        });
        rt.frame(0.0);
        assert!(rt.find("message-bookmark").is_none());

        // Non-admin member on their own private thread can still bookmark.
        rt.update(|s, _| {
            s.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "member"}})];
            open_tools(s, 42, None);
        });
        rt.frame(0.0);
        assert!(rt.find("message-bookmark").is_some());
    }

    #[test]
    fn message_context_menu_offers_fork_only_for_completed_bot_turns_with_task_id() {
        use serde_json::json;

        fn unwrap_action(a: &Action) -> &Action {
            match a {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "b1", "name": "助手"}),
                json!({"id": "r1", "name": "群聊", "members": ["b1"]}),
            ],
            selected: Some("b1".into()),
            thread: Some("t-source".into()),
            messages: vec![
                json!({
                    "id": 10,
                    "entry": 10,
                    "task_id": "task-42",
                    "role": "assistant",
                    "text": "完成回复"
                }),
                json!({
                    "id": 11,
                    "entry": 11,
                    "role": "user",
                    "text": "草稿消息"
                }),
                json!({
                    "id": 12,
                    "entry": 12,
                    "task_id": "task-failed",
                    "failed": true,
                    "role": "assistant",
                    "text": "失败消息"
                }),
            ],
            ..State::default()
        };
        open_tools(&mut s, 10, None);

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .children(tools_menu(s, &k).map(|m| m.build(&k)))
            },
            (480.0, 520.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        assert!(rt.find("message-fork").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == &tr("从此处分叉")));

        let (fx, fy) = rt.find("message-fork").unwrap();
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ForkThread {
                bot,
                source_thread,
                up_to_task_id,
                ..
            } if bot == "b1"
                && source_thread.as_deref() == Some("t-source")
                && up_to_task_id == "task-42"
        )));

        // Unsent draft without task_id omits fork item.
        rt.update(|s, _| {
            s.handoff_in_flight = None;
            open_tools(s, 11, None);
        });
        rt.frame(0.0);
        assert!(rt.find("message-fork").is_none());

        // Failed turn omits fork item.
        rt.update(|s, _| {
            open_tools(s, 12, None);
        });
        rt.frame(0.0);
        assert!(rt.find("message-fork").is_none());

        // Group chat / room omits fork item even when message has task_id.
        rt.update(|s, _| {
            s.selected = Some("r1".into());
            s.thread = None;
            open_tools(s, 10, None);
        });
        rt.frame(0.0);
        assert!(rt.find("message-fork").is_none());
    }

    #[test]
    fn fork_guards_block_archived_watch_only_no_private_thread_sleeping_and_notice() {
        use serde_json::json;

        let base_state = || State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "b1", "name": "助手"})],
            selected: Some("b1".into()),
            thread: Some("t-source".into()),
            threads: vec![json!({"id": "t-source", "title": "原对话"})],
            messages: vec![json!({
                "id": 10,
                "entry": 10,
                "task_id": "task-42",
                "role": "assistant",
                "text": "完成回复"
            })],
            ..State::default()
        };

        // 1. Archived thread is blocked in both forkable_task and queue_fork_thread.
        let mut archived = base_state();
        archived.threads = vec![json!({"id": "t-source", "archived": true})];
        assert!(forkable_task(&archived, &archived.messages[0], "b1").is_none());
        assert!(!archived.queue_fork_thread("task-42".into()));

        // 2. Admin watching another member's private u-* tab (watch-only) is blocked.
        let mut watch_only = base_state();
        watch_only.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "admin"}})];
        watch_only.thread = Some("u-tanaka-b1".into());
        watch_only.threads = vec![json!({"id": "u-tanaka-b1"})];
        assert!(forkable_task(&watch_only, &watch_only.messages[0], "b1").is_none());
        assert!(!watch_only.queue_fork_thread("task-42".into()));

        // 3. Chat-only team member without private_thread support is blocked,
        //    while one with private_thread is allowed.
        let mut no_private = base_state();
        no_private.bots = vec![json!({"id": "b1", "name": "团队助手", "team": {"role": "member"}})];
        no_private.private_thread = None;
        assert!(forkable_task(&no_private, &no_private.messages[0], "b1").is_none());
        assert!(!no_private.queue_fork_thread("task-42".into()));
        no_private.private_thread = Some("u-alice-b1".into());
        assert_eq!(
            forkable_task(&no_private, &no_private.messages[0], "b1").as_deref(),
            Some("task-42")
        );
        assert!(no_private.queue_fork_thread("task-42".into()));
        assert!(no_private.handoff_is_fork);

        // 4. Legacy sleeping_bots entitlement does not block a personal bot.
        let mut sleeping = base_state();
        sleeping.boot = json!({"entitlements": {"sleeping_bots": ["b1"]}});
        assert_eq!(
            forkable_task(&sleeping, &sleeping.messages[0], "b1").as_deref(),
            Some("task-42")
        );
        assert!(sleeping.queue_fork_thread("task-42".into()));

        // 5. Notice-origin message is blocked in both forkable_task and queue_fork_thread.
        let mut notice = base_state();
        notice.messages = vec![json!({
            "id": 10,
            "entry": 10,
            "task_id": "task-notice",
            "origin": "notice",
            "role": "assistant",
            "text": "系统通知"
        })];
        assert!(forkable_task(&notice, &notice.messages[0], "b1").is_none());
        assert!(!notice.queue_fork_thread("task-notice".into()));
    }

    #[test]
    fn tools_menu_exposes_edit_and_regenerate_for_latest_turn_only() {
        use crate::composition::{DraftBook, Scope};
        use serde_json::json;

        let scope = Scope::new(1, "main", None);
        let book = DraftBook::default();
        let text_only = book.capture(scope.clone(), "最新问题", &[]).unwrap();
        let with_file = book
            .capture(scope.clone(), "带附件问题", &["att-1".into()])
            .unwrap();

        let base_state = || {
            let mut s = State {
                ready: true,
                backend_session: Some(1),
                bots: vec![json!({"id": "main", "name": "主助手"})],
                selected: Some("main".into()),
                messages: vec![
                    json!({"id": 1, "entry": 1, "role": "user", "task_id": "t1", "task_status": "completed", "text": "旧问题"}),
                    json!({"id": 2, "entry": 2, "role": "assistant", "task_id": "t1", "task_status": "completed", "text": "旧回答"}),
                    json!({"id": 3, "entry": 3, "role": "user", "task_id": "t2", "task_status": "completed", "text": "最新问题"}),
                    json!({"id": 4, "entry": 4, "role": "assistant", "task_id": "t2", "task_status": "completed", "text": "最新回答"}),
                ],
                ..State::default()
            };
            s.retry_sources.insert("t2".into(), text_only.clone());
            s
        };

        let render_menu = |s: State| -> Box<Runtime<State>> {
            let mut rt = Box::new(Runtime::new(
                s,
                |s, _| {
                    let k = crate::theme::kit(false);
                    tools_menu(s, &k).map(|m| m.build(&k)).unwrap_or_else(col)
                },
                (320.0, 480.0),
                Env::new(false, 1.0),
            ));
            rt.frame(0.0);
            rt
        };

        let mut s = base_state();
        open_tools(&mut s, 3, None);
        let mut rt = render_menu(s);
        assert!(rt.find("message-edit").is_some());
        assert!(rt.find("message-regenerate").is_none());
        let (x, y) = rt.find("message-edit").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.composer.text, "最新问题");
        assert!(rt.state.editing_current_turn());
        assert!(rt.state.panel.is_none());

        let mut s = base_state();
        s.retry_sources.insert("t2".into(), with_file);
        open_tools(&mut s, 3, None);
        let rt = render_menu(s);
        assert!(rt.find("message-edit").is_none());

        let mut s = base_state();
        open_tools(&mut s, 4, None);
        let mut rt = render_menu(s);
        assert!(rt.find("message-regenerate").is_some());
        assert!(rt.find("message-edit").is_none());
        let (x, y) = rt.find("message-regenerate").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| {
            let inner = match a {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            };
            matches!(inner, Action::RetrySnapshot(sent) if sent.replaces.as_deref() == Some("t2"))
        }));
        assert!(rt.state.panel.is_none());

        for old_entry in [1, 2] {
            let mut s = base_state();
            open_tools(&mut s, old_entry, None);
            let rt = render_menu(s);
            assert!(rt.find("message-edit").is_none());
            assert!(rt.find("message-regenerate").is_none());
        }

        // Running chat or room chat suppresses both actions.
        let mut s = base_state();
        s.running = true;
        open_tools(&mut s, 4, None);
        assert!(render_menu(s).find("message-regenerate").is_none());

        let mut s = base_state();
        s.bots[0]["members"] = json!(["a", "b"]);
        open_tools(&mut s, 4, None);
        assert!(render_menu(s).find("message-regenerate").is_none());

        for entry in [3, 4] {
            let mut s = base_state();
            s.thread = Some("arch-1".into());
            s.threads = vec![json!({"id": "arch-1", "title": "旧对话", "archived": true})];
            let arch_scope = Scope::new(1, "main", Some("arch-1"));
            let arch_src = book.capture(arch_scope, "最新问题", &[]).unwrap();
            s.retry_sources.insert("t2".into(), arch_src);
            open_tools(&mut s, entry, None);
            let rt = render_menu(s);
            assert!(rt.find("message-edit").is_none());
            assert!(rt.find("message-regenerate").is_none());
        }

        // Stale closure re-validation: if a run starts after the menu rendered, clicking
        // message-regenerate or message-edit must not dispatch Retry or enter edit mode.
        let mut s = base_state();
        open_tools(&mut s, 4, None);
        let mut rt = render_menu(s);
        let (x, y) = rt.find("message-regenerate").unwrap();
        rt.state.running = true;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.actions.is_empty());
        assert!(rt.state.panel.is_none());

        let mut s = base_state();
        open_tools(&mut s, 3, None);
        let mut rt = render_menu(s);
        let (x, y) = rt.find("message-edit").unwrap();
        rt.state.chat_loading = true;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!rt.state.editing_current_turn());
        assert!(rt.state.panel.is_none());
    }

    #[test]
    fn unread_divider_renders_before_first_new_message_and_respects_lifecycle() {
        use serde_json::json;

        // 1) Divider appears once right before the first message strictly after unread_divider_after.
        let s = State {
            ready: true,
            bots: vec![json!({"id": "main", "name": "主助手"})],
            selected: Some("main".into()),
            unread_divider_after: Some(10),
            messages: vec![
                json!({"id": 10, "entry": 10, "role": "user", "text": "旧消息"}),
                json!({"id": 11, "entry": 11, "role": "assistant", "text": "第一条新回复"}),
                json!({"id": 12, "entry": 12, "role": "assistant", "text": "第二条新回复"}),
            ],
            ..State::default()
        };
        let mut rt = Runtime::new(s, notes, (640.0, 500.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let dividers: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref() == Some("unread-divider"))
            .collect();
        assert_eq!(dividers.len(), 1, "expected exactly one unread divider");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("以下为新消息"))
        );
        assert_eq!(unread_divider_row(&rt.state), Some(1));

        // 2) Brand-new chat with no earlier message before the unread entry never renders a divider.
        let s_first = State {
            ready: true,
            bots: vec![json!({"id": "main", "name": "主助手"})],
            selected: Some("main".into()),
            unread_divider_after: Some(5),
            messages: vec![json!({"id": 11, "entry": 11, "role": "assistant", "text": "开场白"})],
            ..State::default()
        };
        let mut rt_first = Runtime::new(s_first, notes, (640.0, 300.0), Env::new(false, 1.0));
        rt_first.frame(0.0);
        assert!(rt_first.find("unread-divider").is_none());

        // 3) Returning to an unread Bot captures previous last-read cursor; switching or sending clears it.
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![
                json!({"id": "alpha", "name": "Alpha", "unread": false}),
                json!({"id": "beta", "name": "Beta", "unread": false}),
            ],
            selected: Some("alpha".into()),
            messages: vec![
                json!({"id": 10, "entry": 10, "role": "user", "text": "hi"}),
                json!({"id": 11, "entry": 11, "role": "assistant", "text": "hello"}),
            ],
            ..State::default()
        };
        // Switch away to Beta: records Alpha's last seen entry (11) and clears divider.
        s.select_bot("beta".into());
        assert_eq!(s.unread_divider_after, None);
        assert_eq!(s.last_read_entries.get("alpha"), Some(&11));

        // Alpha receives unread messages in the background, then user opens Alpha.
        s.bots[0]["unread"] = json!(true);
        s.select_bot("alpha".into());
        assert_eq!(s.unread_divider_after, Some(11));

        // Sending a new user message clears the unread divider immediately.
        s.chat_loading = false;
        s.attachment_ready.insert("alpha".into());
        s.composer = rune::TextEdit::new("新的提问");
        s.queue_send();
        assert_eq!(s.unread_divider_after, None);
    }

    #[test]
    fn compact_divider_keeps_running_state_while_streaming_and_expands_only_when_complete() {
        use serde_json::json;

        // 1. Streaming compact (running: true + partial text) stays in running state without button role.
        let s_stream = State {
            ready: true,
            bots: vec![json!({"id": "main", "name": "主助手"})],
            selected: Some("main".into()),
            messages: vec![json!({
                "id": 1,
                "role": "system",
                "origin": "compact",
                "running": true,
                "text": "正在流式输出的摘要草稿…"
            })],
            ..State::default()
        };
        let mut rt_stream = Runtime::new(s_stream, notes, (340.0, 260.0), Env::new(false, 1.0));
        rt_stream.frame(0.0);
        let chip = rt_stream
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("compact-note-main-1"))
            .expect("streaming compact chip");
        assert_eq!(chip.label.as_deref(), Some("正在压缩上下文…"));
        assert_ne!(chip.role, "button");
        assert!(chip.rect[0] + chip.rect[2] <= 340.5);
        // Clicking while streaming must not open summary body.
        let cx = chip.rect[0] + chip.rect[2] * 0.5;
        let cy = chip.rect[1] + chip.rect[3] * 0.5;
        rt_stream.pointer_down(cx, cy);
        rt_stream.pointer_up(cx, cy);
        rt_stream.frame(0.0);
        assert!(rt_stream.find("compact-note-main-1-body").is_none());

        // 2. Completed compact exposes button role and toggles expanded summary cleanly.
        let s_done = State {
            ready: true,
            bots: vec![json!({"id": "main", "name": "主助手"})],
            selected: Some("main".into()),
            messages: vec![json!({
                "id": 2,
                "role": "system",
                "origin": "compact",
                "text": "## 摘要\n- 已完成核心修改"
            })],
            ..State::default()
        };
        let mut rt_done = Runtime::new(s_done, notes, (340.0, 320.0), Env::new(false, 1.0));
        rt_done.frame(0.0);
        let done_chip = rt_done
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("compact-note-main-2"))
            .expect("completed compact chip");
        assert_eq!(done_chip.label.as_deref(), Some("已压缩上下文"));
        assert_eq!(done_chip.role, "button");
        let dx = done_chip.rect[0] + done_chip.rect[2] * 0.5;
        let dy = done_chip.rect[1] + done_chip.rect[3] * 0.5;
        rt_done.pointer_down(dx, dy);
        rt_done.pointer_up(dx, dy);
        rt_done.frame(0.0);
        assert!(rt_done.find("compact-note-main-2-body").is_some());
    }

    #[test]
    fn reaction_and_tools_triggers_stay_distinct_and_bookmark_badge_unbookmarks() {
        use serde_json::json;

        let mut s = State {
            ready: true,
            backend_session: Some(1),
            bots: vec![json!({"id": "main", "name": "主助手"})],
            selected: Some("main".into()),
            messages: vec![json!({
                "id": 42,
                "entry": 42,
                "role": "assistant",
                "text": "重要结论"
            })],
            ..State::default()
        };
        s.panel_cache.insert(
            crate::model::bookmarks_path("main"),
            json!({
                "bookmarks": [{
                    "entry_id": 42,
                    "thread": "",
                    "from": "bot",
                    "preview": "重要结论",
                    "created_at": "2026-12-08T00:00:00Z"
                }]
            }),
        );
        let mut rt = Runtime::new(s, notes, (720.0, 360.0), Env::new(false, 1.0));
        rt.frame(0.0);

        // Both triggers exist with distinct keys (`message-react-42` vs `message-tools-42`).
        let (rx, ry) = rt.find("message-react-42").expect("reaction trigger");
        let (tx, ty) = rt.find("message-tools-42").expect("tools trigger");
        assert!((rx - tx).abs() > 1.0 || (ry - ty).abs() > 1.0);

        // Clicking reaction trigger opens reactions-only menu; clicking tools trigger opens full menu.
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        assert!(
            rt.state
                .message_menu
                .as_ref()
                .is_some_and(|m| m.reactions_only)
        );

        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        assert!(
            rt.state
                .message_menu
                .as_ref()
                .is_some_and(|m| !m.reactions_only)
        );

        // Clicking `message-bookmarked-42` dispatches ToggleBookmark { entry_id: 42, bookmarked: false }.
        let (bx, by) = rt
            .find("message-bookmarked-42")
            .expect("bookmarked badge rendered");
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|a| {
            let a = match a {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            };
            matches!(
                a,
                Action::ToggleBookmark {
                    bot,
                    entry_id: 42,
                    bookmarked: false,
                } if bot == "main"
            )
        }));
    }
}
