//! Virtual message rows and safe approval/question cards.
use super::*;
use crate::composition::{MessageReply, ReplyFrom};

pub(crate) mod approvals;
mod reuse;

#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn report_fixture(s: &mut State, entry: i64) {
    open_tools(s, entry, None);
    reuse::open(s);
}

/// A reply at its widest: about 41 CJK characters, or 90 Latin ones, to a line.
pub(super) const REPLY_WIDTH: f32 = 640.0;

pub(super) fn owner_gutter(s: &State) -> f32 {
    if s.avatars_owner { 40.0 } else { 0.0 }
}

/// How far the owner's 32pt avatar hangs, so it is level with the first line of their bubble.
fn owner_drop(k: &Kit) -> f32 {
    (line(k, 22.4) + 12.0 - 32.0) / 2.0
}

/// How wide the owner's words are in their bubble, as `reply_room` is for a reply's; 0 before a
/// chat was laid out.
pub(super) fn said_room(s: &State) -> f32 {
    let reply = s.widgets.reply_room.get();
    if reply <= 0.0 {
        return 0.0;
    }
    ((reply + 20.0 + owner_gutter(s)) * 0.78).min(560.0) - 20.0
}

fn stamp(message: &Value) -> Option<&str> {
    message["created_at"]
        .as_str()
        .or_else(|| message["timestamp"].as_str())
}

#[derive(Clone)]
pub(super) struct CachedTimestamp {
    pub(super) date: Option<chrono::NaiveDate>,
    pub(super) hhmm: Option<std::sync::Arc<str>>,
    /// Local minutes since the epoch.
    pub(super) minutes: Option<i64>,
}

const TIMESTAMP_CACHE_CAP: usize = 2048;
const TZ_OFFSET_REFRESH: std::time::Duration = std::time::Duration::from_secs(10);

struct TimestampCache {
    tz_offset_secs: i32,
    tz_checked_at: Option<std::time::Instant>,
    entries: super::BoundedCache<String, CachedTimestamp>,
}

impl Default for TimestampCache {
    fn default() -> Self {
        Self {
            tz_offset_secs: 0,
            tz_checked_at: None,
            entries: super::BoundedCache::with_cap(TIMESTAMP_CACHE_CAP),
        }
    }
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
        let hhmm = naive
            .map(|t| std::sync::Arc::<str>::from(format!("{:02}:{:02}", t.hour(), t.minute())));
        let minutes = naive.map(|t| t.and_utc().timestamp().div_euclid(60));
        let parsed = CachedTimestamp {
            date,
            hhmm,
            minutes,
        };
        self.entries.insert(raw.to_owned(), parsed.clone(), 0);
        parsed
    }
}

thread_local! {
    static TIMESTAMP_CACHE: std::cell::RefCell<TimestampCache> =
        std::cell::RefCell::new(TimestampCache::default());
}

pub(super) fn cached_timestamp(message: &Value) -> Option<CachedTimestamp> {
    let raw = stamp(message)?;
    Some(TIMESTAMP_CACHE.with(|cache| cache.borrow_mut().get_or_parse(raw)))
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
        let on_card = |words: El| {
            crate::theme::card(k)
                .max_w(REPLY_WIDTH)
                .px(12.0)
                .py(8.0)
                .child(words)
        };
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
            return on_card(
                row()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(warning)
                    .child(action),
            );
        }
        return on_card(warning);
    }
    let origin = message["origin"].as_str().unwrap_or("");
    if origin == "compact" || message["auto_compact"] == true {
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
            if can_open {
                s.toggle_edit_flag(&toggle);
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
                rune::icon(&super::icons::ARCHIVE, 14.0)
                    .color(k.c.icon_base)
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
        // The engine's own compaction shows the same divider, with why on hover.
        // Known limit: hover only, so touch screens never show why.
        if message["auto_compact"] == true {
            let why = tr("对话太长，Bot 自动把前面的内容压缩成了摘要，早先的细节可能记不全");
            chip = chip.help(why);
        }
        if can_open {
            chip = chip
                .role("button")
                .expanded(opened)
                .focusable(true)
                .preserve_focus_on_press(super::conversation::typing(s, super::quota::PHONE))
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::PILL)
                .child(disclosure_chevron(k, opened))
                .on_press(change)
                .press_on_return();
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
        s.toggle_edit_flag(&toggle);
    };
    let summary = row()
        .key(key.clone())
        .role("button")
        .label(&title)
        .expanded(opened)
        .focusable(true)
        .preserve_focus_on_press(super::conversation::typing(s, super::quota::PHONE))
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
        .on_press(change)
        .press_on_return();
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

fn message_bubble() -> El {
    col()
        .key(MESSAGE_BUBBLE)
        .gap(6.0)
        .min_w(0.0)
        .radius(crate::theme::radius::MD)
}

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

/// Keep local field IDs and jump targets aligned when narration is inserted between cards.
fn reply_parts<'r, 'p>(
    row: &'r str,
    parts: &'p [Value],
) -> impl Iterator<Item = (&'p Value, String)> + use<'r, 'p> {
    let mut cards = 0;
    parts.iter().enumerate().map(move |(index, part)| {
        let key = if super::markdown::has_reply_card(
            part["text"].as_str().unwrap_or_default(),
            part["streaming"] == true,
        ) {
            cards += 1;
            // Only the old part 0 is unambiguous. Later slots could have counted narration.
            if cards == 1 {
                format!("{row}-part-0")
            } else {
                format!("{row}-card-{cards}")
            }
        } else {
            crate::presentation::message_key(part, index)
        };
        (part, key)
    })
}

pub(in crate::view) fn card_part_and_key(
    s: &State,
    index: usize,
    entry: i64,
) -> Option<(&Value, String)> {
    let message = s.messages.get(index)?;
    let row = s.message_key_at(index);
    if reply_part(message, entry).is_some()
        && let Some((part, key)) =
            reply_parts(&row, message.list("parts")).find(|(p, _)| p["id"].as_i64() == Some(entry))
    {
        return Some((part, key));
    }
    Some((message, row.into_owned()))
}

/// Rune mounts the virtual row before centring the exact part or card inside it.
pub(crate) fn message_search_target(
    s: &State,
    index: usize,
    entry: i64,
    card: Option<usize>,
) -> String {
    // What is in a job between Bots is behind its line.
    if let Some(line) = exchange_job(&s.messages[index])
        .and_then(|job| s.messages.iter().position(|m| exchange_job(m) == Some(job)))
    {
        return s.message_key_at(line).into_owned();
    }
    let message = &s.messages[index];
    // What another Bot brought back is not shown: its Bot's words on it are, or the line that
    // says whom it asked.
    if message["reported"] == true {
        let said = |m: &Value| {
            m["role"] == "assistant" && m["task_id"] == message["task_id"] && !process_only(m)
        };
        let near = s.messages.iter().position(said).or_else(|| {
            s.messages[..index]
                .iter()
                .rposition(|m| m["origin"] == "asked")
        });
        return s.message_key_at(near.unwrap_or(index)).into_owned();
    }
    let row = s.message_key_at(index);
    let parts = message.list("parts");
    if card.is_none() && reply_part(message, entry).is_none() {
        return row.into_owned();
    }
    let mut key = format!("{row}/{MESSAGE_LINE}/{MESSAGE_BUBBLE}");
    if let Some((_, part)) =
        reply_parts(&row, parts).find(|(part, _)| part["id"].as_i64() == Some(entry))
    {
        key.push('/');
        key.push_str(&part);
    }
    if let Some(ordinal) = card {
        key.push_str(&format!("/reply-card-{ordinal}"));
    }
    key
}

pub(crate) fn open_narration_for_entry(s: &mut State, index: usize, entry: i64) {
    let Some(message) = s.messages.get(index) else {
        return;
    };
    let parts = message.list("parts");
    if let Some((part_index, _)) = reply_part(message, entry)
        && part_index + 1 < parts.len()
    {
        let row = s.message_key_at(index);
        s.edits.entry(format!("narration-open-{row}")).or_default();
    }
}

fn is_short_narration(src: &str) -> bool {
    let trimmed = src.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 160
        || trimmed.lines().count() > 2
        || super::markdown::has_reply_card(src, false)
        || src.contains("```")
        || src.contains("~~~")
        || src.contains("$$")
        || src.contains("\\[")
    {
        return false;
    }
    !trimmed.lines().any(|raw| {
        let line = raw.trim_start();
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let numbered = digits > 0 && line[digits..].starts_with(". ");
        line.starts_with('#')
            || line.starts_with("- ")
            || line.starts_with("* ")
            || line.starts_with("+ ")
            || line.starts_with("> ")
            || line.starts_with('|')
            || numbered
    })
}

/// The face a message a jump landed on wears instead of `fill`: the card itself is tinted, so
/// the mark has the card's own edge.
fn landed(fill: Color, k: &Kit) -> Color {
    crate::theme::mix_oklab(fill, k.c.bg_accent, 0.16)
}

/// Whether a search or a jump landed on this message as a whole, not on one part of a reply.
fn is_landed(s: &State, m: &Value) -> bool {
    s.search.highlight.is_some_and(|(id, _)| {
        s.search.highlight_card.is_none()
            && reply_part(m, id).is_none()
            && crate::presentation::has_entry(m, id)
    })
}

fn highlight_search_match(node: El, k: &Kit) -> El {
    let node = if node.vis.radii() == [0.0; 4] {
        node.radius(crate::theme::radius::MD)
    } else {
        node
    };
    node.fill(k.c.bg_accent.alpha(0.16))
}

pub(super) struct TimelineIndex {
    previous_reports: std::collections::HashMap<usize, usize>,
    task_host: std::collections::HashMap<String, (usize, bool)>,
    task_changes: std::collections::HashMap<String, usize>,
    task_changes_host: std::collections::HashMap<String, usize>,
    pub(super) visible_rows: Vec<usize>,
    pub(super) visible_hash: u64,
    visible_set: std::collections::HashSet<usize>,
    pub(super) pull_rows: Vec<usize>,
    decision_rows: Vec<usize>,
    task_authors: std::collections::HashMap<String, Vec<usize>>,
    reactions_by_entry: std::collections::HashMap<i64, Vec<usize>>,
    last_user: Option<usize>,
    /// Rows a Bot went on from in the same turn: more of its words, a question or an approval.
    followed: std::collections::HashSet<usize>,
    turn_breaks: Vec<(bool, Option<usize>)>,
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
    thinking_hash: u64,
    fingerprint: Option<(u64, u64)>,
    shape: u64,
}

fn thinking_tasks_hash(s: &State) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    s.thinking.len().hash(&mut hash);
    for (task, ..) in &s.thinking {
        task.hash(&mut hash);
    }
    hash.finish()
}

impl TimelineIndexKey {
    fn same_list(&self, s: &State) -> bool {
        self.session == s.backend_session
            && self.fingerprint.is_some() == s.chat_ui_fingerprint.is_some()
            && self.message_keys_revision == s.message_keys_revision
            && self.messages_len == s.messages.len()
            && self.reactions_len == s.reactions.len()
            && self.unread_divider_after == s.unread_divider_after
            && self.thinking_hash == thinking_tasks_hash(s)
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
            stamp(message).is_some().hash(&mut hash);
            message["exchange"]["job"].as_str().hash(&mut hash);
            (message["reported"] == true).hash(&mut hash);
            match role {
                Some("assistant" | "plan") => {
                    if let Some(id) = message["routine_id"].as_str() {
                        id.hash(&mut hash);
                        message["task_status"].as_str().hash(&mut hash);
                        message["thread"].as_str().hash(&mut hash);
                    }
                    message["task_id"].as_str().hash(&mut hash);
                    message["speaker"].as_str().hash(&mut hash);
                    (message["notice"] == true).hash(&mut hash);
                    process_only(message).hash(&mut hash);
                    (message["streaming"] == true).hash(&mut hash);
                    (message["activity"].is_object() || message["steps"].is_array())
                        .hash(&mut hash);
                    assistant_has_work_evidence(message).hash(&mut hash);
                }
                Some("changes") => {
                    message["task_id"].as_str().hash(&mut hash);
                    super::changes::has_results(message).hash(&mut hash);
                }
                Some("user") => message["author"].hash(&mut hash),
                Some("file" | "question" | "approval") => {
                    message["task_id"].as_str().hash(&mut hash);
                }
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
            thinking_hash: thinking_tasks_hash(s),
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

fn task_of_message(m: &Value) -> Option<&str> {
    m.str_nonempty("task_id")
        .or_else(|| m["action"].str_nonempty("task_id"))
}

impl TimelineIndex {
    pub(super) fn try_cached(s: &State) -> Option<std::sync::Arc<Self>> {
        TIMELINE_INDEX_CACHE.with(|cache| {
            let slot = cache.borrow();
            let (key, index) = slot.as_ref()?;
            (key.same_list(s)
                && index.selected_bot == selected_bot_index(s)
                && ((key.fingerprint.is_some() && key.fingerprint == s.chat_ui_fingerprint)
                    || TimelineIndexKey::shape(s) == key.shape))
                .then(|| std::sync::Arc::clone(index))
        })
    }

    pub(super) fn has_user_message(&self) -> bool {
        self.last_user.is_some()
    }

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
        let mut task_changes_host = std::collections::HashMap::<String, usize>::new();
        let mut task_fallback_assistant = std::collections::HashMap::<String, (usize, bool)>::new();
        let mut task_has_visible_reply = std::collections::HashSet::<String>::new();
        let mut task_live: std::collections::HashSet<String> =
            s.thinking.iter().map(|(task, ..)| task.clone()).collect();
        let mut pull_rows = Vec::new();
        let mut decision_rows = Vec::new();
        let mut task_authors = std::collections::HashMap::<String, Vec<usize>>::new();
        let mut last_user = None;
        for (i, m) in s.messages.iter().enumerate() {
            let role = m["role"].as_str().unwrap_or("");
            if s.chat_ui_fingerprint.is_some() {
                if matches!(role, "approval" | "question") {
                    decision_rows.push(i);
                }
                if m["result"]["pulls"].is_array() {
                    pull_rows.push(i);
                }
                if let Some(task) = authored_task(m) {
                    task_authors.entry(task.to_owned()).or_default().push(i);
                }
            }
            if role == "user" {
                last_user = Some(i);
            }
            if let Some(task) = m.str_nonempty("task_id") {
                if m["streaming"] == true {
                    task_live.insert(task.to_owned());
                }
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
                }
                if role == "assistant" && m["notice"] != true {
                    if !process_only(m) {
                        task_has_visible_reply.insert(task.to_owned());
                        task_changes_host.insert(task.to_owned(), i);
                    } else if m["streaming"] != true {
                        let rich = assistant_has_work_evidence(m);
                        task_fallback_assistant
                            .entry(task.to_owned())
                            .and_modify(|(best_idx, best_rich)| {
                                if rich >= *best_rich {
                                    *best_idx = i;
                                    *best_rich = rich;
                                }
                            })
                            .or_insert((i, rich));
                    }
                } else if matches!(role, "file" | "question" | "approval") {
                    task_has_visible_reply.insert(task.to_owned());
                } else if role == "changes" {
                    task_changes.entry(task.to_owned()).or_insert(i);
                }
            }
        }
        // Promote finished tool-only / file-edit-only turns without prose so they never vanish.
        let mut promoted_rows = std::collections::HashSet::new();
        for (task, &(idx, rich)) in &task_fallback_assistant {
            if task_live.contains(task) || task_has_visible_reply.contains(task) {
                continue;
            }
            let has_changes = task_changes
                .get(task)
                .and_then(|&ci| s.messages.get(ci))
                .is_some_and(super::changes::has_results);
            if rich || has_changes {
                promoted_rows.insert(idx);
                if has_changes {
                    task_changes_host.entry(task.clone()).or_insert(idx);
                }
            }
        }
        for (task, &ci) in &task_changes {
            if task_live.contains(task)
                || task_has_visible_reply.contains(task)
                || task_changes_host.contains_key(task)
            {
                continue;
            }
            if s.messages.get(ci).is_some_and(super::changes::has_results) {
                promoted_rows.insert(ci);
                task_changes_host.insert(task.clone(), ci);
            }
        }
        let mut visible_rows = Vec::with_capacity(s.messages.len());
        let mut visible_set = std::collections::HashSet::with_capacity(s.messages.len());
        let mut jobs = std::collections::HashSet::new();
        for (i, m) in s.messages.iter().enumerate() {
            // A job from another Bot is one line here, whatever it took: the first row loaded.
            // What it asks the owner stays.
            let shown = match exchange_job(m) {
                Some(job) => jobs.insert(job),
                None => m["reported"] != true && (!process_only(m) || promoted_rows.contains(&i)),
            };
            if shown {
                visible_rows.push(i);
                visible_set.insert(i);
            }
        }
        let mut followed = std::collections::HashSet::new();
        let mut next_in_turn = std::collections::HashMap::<&str, &Value>::new();
        for &i in visible_rows.iter().rev() {
            let m = &s.messages[i];
            if !matches!(
                m["role"].as_str(),
                Some("assistant" | "file" | "question" | "approval")
            ) {
                continue;
            }
            let Some(task) = m
                .str_nonempty("task_id")
                .or_else(|| m["action"].str_nonempty("task_id"))
            else {
                continue;
            };
            // In a group another member may speak next: that is not this one going on.
            if next_in_turn
                .insert(task, m)
                .is_some_and(|next| next["action"].is_object() || next["speaker"] == m["speaker"])
            {
                followed.insert(i);
            }
        }
        let visible_hash = {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut hash = DefaultHasher::new();
            visible_rows.hash(&mut hash);
            hash.finish()
        };
        let mut reactions_by_entry: std::collections::HashMap<i64, Vec<usize>> =
            std::collections::HashMap::new();
        for (idx, mark) in s.reactions.iter().enumerate() {
            if let Some(entry) = mark["entry"].as_i64() {
                reactions_by_entry.entry(entry).or_default().push(idx);
            }
        }
        let selected_bot = selected_bot_index(s);
        let unread_divider_row = unread_divider_row_in(s, &visible_rows);
        let mut turn_breaks = Vec::with_capacity(visible_rows.len());
        let mut last_non_system: Option<usize> = None;
        let mut last_stamped_vis: Option<usize> = None;
        for (vis_idx, &row_idx) in visible_rows.iter().enumerate() {
            let m = &s.messages[row_idx];
            let role = m["role"].as_str().unwrap_or("");
            let job = exchange_job(m);
            let starts_turn = role == "user"
                || job.is_some()
                || (role != "system"
                    && last_non_system.is_none_or(|prev| {
                        task_of_message(&s.messages[prev]) != task_of_message(m)
                    }));
            turn_breaks.push((starts_turn, last_stamped_vis));
            if role != "system" || job.is_some() {
                last_non_system = Some(row_idx);
                if stamp(m).is_some() {
                    last_stamped_vis = Some(vis_idx);
                }
            }
        }
        Self {
            previous_reports: super::report::previous(
                &s.messages,
                &visible_rows,
                &task_changes_host,
            ),
            task_host,
            task_changes,
            task_changes_host,
            visible_rows,
            visible_hash,
            visible_set,
            pull_rows,
            decision_rows,
            task_authors,
            reactions_by_entry,
            last_user,
            followed,
            turn_breaks,
            selected_bot,
            unread_divider_row,
        }
    }

    /// Whether row `i` is a Bot's word on the way ("Let me look at that first"), not its answer.
    /// It is read once and wears no row of keys; its menu has them all.
    fn on_the_way(&self, s: &State, i: usize) -> bool {
        let m = &s.messages[i];
        if !matches!(m["role"].as_str(), Some("assistant" | "file")) || m["notice"] == true {
            return false;
        }
        if self.followed.contains(&i) {
            let parts = m.list("parts");
            let short = |m: &Value| is_short_narration(m["text"].as_str().unwrap_or_default());
            return m["role"] == "file"
                || m.list("attachments").is_empty()
                    && if parts.is_empty() {
                        short(m)
                    } else {
                        parts.iter().all(short)
                    };
        }
        m["streaming"] == true
            || m.str_nonempty("task_id")
                .is_some_and(|task| s.thinking.iter().any(|(live, ..)| live == task))
    }

    /// The row that ends the newest turn: its last visible reply, or its message when it has none
    /// (stopped before it started).
    fn last_shown(&self, s: &State, task: &str) -> Option<usize> {
        self.visible_rows
            .iter()
            .rev()
            .copied()
            .find(|&i| {
                let m = &s.messages[i];
                m["role"] == "assistant" && m["task_id"] == task
            })
            .or(self.last_user)
    }

    // Only positions belong in the timeline. Permission, expiry and status can change
    // without changing the shape of the conversation.
    pub(super) fn decisions(s: &State) -> impl DoubleEndedIterator<Item = (usize, &Value)> {
        let index = s.chat_ui_fingerprint.map(|_| Self::cached(s));
        let len = index
            .as_ref()
            .map_or(s.messages.len(), |t| t.decision_rows.len());
        (0..len).filter_map(move |i| {
            let row = index.as_ref().map_or(i, |t| t.decision_rows[i]);
            let message = &s.messages[row];
            matches!(message["role"].as_str(), Some("approval" | "question"))
                .then(|| (row, &message["action"]))
        })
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
        let task = task.as_nonempty_str()?;
        let (idx, _) = *self.task_host.get(task)?;
        s.messages.get(idx)
    }

    pub(super) fn changes<'a>(&self, s: &'a State, task: &Value) -> Option<&'a Value> {
        let task = task.as_nonempty_str()?;
        let idx = *self.task_changes.get(task)?;
        s.messages.get(idx)
    }

    fn changes_for_row<'a>(&self, s: &'a State, i: usize, m: &'a Value) -> Option<&'a Value> {
        if m["role"] == "changes" {
            return Some(m);
        }
        let task = m.str_nonempty("task_id")?;
        if self.task_changes_host.get(task).copied() != Some(i) {
            return None;
        }
        let idx = *self.task_changes.get(task)?;
        s.messages.get(idx)
    }

    pub(super) fn is_visible(&self, i: usize) -> bool {
        self.visible_set.contains(&i)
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

/// Engine parts are separate Markdown documents; an unclosed fence in one cannot
/// swallow the next. Only the assistant's output is interpreted.
fn message_text(message: &Value) -> String {
    let text = message["text"].as_str().unwrap_or_default();
    if message["role"] != "assistant" {
        return text.to_owned();
    }
    if text.contains(super::widget::REPLY_CARD)
        && let Some(parts) = message["parts"].as_array().filter(|v| !v.is_empty())
    {
        return parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .map(genmubot_widget::reply::readable)
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    genmubot_widget::reply::readable(text).into_owned()
}

#[cfg(test)]
pub(super) fn message_row(s: &State, i: usize, k: &Kit, settings_width: f32) -> El {
    message_row_indexed(s, i, k, settings_width, None)
}

/// The job another Bot handed this one that `m` belongs to, unless `m` waits for the owner or is
/// what the owner said (the answer to a question goes on with the job).
fn exchange_job(m: &Value) -> Option<&str> {
    if matches!(m["role"].as_str(), Some("approval" | "question" | "user"))
        || m["execution_permission"] == true
        || m["ssh_deployment_setup"] == true
    {
        return None;
    }
    m["exchange"]["job"].as_str()
}

/// The rows of the job whose line is drawn for `m`.
fn exchange_rows<'a>(s: &'a State, job: &'a str) -> impl Iterator<Item = &'a Value> {
    s.messages
        .iter()
        .filter(move |m| m["exchange"]["job"] == job)
}

fn assistant_has_work_evidence(m: &Value) -> bool {
    !m.list("run_steps").is_empty()
        || !m.list("steps").is_empty()
        || m["activity"]["finished"] == true
}

// A run can publish activity before its first word or finish with only a tool result.
fn process_only(m: &Value) -> bool {
    matches!(m["role"].as_str(), Some("plan" | "changes"))
        || m["role"] == "assistant"
            && m["text"].as_str().is_none_or(|v| v.trim().is_empty())
            && m.list("parts")
                .iter()
                .all(|part| part["text"].as_str().is_none_or(|v| v.trim().is_empty()))
            && m.list("attachments").is_empty()
            && m["reply"].is_null()
            && m["failed"] != true
            && m["end_note"].is_null()
            && m["memory_receipt"].is_null()
}

fn finished_work_note(m: &Value, k: &Kit) -> Option<El> {
    let task = m.str_nonempty("task_id").unwrap_or_default().to_owned();
    let steps = m.list("run_steps");
    let summary = if !steps.is_empty() {
        super::run_steps::count(steps, true)
    } else {
        tr("已完成")
    };
    let open_task = task.clone();
    Some(
        row()
            .key(format!("bubble-completed-{task}"))
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(
                text(summary)
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_muted),
            )
            .child(
                crate::theme::Button::new(tr("任务过程"))
                    .variant(rune_kit::ButtonVariant::Ghost)
                    .compact()
                    .on_press(move |s: &mut State| {
                        super::chat_side::open_turn_activity(s, &open_task);
                    })
                    .build_keeps_typing(k)
                    .key(format!("bubble-activity-{task}")),
            ),
    )
}

pub(super) fn message_row_indexed(
    s: &State,
    i: usize,
    k: &Kit,
    settings_width: f32,
    index: Option<&TimelineIndex>,
) -> El {
    let owned_index;
    let idx = match index {
        Some(idx) => idx,
        None => {
            owned_index = TimelineIndex::cached(s);
            owned_index.as_ref()
        }
    };
    let m = &s.messages[i];
    let role = m["role"].as_str().unwrap_or("");
    if !idx.is_visible(i) {
        return col();
    }
    let job = exchange_job(m);
    let promoted_process = process_only(m);
    let on_the_way = idx.on_the_way(s, i);
    // What one turn says stands closer together than two turns do.
    let below = if on_the_way && idx.followed.contains(&i) {
        8.0
    } else {
        16.0
    };
    let mut entry = col().w_full().min_w(0.0).pb(below).gap(8.0);
    let search_hit = s.search.highlight.map(|(id, _)| id);
    let highlight_card = s.search.highlight_card.filter(|_| search_hit.is_some());
    let matched_part = search_hit.and_then(|id| reply_part(m, id).map(|(index, _)| index));
    let highlighted_part = matched_part.filter(|_| highlight_card.is_none());
    let hit = match job {
        Some(job) => search_hit.is_some_and(|id| {
            exchange_rows(s, job)
                .any(|m| exchange_job(m).is_some() && crate::presentation::has_entry(m, id))
        }),
        None => is_landed(s, m),
    };
    let timestamp = cached_timestamp(m);
    let is_first_visible = idx.visible_rows.first().copied() == Some(i);
    let at = idx.visible_rows.partition_point(|&row| row < i);
    // A turn starts with the owner's message, or with what a Bot says unasked.
    let (starts_turn, mut prev_stamped_vis) = idx
        .turn_breaks
        .get(at)
        .copied()
        .unwrap_or((role == "user" || job.is_some() || role != "system", None));
    // Over a turn, never inside one: the date on the first of each day, the time alone after an
    // hour's silence.
    let when = timestamp.as_ref().filter(|_| starts_turn).and_then(|ts| {
        let (date, hhmm) = (ts.date?, ts.hhmm.as_deref()?);
        let mut stamped = None;
        while let Some(v) = prev_stamped_vis {
            let candidate = cached_timestamp(&s.messages[idx.visible_rows[v]]);
            if candidate.as_ref().is_some_and(|c| c.date.is_some()) {
                stamped = candidate;
                break;
            }
            prev_stamped_vis = idx.turn_breaks.get(v).and_then(|b| b.1);
        }
        if Some(date) != stamped.as_ref().and_then(|ts| ts.date) {
            let day = super::written_day(date, &s.language, true);
            return Some(format!("{day} {hhmm}"));
        }
        (ts.minutes? - stamped.as_ref()?.minutes? >= 60).then(|| hhmm.to_owned())
    });
    if !is_first_visible && starts_turn {
        // Turns stand further apart than what is said in one.
        entry = entry.pt(8.0);
    }
    if let Some(when) = when {
        entry = entry.child(
            text(when)
                .key("message-day")
                .font(crate::theme::tnum(font(k, 12.0, 400.0)).lh(line(k, 18.0)))
                .color(k.c.text_muted)
                .self_center()
                .mr(off_centre(s)),
        );
    } else if is_first_visible {
        // Room for the hover tools over the first visible bubble, where the date line would be.
        entry = entry.pt(26.0);
    }
    if idx.unread_divider_row == Some(i) {
        entry = entry.child(unread_divider(k));
    }
    if role == "system" || job.is_some() {
        // Under the replies, past the avatar column, like a finished task's list.
        let note = match job {
            Some(job) => super::bot_exchange::handed_line(s, m, exchange_rows(s, job), k),
            None if m["origin"] == "asked" => super::bot_exchange::asked_line(s, m, k),
            None => system_note(s, m, k),
        };
        return entry.child(if hit {
            highlight_search_match(note, k)
        } else {
            note
        });
    }
    if role == "approval" {
        return entry.child(action_card(s, m, k));
    }
    let user = role == "user";
    let body = m["text"].as_str().unwrap_or("");
    // The word a stopped reply ends on, its own or the note's that stands alone. It shares the
    // line of the key that takes the reply up again.
    let stopped_word = (m["stopped"] == true && m["failed"] != true && m["retryable"] == true)
        .then(|| {
            m["end_note"]
                .as_str()
                .or((m["notice"] == true).then_some(body))
        })
        .flatten()
        .filter(|word| !word.is_empty() && !word.contains('\n'));
    let stopped_line = stopped_word.is_some();
    let bot = idx.selected_bot.and_then(|j| s.bots.get(j));
    let bot_name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let speaker = bot.and_then(|room| super::room::speaker(s, room, m));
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
        && m["end_note"].is_null()
        && m["memory_receipt"].is_null()
        && m.list("attachments").is_empty()
        && emoji_only(body);
    // An owner message with only pictures shows them with no bubble.
    let bare = big
        || user
            && body.is_empty()
            && plain
            && m["attachments"].as_array().is_some_and(|files| {
                !files.is_empty() && files.iter().all(|f| shows_picture(s, f))
            });
    let mut content = message_bubble();
    // A Bot's reply keeps its actions in a row below its bubble; other messages float them.
    let bot_reply = matches!(role, "assistant" | "file" | "changes");
    let prose = bot_reply && !big;
    if prose {
        content = content.gap(8.0);
    }
    // A question is answered in its bubble: it takes a card's room, not a sentence's. Once
    // answered it is a sentence again.
    let (side, rise) = if role == "question" && question_is_card(&m["action"]) {
        (16.0, 14.0)
    } else {
        (10.0, 6.0)
    };
    if !bare {
        let face = if user {
            owner_fill(k)
        } else {
            crate::theme::raised_fill(k)
        };
        let face = if hit { landed(face, k) } else { face };
        content = crate::theme::raised_on(k, content.px(side).py(rise), face);
    } else if hit {
        content = highlight_search_match(content, k);
    }
    let speaks = bot_reply || role == "question";
    // Keep actual replies above the message. Dropped items sit together below it.
    let reference = m
        .get("reply")
        .filter(|raw| raw.is_object())
        .and_then(|raw| MessageReply::from_value(raw).ok());
    if let Some(quote) = reference.as_ref().filter(|quote| quote.card.is_none()) {
        content = content.child(message_quote(s, quote, bot_name, false, k));
    }
    let cat_actions =
        !user && role == "assistant" && speaker.or(bot).is_some_and(|b| b["special"] == "cat");
    let comparison = idx
        .previous_reports
        .get(&i)
        .filter(|_| !hit && highlighted_part.is_none() && !big)
        .and_then(|&before| super::report::chat(s, k, &s.messages[before], m));
    let mut summary = false;
    if let Some((header, compact)) = comparison {
        content = content.child(header);
        summary = compact;
    }
    if summary {
        // The comparison replaces only the prose. Keep files, receipts and actions below.
        content = content.w(332.0).max_w_full().shrink();
    } else if user {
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
        let row = s.message_key_at(i);
        let all_parts: Vec<(&Value, String)> = reply_parts(&row, parts).collect();
        let reply_finished =
            m["streaming"] != true && !all_parts.iter().any(|(part, _)| part["streaming"] == true);
        let has_tools = !m.list("run_steps").is_empty();
        let flag = format!("narration-open-{row}");
        let open = s.edits.contains_key(&flag);
        // When a finished tool-using reply begins with short progress narration parts
        // (e.g. "Let me check that..."), fold them behind a quiet disclosure so the final answer
        // leads cleanly while keeping cards, tables, code blocks, and search matches visible.
        let fold_end = if reply_finished && has_tools && all_parts.len() >= 2 {
            let max_prefix = all_parts.len() - 1;
            let count = all_parts[..max_prefix]
                .iter()
                .enumerate()
                .take_while(|(idx, (part, _))| {
                    let src = part["text"].as_str().unwrap_or("");
                    (open || highlighted_part != Some(*idx)) && is_short_narration(src)
                })
                .count();
            if count > 0
                && !all_parts[count..]
                    .iter()
                    .all(|(part, _)| part["text"].as_str().unwrap_or("").trim().is_empty())
            {
                count
            } else {
                0
            }
        } else {
            0
        };
        let card_for_part = |index: usize, part: &Value| {
            highlight_card.filter(|_| match matched_part {
                Some(part_idx) => part_idx == index,
                None => search_hit.is_some_and(|id| {
                    part["id"].as_i64() == Some(id) || crate::presentation::has_entry(m, id)
                }),
            })
        };
        if fold_end > 0 {
            let label = format!("{} ({fold_end})", tr("任务过程"));
            content = content.child(
                super::quiet_disclosure(k, format!("narration-toggle-{row}"), label, open)
                    .self_start()
                    .ml(-6.0)
                    .on_press(move |s: &mut State| {
                        s.toggle_edit_flag(&flag);
                    }),
            );
            if open {
                for (index, (part, part_key)) in all_parts[..fold_end].iter().enumerate() {
                    let source = part["text"].as_str().unwrap_or("");
                    let mut words = super::markdown::reply_with_card(
                        s,
                        source,
                        false,
                        k,
                        m["speaker"].as_str(),
                        cat_actions,
                        Some((part_key, card_for_part(index, part))),
                    )
                    .key(part_key.clone());
                    if highlighted_part == Some(index) {
                        words = highlight_search_match(words, k);
                    }
                    content = content.child(words);
                }
            }
        }
        for (offset, (part, part_key)) in all_parts[fold_end..].iter().enumerate() {
            let index = fold_end + offset;
            let source = part["text"].as_str().unwrap_or("");
            let streaming = part["streaming"] == true;
            let mut words = super::markdown::reply_with_card(
                s,
                source,
                streaming,
                k,
                m["speaker"].as_str(),
                cat_actions,
                Some((part_key, card_for_part(index, part))),
            )
            .key(part_key.clone());
            if highlighted_part == Some(index) {
                words = highlight_search_match(words, k);
            }
            content = content.child(words);
        }
    } else if stopped_line && m["end_note"].is_null() {
        // Its word stands on the line of its keys, below.
    } else if role != "file" && !body.is_empty() {
        let handoff = (m["failed"] == true && m["end_note"].is_null())
            .then(|| super::notice::provider_handoff(s, speaker.or(bot), m, body))
            .flatten();
        let body = handoff.as_deref().unwrap_or(body);
        let single_card = highlight_card
            .filter(|_| search_hit.is_some_and(|id| crate::presentation::has_entry(m, id)));
        let row_key = s.message_key_at(i);
        let words = super::markdown::reply_with_card(
            s,
            body,
            m["streaming"] == true,
            k,
            m["speaker"].as_str(),
            cat_actions,
            Some((&row_key, single_card)),
        );
        // A run that stopped early says so behind a warning mark.
        content = content.child(reply_warning(
            k,
            words,
            m["failed"] == true && m["end_note"].is_null(),
        ));
    }
    if let Some(quote) = reference.as_ref().filter(|quote| quote.card.is_some()) {
        content = content.child(message_quote(s, quote, bot_name, false, k));
    }
    let sent_file = (role == "file").then_some(&m["file"]);
    for file in m.list("attachments").iter().chain(sent_file) {
        content = content.child(file_card(s, file, k, 320.0));
    }
    if let Some(note) = m["end_note"].as_str().filter(|_| !stopped_line) {
        let handoff = (m["failed"] == true)
            .then(|| super::notice::provider_handoff(s, speaker.or(bot), m, note))
            .flatten();
        let note = handoff.as_deref().unwrap_or(note);
        let mut words =
            super::markdown::reply(s, note, false, k, m["speaker"].as_str(), false, None);
        // What the engine itself said: in view for developers, one press away for everyone else.
        if let Some(detail) = m["end_detail"].as_str() {
            let task = m["task_id"].as_str().unwrap_or("");
            let flag = format!("error-details-open-{task}-{i}");
            let open = s.developer || s.edits.contains_key(&flag);
            let toggle = (!s.developer).then(|| {
                super::quiet_disclosure(
                    k,
                    format!("error-details-{task}-{i}"),
                    tr("查看错误详情"),
                    open,
                )
                .self_start()
                .ml(-6.0)
                .on_press(move |s: &mut State| {
                    s.toggle_edit_flag(&flag);
                })
            });
            let detail = open.then(|| {
                super::markdown::reply(s, detail, false, k, m["speaker"].as_str(), false, None)
            });
            words = col()
                .min_w(0.0)
                .gap(4.0)
                .child(words)
                .children(toggle)
                .children(detail);
        }
        content = content.child(reply_warning(k, words, m["failed"] == true));
    }
    if m["failed"] == true {
        let task = m["task_id"].as_str().unwrap_or("").to_owned();
        let retry = retryable(s, m).then(|| {
            // In a group it is a member's reply, not the owner's message, that is asked for again.
            let room = bot.is_some_and(|bot| bot["members"].is_array());
            let task_id = task.clone();
            let key = compact_off(
                format!("retry-{task}"),
                if m["end_continue"] == true && !room {
                    tr("继续")
                } else {
                    tr("重试")
                },
                k,
                !s.ready || s.busy,
                move |s| {
                    s.dispatch(if room {
                        Action::RetryRoomTurn(task_id.clone())
                    } else {
                        Action::Retry(task_id.clone())
                    })
                },
            );
            super::icon_key::keeps_typing(key, super::quota::PHONE)
        });
        let setup_models = if user {
            None
        } else {
            super::notice::recovery_button(s, k, &failure_words(m), speaker.or(bot), Some(m))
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
                    .w_full()
                    .children(retry)
                    .children(setup_models)
                    .children(ask_cat),
            );
        }
    }
    // A reply someone stopped: Continue sends its message again, as a resend of this turn.
    let mut resume = (m["failed"] != true && retryable(s, m)).then(|| {
        let task = m["task_id"].as_str().unwrap_or("").to_owned();
        super::icon_key::keeps_typing(
            compact_off(
                format!("retry-{task}"),
                tr("继续"),
                k,
                !s.ready || s.busy,
                move |s| s.dispatch(Action::Retry(task.clone())),
            ),
            super::quota::PHONE,
        )
    });
    if !stopped_line {
        content = content.children(resume.take().map(|key| key.self_start()));
    }
    // The newest turn can be taken back: its reply asked for again, its message edited.
    let latest = idx
        .last_user
        .map(|u| &s.messages[u])
        .filter(|user| user["task_id"] == m["task_id"])
        .and_then(|user| latest_turn_for(s, user));
    let ends_newest = latest.filter(|task| idx.last_shown(s, task) == Some(i));
    let mut answers = ends_newest.and_then(|task| answer_keys(s, task, k));
    let keyed = prose && (!on_the_way || ends_newest.is_some());
    let receipts = (role == "assistant" && m["notice"] != true)
        .then(|| memory_receipt_pills(m, i, speaker.or(bot), k))
        .flatten();
    let changes_strip = idx
        .changes_for_row(s, i, m)
        .and_then(|row| super::changes::bubble_strip(s, row, k));
    if promoted_process && role == "assistant" && changes_strip.is_none() {
        content = content.children(finished_work_note(m, k));
    }
    // What the turn left behind stands on one line, and wraps only where it runs out of room.
    // A stopped reply is that line alone: its word, the key that takes it up again, what it changed.
    let stopped = stopped_word.map(|word| {
        text(word)
            .key("stopped-word")
            .font(font(k, 13.0, 500.0))
            .color(k.c.text_weak)
            .mr(2.0)
    });
    if stopped.is_some() || receipts.is_some() || changes_strip.is_some() {
        content = content.child(
            row()
                .w_full()
                .min_w(0.0)
                .gaps(6.0, 6.0)
                .center_y()
                .flex_wrap()
                .children(stopped)
                .children(resume)
                .children(receipts)
                .children(changes_strip),
        );
    }
    let mut bubble = col().min_w(0.0).shrink().gap(4.0);
    // Keep room attribution outside the content. A single Bot is identified by the chat header.
    if let Some(name) = speaker_name {
        bubble = bubble.child(
            text(name)
                .key("message-speaker")
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_muted)
                .max_lines(1)
                .truncate(),
        );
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
                .then(|| message_text(message))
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
        // A narrow window is a finger's: the keys under a reply are the size of the header's.
        let (key_box, key_glyph) = if prose && super::island_dock::narrow(s) {
            (super::panels::KEY, 16.0)
        } else {
            (24.0, 13.0)
        };
        let tool_key = |key: String, label: &str, glyph: &'static rune::Icon, k: &Kit| {
            tool_key(key, label, glyph, key_glyph, k).size(key_box, key_box)
        };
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
            .children(answers.take_if(|_| keyed))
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
            // Keep an answer's actions visible below the words. A touch can reach them without
            // discovering a hover gesture, and they stay clear of text selection.
            if keyed {
                bubble = bubble.child(
                    controls
                        .key("reply-actions")
                        .self_start()
                        .max_w_full()
                        .flex_wrap()
                        .gap(2.0),
                );
            }
        } else {
            tools = Some(
                crate::theme::surface(controls.padding(2.0), s, k, 1000000 + (id % 1000000) as u32)
                    .key("message-tools")
                    .pin(user.then_some(6.0), Some(0.0), (!user).then_some(6.0), None)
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
                pill = super::icon_key::keeps_typing(pill, super::quota::PHONE)
                    .key(format!("reaction-remove-{id}-{index}"))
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
                        .color(k.c.icon_base)
                        .a11y_hidden(),
                );
            if writable {
                mark = super::icon_key::keeps_typing(mark, super::quota::PHONE)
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
    // No row of reply keys to stand in: nothing was said, or only an emoji.
    if let Some(answers) = answers {
        bubble = bubble.child(if user {
            answers.self_end()
        } else {
            answers.self_start()
        });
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
                    None => crate::art::owner_avatar(s, k, 32.0).key("message-owner-avatar"),
                }
                .mt(owner_drop(k)),
            );
        }
    } else {
        if s.avatars_bot && !speaks {
            let face = face_for(s, speaker.or(bot), i, 20.0, settings_width, k);
            line = line.child(face.mt(if speaker_name.is_some() { 1.0 } else { -6.0 }));
        }
        // The owner's avatar column stays clear, so a long reply ends where the owner's does.
        line = line.pr(owner_gutter(s)).child(bubble.max_w(REPLY_WIDTH));
    }
    // The text paces its own reveal. Reserve the full line immediately so the
    // growing row never clips the bottom half of a new line or a code block.
    entry.child(line)
}

pub(super) fn optimistic_user_row(s: &State, m: &Value, k: &Kit, first_visible: bool) -> El {
    let body = m["text"].as_str().unwrap_or("");
    let bot = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == s.selected.as_deref());
    let bot_name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let sent_chips = super::conversation::mentions::sent_chips(s, &m["mentions"], k);
    let plain = m["reply"].is_null() && m["mode"] != "plan" && sent_chips.is_none();
    let big = plain && m.list("attachments").is_empty() && emoji_only(body);
    let bare = big
        || (body.is_empty()
            && plain
            && m["attachments"].as_array().is_some_and(|files| {
                !files.is_empty() && files.iter().all(|f| shows_picture(s, f))
            }));
    let mut content = message_bubble();
    if !bare {
        content = crate::theme::raised_on(k, content.px(10.0).py(6.0), owner_fill(k));
    }
    let reference = m
        .get("reply")
        .filter(|raw| raw.is_object())
        .and_then(|raw| MessageReply::from_value(raw).ok());
    if let Some(quote) = reference.as_ref().filter(|quote| quote.card.is_none()) {
        content = content.child(message_quote(s, quote, bot_name, false, k));
    }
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
    if big {
        content = content.child(large(body, k));
    } else if !body.is_empty() {
        content = content.child(super::markdown::said(s, body, k));
    }
    if let Some(quote) = reference.as_ref().filter(|quote| quote.card.is_some()) {
        content = content.child(message_quote(s, quote, bot_name, false, k));
    }
    for file in m.list("attachments") {
        content = content.child(file_card(s, file, k, 320.0));
    }
    let bubble = col().min_w(0.0).shrink().gap(4.0).child(content).child(
        text(tr("发送中…"))
            .key("pending-send-status")
            .role("status")
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .self_end(),
    );
    let mut line = row()
        .key(MESSAGE_LINE)
        .w_full()
        .gap(8.0)
        .min_w(0.0)
        .justify_end()
        .child(
            row()
                .w_frac(0.78)
                .max_w(560.0)
                .min_w(0.0)
                .justify_end()
                .child(bubble),
        );
    if s.avatars_owner {
        line = line.child(
            crate::art::owner_avatar(s, k, 32.0)
                .key("message-owner-avatar")
                .mt(owner_drop(k)),
        );
    }
    let mut entry = col().w_full().min_w(0.0).pb(16.0).gap(8.0);
    // As the row it becomes once it is sent.
    entry = entry.pt(if first_visible { 26.0 } else { 8.0 });
    entry.child(line)
}

fn memory_receipt_pills(m: &Value, index: usize, bot: Option<&Value>, k: &Kit) -> Option<El> {
    let receipt = m.get("memory_receipt").filter(|v| v.is_object())?;
    // Use the same resolved speaker as the message header. A room is never a file owner.
    let bot = bot.filter(|bot| super::bot_details::can_manage_chat(bot))?;
    let memory_updated = receipt["memory_updated"] == true;
    let shared_updated = receipt["shared_updated"] == true;
    let skills: Vec<&str> = receipt
        .list("skills")
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|name| crate::presentation::valid_receipt_skill(name))
        .take(3)
        .collect();
    if !memory_updated && !shared_updated && skills.is_empty() {
        return None;
    }
    let bot_accessible = bot["id"]
        .as_str()
        .filter(|id| crate::presentation::valid_receipt_skill(id) && bot["special"].is_null());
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
                Some(&icons::BOOKMARK),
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
                Some(&icons::BOOKMARK),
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
                    Some(&icons::ZAP),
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
            // Shares its line with the turn's changes, and still wraps inside the bubble.
            .max_w_full()
            .min_w(0.0)
            .gap(6.0)
            .flex_wrap()
            .center_y()
            .children(pills),
    )
}

fn reply_warning(k: &Kit, words: El, failed: bool) -> El {
    if !failed {
        return words;
    }
    // Beside a key in a wrapping row, long words take the line's width and wrap inside it.
    row()
        .gap(6.0)
        .min_w(0.0)
        .max_w_full()
        .center_y()
        .child(
            el().h(line(k, 14.0 * 1.6)).center().child(
                rune::icon(&icons::TRIANGLE_ALERT, 16.0)
                    .color(k.c.warning.fg)
                    .a11y_hidden(),
            ),
        )
        .child(words.shrink())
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

/// The row of the owner's message a running turn answers. The view follows the newest words
/// until that row reaches the top, then stops, so the start of a long answer stays in view.
pub(super) fn asked_row(s: &State) -> Option<String> {
    if s.thinking.is_empty() {
        return None;
    }
    let (i, asked) = s
        .messages
        .iter()
        .enumerate()
        .rev()
        .find(|(_, m)| m["role"] == "user")?;
    let task = asked.str_nonempty("task_id")?;
    let live = s.thinking.iter().any(|(live, ..)| live == task);
    live.then(|| s.message_key_at(i).into_owned())
}

/// What stands in the middle of the chat stands over the composer, which leaves the avatar's
/// column out unless it is narrow.
pub(super) fn off_centre(s: &State) -> f32 {
    if super::island_dock::narrow(s) {
        0.0
    } else {
        owner_gutter(s)
    }
}

/// The owner's bubble: the Bot's, with a breath of the theme in it, so what was asked is found
/// again when reading back.
fn owner_fill(k: &Kit) -> Color {
    crate::theme::accent_wash(k, crate::theme::raised_fill(k))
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
        return super::icon_key::keeps_typing(el(), super::quota::PHONE)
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
    // A long name gives way to the bubble's width in the middle, so its kind still shows.
    let mut caption = row().shrink().min_w(0.0).gap(8.0).center_y().child(
        text(&name)
            .font(font(k, 14.0, 500.0))
            .color(if preview {
                k.c.text_accent
            } else {
                k.c.text_base
            })
            .truncate_middle()
            .shrink(),
    );
    if let Some(bytes) = file["size_bytes"].as_u64() {
        caption = caption.child(
            text(super::composer_attachments::file_size(bytes))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1),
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
                .child(rune::icon(super::markdown::file_mark(&name), 16.0).color(k.c.icon_base))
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
        .child(icon_button_off(
            format!("file-download-{id}"),
            format!("{} {name}", tr("下载")),
            &icons::DOWNLOAD,
            28.0,
            k,
            !can_download,
            move |s| {
                s.dispatch(Action::Download(crate::model::DownloadTarget::File {
                    bot: bot.clone(),
                    id: id.clone(),
                    name: name.clone(),
                }))
            },
        ))
}

/// A key of the bar over a message: its glyph alone, a round tint under the pointer. It records
/// where it is, so the menu it opens hangs from it.
fn tool_key(key: String, label: &str, glyph: &'static rune::Icon, px: f32, k: &Kit) -> El {
    let anchor = key.clone();
    let translated = tr(label);
    super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key(key)
        .role("button")
        .label(translated.clone())
        .help(translated)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .center()
        .radius(crate::theme::radius::PILL)
        .hover_group()
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .child(
            rune::icon(icons::for_button(glyph, true), px)
                .color(k.c.icon_base)
                .group_color(k.c.text_accent),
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

/// Whether this person may ask for the turn of `m` again: it ended in a way that allows it, and
/// nobody else sent its message. Sent again by anyone but its sender, it would be one more message.
pub(super) fn retryable(s: &State, m: &Value) -> bool {
    m["retryable"] == true
        && m["task_id"]
            .as_str()
            .is_none_or(|task| !TimelineIndex::has_other_author(s, task))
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
        || super::conversation::archived(s)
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

/// "‹ 1/2 ›" under the newest turn `task`, finished or not, once its message has been answered more
/// than once: shows the other answers, and the Bot goes on from the one shown.
fn answer_keys(s: &State, task: &str, k: &Kit) -> Option<El> {
    let asked = s
        .messages
        .iter()
        .rev()
        .find(|m| m["role"] == "user" && m["task_id"] == task)?;
    let answers = asked["answers"].as_array()?;
    let shown = answers.iter().position(|answer| answer == task)?;
    if answers.len() < 2 {
        return None;
    }
    // As large as the reply's other keys.
    let (key_box, key_glyph) = if super::island_dock::narrow(s) {
        (super::panels::KEY, 16.0)
    } else {
        (24.0, 13.0)
    };
    let key = |name: &str, label: &str, glyph: &'static rune::Icon, to: Option<&Value>| {
        let show = to
            .and_then(Value::as_str)
            .filter(|_| s.ready && !s.busy)
            .map(|answer| (task.to_owned(), answer.to_owned()));
        let key = tool_key(format!("message-answer-{name}"), label, glyph, key_glyph, k)
            .size(key_box, key_box);
        match show {
            Some((task, answer)) => key.on_press(move |s: &mut State| {
                if let Some(scope) = s.composition_scope().filter(|_| s.ready && !s.busy) {
                    s.dispatch(Action::ShowAnswer(crate::composition::ShowAnswer {
                        scope,
                        task: task.clone(),
                        answer: answer.clone(),
                    }));
                }
            }),
            None => key.disabled(true).opacity(0.35),
        }
    };
    let before = shown.checked_sub(1).and_then(|i| answers.get(i));
    Some(
        row()
            .key("message-answers")
            .center_y()
            .child(key("previous", "上一个回答", &icons::CHEVRON_LEFT, before))
            .child(
                text(format!("{}/{}", shown + 1, answers.len()))
                    .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                    .color(k.c.text_muted),
            )
            .child(key(
                "next",
                "下一个回答",
                &icons::CHEVRON_RIGHT,
                answers.get(shown + 1),
            )),
    )
}

/// First visible message strictly after `s.unread_divider_after`, provided an earlier message exists.
fn unread_divider_row_in(s: &State, visible_rows: &[usize]) -> Option<usize> {
    let after = s.unread_divider_after?;
    let mut seen_earlier = false;
    for &i in visible_rows {
        let m = &s.messages[i];
        if let Some(id) = crate::model::message_entry_id(m)
            && id > after
        {
            return seen_earlier.then_some(i);
        }
        seen_earlier = true;
    }
    None
}

#[cfg(test)]
fn unread_divider_row(s: &State) -> Option<usize> {
    let idx = TimelineIndex::cached(s);
    unread_divider_row_in(s, &idx.visible_rows)
}

fn unread_divider(k: &Kit) -> El {
    let line_color = crate::theme::accent_line(k, k.c.bg_accent.alpha(0.35));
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
                .border(0.5, line_color)
                .child(
                    text(tr("以下为新消息"))
                        .font(font(k, 12.0, 500.0).lh(line(k, 16.0)))
                        .color(k.c.text_accent),
                ),
        )
        .child(el().h(1.0).grow(1.0).fill(line_color).a11y_hidden())
}

fn edit_turn(s: &mut State, task: &str) {
    let typing = super::conversation::typing(s, super::quota::PHONE);
    s.begin_edit_turn(task);
    if s.editing_current_turn() {
        s.composer.focused |= typing || !super::quota::PHONE;
    }
}

fn deletable(message: &Value) -> Option<(&str, Option<&str>)> {
    let status = message["task_status"].as_str();
    let task = message.str_nonempty("task_id")?;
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
    let mut emojis = row().key("message-reactions").gap(4.0).py(2.0).center_y();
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
            .focus_halo(k, crate::theme::radius::MD)
            .size(28.0, 24.0)
            .radius(crate::theme::radius::MD)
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
    emojis = emojis.child(icon_button_off(
        "message-reaction-more",
        tr("更多表情"),
        &icons::PLUS,
        24.0,
        k,
        off,
        |s| {
            if let Some((menu, _)) = tools_target(s) {
                let target = super::emoji_picker::Target::Reaction {
                    scope: menu.scope.clone(),
                    entry: menu.entry,
                };
                super::emoji_picker::open(s, target, String::new());
            }
        },
    ));
    if menu.reactions_only {
        return Some(super::menu::Menu::new(148.0).raw(emojis, 128.0, 32.0));
    }
    let pointer_menu = s.menu_at.is_some();
    let mut list = super::menu::Menu::new(232.0);
    if pointer_menu {
        list = list
            .raw(emojis, 128.0, 32.0)
            .item("message-reply", tr("回复"), |s| {
                let Some((menu, message)) = tools_target(s) else {
                    return;
                };
                let entry = menu.entry;
                let user = message["role"] == "user";
                let text = message_text(message);
                let name = (!user).then(|| {
                    let selected = s
                        .bots
                        .iter()
                        .find(|b| b["id"].as_str() == s.selected.as_deref());
                    selected
                        .and_then(|room| super::room::speaker(s, room, message))
                        .and_then(|b| b["name"].as_str())
                        .or_else(|| message["from"].as_str())
                        .or_else(|| selected.and_then(|b| b["name"].as_str()))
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
                if let Some((menu, message)) = tools_target(s) {
                    let text = menu
                        .selected
                        .clone()
                        .unwrap_or_else(|| message_text(message));
                    if !text.is_empty() {
                        tx.copy(text);
                        s.mark_copied(&format!("message-copy-{}", menu.entry));
                    }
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
    }
    list = list
        .item("message-save", tr("存到资料空间"), |s| {
            let text = tools_target(s).map(|(_, message)| message_text(message));
            super::panels::close(s);
            if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                super::space::save(s, &genmubot_widget::reply::toneless(text.into()));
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
                tr(if bookmarked { "取消收藏" } else { "收藏" }),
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
    if reuse::source(s, message).is_some() {
        list = list
            .item("message-routine", tr("设为定时任务"), reuse::open)
            .icon(&super::panels::icons::CALENDAR_CLOCK)
            .disabled(off);
    }
    if let Some(task_id) = forkable_task(s, message, &menu.scope.conversation.bot) {
        let fork_off = off || s.handoff_in_flight.is_some();
        list = list
            .item("message-fork", tr("从这里新开对话"), move |s| {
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
                let body = tools_target(s)
                    .map(|(_, message)| message_text(message))
                    .filter(|text| !text.trim().is_empty());
                if let Some(words) = picked.or_else(|| body.as_deref().map(speech::words)) {
                    speech::read(&words);
                    super::panels::close(s);
                }
            })
            .icon(&icons::VOLUME)
        };
    }
    if deletable(message).is_some() {
        list = list
            .sep()
            .item("message-delete-open", tr("删除"), |s| {
                if let Some(menu) = &mut s.message_menu {
                    menu.confirm_delete = true;
                }
            })
            .icon(&icons::TRASH_2)
            .danger()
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
    super::confirm_dialog::Confirm::ask(
        k,
        (&tr(DELETE_TITLE), &tr(DELETE_DETAILS), &tr("删除")),
        ("message-tools-cancel", "message-delete-confirm"),
        (true, s.busy, !s.ready || deletable(message).is_none()),
    )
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
    message_quote_in(s, quote, bot_name, draft, None, k)
}

pub(in crate::view) fn message_quote_in(
    s: &State,
    quote: &MessageReply,
    bot_name: &str,
    draft: bool,
    conv: Option<crate::composition::Conversation>,
    k: &Kit,
) -> El {
    let first = single_quote(s, quote, bot_name, draft, conv.clone(), k);
    if quote.sources.is_empty() {
        return first;
    }
    let mut list = if draft { row().flex_wrap() } else { col() };
    list = list.w_full().min_w(0.0).gap(6.0).child(first);
    for (i, source) in quote.sources.iter().enumerate() {
        list = list.child(source_card::widget_card_in(
            s,
            quote,
            &source.card,
            draft,
            false,
            i + 1,
            conv.clone(),
            k,
        ));
    }
    list
}

fn single_quote(
    s: &State,
    quote: &MessageReply,
    bot_name: &str,
    draft: bool,
    conv: Option<crate::composition::Conversation>,
    k: &Kit,
) -> El {
    if let Some(card) = &quote.card {
        return source_card::widget_card_in(s, quote, card, draft, false, 0, conv, k);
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
                .fill(crate::theme::separator(k))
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
        line = line.child(icon_button_corner(
            "composer-cancel-reply",
            tr("取消回复"),
            &icons::X,
            // The size of the queue's keys over it, and on their line.
            if super::quota::PHONE { 28.0 } else { 24.0 },
            crate::theme::radius::XS,
            k,
            move |s| {
                if let Some(conv) = &conv {
                    s.remove_source_for(conv.clone(), 0);
                } else {
                    s.remove_source(0);
                }
            },
        ));
    }
    line
}

/// Whether a question still takes a card's room: it waits, or it shows a command.
fn question_is_card(action: &Value) -> bool {
    action["status"] == "pending"
        || action["request"]["body"]["questions"][0]["command"]
            .as_str()
            .is_some_and(|command| !command.trim().is_empty())
}

/// How a question that no longer waits ended.
fn question_ended(action: &Value) -> &'static str {
    match action["status"].as_str().unwrap_or("") {
        "answered" => "已回答",
        "denied" | "rejected" => "已拒绝",
        "cancelled" => "已取消",
        "failed" => "执行失败",
        "expired" => "已过期",
        _ => "正在读取…",
    }
}

/// A question the owner has dealt with, as the Bot's sentence it was. The answer stands right
/// under it as the owner's own message, so only another ending is named. A long one, or several,
/// keeps to its first line until pressed.
fn said_question(s: &State, action: &Value, k: &Kit) -> El {
    let id = action["id"].as_str().unwrap_or("");
    let questions = action["request"]["body"].list("questions");
    let words = |i: usize| questions[i]["question"].as_str().unwrap_or("").trim();
    let count = questions.len();
    let key = format!("asked-{id}");
    let open = s.edits.contains_key(&key);
    let face = asked_face(k);
    let prompt = |i: usize| {
        let name = format!("asked-{id}-{i}");
        super::rich_links::prompt(s, k, name.clone(), &name, words(i), face)
            .min_w(0.0)
            .shrink()
    };
    let quiet = |words: String| {
        text(words)
            .font(crate::theme::tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_muted)
            .max_lines(1)
    };
    let ended = if action["status"] != "answered" {
        Some(quiet(tr(question_ended(action))))
    } else {
        // Connecting is an answer without words of the owner's.
        questions[0]["connector"]
            .as_str()
            .filter(|id| approvals::is_connected(s, id))
            .map(|_| quiet(tr("已连接")))
    };
    let line_of = || row().min_w(0.0).gap(8.0);
    if count == 1 && is_short_narration(words(0)) {
        return line_of()
            .flex_wrap()
            .center_y()
            .child(prompt(0))
            .children(ended);
    }
    let toggle = key.clone();
    let press = move |fold: El| {
        super::conversation::goes_on_typing(s, fold)
            .key(key)
            .role("button")
            .expanded(open)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::SM)
            .hover(crate::theme::hover_fill(k))
            .radius(crate::theme::radius::SM)
            .on_press(move |s: &mut State| {
                s.toggle_edit_flag(&toggle);
            })
    };
    let turn = super::disclosure_chevron(k, open);
    if open {
        let fold = el().size(24.0, 24.0).center().child(turn);
        return line_of()
            .child(
                col()
                    .min_w(0.0)
                    .shrink()
                    .gap(8.0)
                    .children((0..count).map(prompt)),
            )
            .children(ended.map(|ended| ended.mt(3.0)))
            .child(press(fold.label(tr("查看问题"))));
    }
    let first = words(0).lines().next().unwrap_or("").to_owned();
    press(
        line_of()
            .label(first.clone())
            .mx(-6.0)
            .px(6.0)
            .center_y()
            .child(
                text(first)
                    .font(face)
                    .color(k.c.text_base)
                    .min_w(0.0)
                    .shrink()
                    .max_lines(1)
                    .truncate(),
            )
            .children((count > 1).then(|| quiet(format!("1/{count}"))))
            .children(ended)
            .child(turn),
    )
}

/// What a card asks is set as a reply's words are: it is the Bot speaking.
fn asked_face(k: &Kit) -> rune::TextStyle {
    font(k, 15.0, 400.0).lh(line(k, 25.5))
}

pub(super) fn skip_question_key(id: &str, hash: &str) -> String {
    format!("skip-question-{id}-{hash}")
}

fn action_card(s: &State, m: &Value, k: &Kit) -> El {
    use super::action_card::{ActionCard, QUESTION, app_mark, shelf_note};
    use super::choice_group::{Choice, ChoiceGroup};
    let question = m["role"] == "question";
    let action = &m["action"];
    let id = action["id"].as_str().unwrap_or("").to_owned();
    if let Some(reason) = action["approval_notice"].as_str() {
        let status = approvals::label(
            tr(if action["status"] == "pending" {
                reason
            } else {
                approvals::ended(action)
            }),
            k,
        )
        .key(format!("approval-status-{id}"));
        if action["status"] == "executed"
            && let Some(link) = action["receipt_link"].as_str()
        {
            let caption = if link.starts_with("https://") {
                tr("打开原文")
            } else if link
                .strip_prefix("genmubot-space:")
                .filter(|path| path.starts_with("company/"))
                .and_then(space::valid_link_path)
                .is_some()
            {
                tr("打开副本")
            } else {
                return status;
            };
            let target = link.to_owned();
            return row()
                .center_y()
                .min_w(0.)
                .flex_wrap()
                .gaps(4., 8.)
                .child(status)
                .child(
                    text_link(k, &format!("approval-receipt-{id}"), &caption, move |s| {
                        open_link(s, &target)
                    })
                    .press_on_return()
                    .help(link.to_owned()),
                );
        }
        return status;
    }
    let payload_hash = action["payload_hash"].as_str().unwrap_or("").to_owned();
    let pending = action["status"] == "pending" && !id.is_empty() && !payload_hash.is_empty();
    let mut body: Vec<El> = approvals::source(action, k).into_iter().collect();
    body.extend(approvals::why(action, k));
    let asked = &action["request"]["body"]["questions"][0];
    if question && asked.is_object() && !question_is_card(action) && asked["secret"] != true {
        let key = format!("action-{id}");
        return super::action_card::keep_focus(col(), &key, false, k)
            .key(key)
            .min_w(0.0)
            .gap(6.0)
            .children(body)
            .child(said_question(s, action, k));
    }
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
            // A finished card names the tool; the status line below says how it ended.
            let title = text(tr(if pending {
                "需在终端执行"
            } else {
                "终端"
            }))
            .font(font(k, 14.0, 600.0))
            .color(k.c.text_base)
            .wrap_anywhere();
            let header_copy = match cwd {
                Some(dir) => {
                    // A long folder turns after a slash, not inside a name.
                    let words = text(dir.replace('/', "/\u{200b}"))
                        .label(dir)
                        .key(format!("terminal-cwd-{id}"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .wrap_anywhere();
                    super::titled_or_under(title, words)
                }
                None => title.grow(1.0).min_w(0.0),
            };
            body.push(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(10.0)
                    .center_y()
                    .child(app_mark(
                        rune::icon(&super::icons::TERMINAL, 16.0).color(k.c.icon_base),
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
                footer.push(
                    super::quiet_disclosure(k, key, tr("查看命令"), open)
                        .ml(-6.0)
                        .on_press(move |s: &mut State| {
                            s.toggle_edit_flag(&toggle);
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
                            font(k, 13.0, 400.0),
                        ));
                    }
                    body.push(terminal_command_block(s, k, &id, command).0);
                }
            }
        } else if secret && pending {
            secret_card(s, k, action, &mut body, &mut footer);
        } else if let Some(service) = asked["connector"].as_str().filter(|_| pending) {
            connect_card(s, k, action, service, &mut body, &mut footer);
        } else if pending {
            let questions = questions.cloned().unwrap_or_default();
            let reviewing = super::sidebar::review::includes(s, &id, &payload_hash);
            let instant = !reviewing && questions.len() == 1 && questions[0]["multiple"] != true;
            // Several questions come one at a time, like Codex: answer one, the next takes its place.
            let count = questions.len();
            let step_key = format!("step-{id}-{payload_hash}");
            let skip_key = skip_question_key(&id, &payload_hash);
            let skipping = s.edits.contains_key(&skip_key);
            let step = s
                .edit(&step_key)
                .text
                .parse::<usize>()
                .unwrap_or(0)
                .min(count.saturating_sub(1));
            let mut show_submit = !instant;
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
                let prompt_view = super::rich_links::prompt(
                    s,
                    k,
                    format!("question-prompt-{id}-{index}"),
                    &format!("question-{id}-{index}"),
                    prompt,
                    asked_face(k),
                );
                let heading = if count > 1 {
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(prompt_view.grow(1.0).shrink())
                        .child(
                            text(format!("{}/{count}", step + 1))
                                .key(format!("question-step-{id}"))
                                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                                .color(k.c.text_muted),
                        )
                } else {
                    prompt_view
                };
                let answer = format!("question-reply-{id}");
                if count > 1 && !super::quota::PHONE {
                    // Takes no room. The focus moves on with the question, not to the key that
                    // skips them all.
                    body.push(
                        el().key(format!("question-turn-{id}-{index}"))
                            .absolute(0.0, 0.0)
                            .size(0.0, 0.0)
                            .focus_return(answer.clone()),
                    );
                }
                // The answers and the line to write one's own, one list.
                let mut field = col().key(answer).gap(8.0);
                let mut options =
                    ChoiceGroup::new(format!("question-choices-{id}-{index}"), prompt)
                        .apart()
                        .multiple(multiple)
                        .keeps_focus(super::conversation::typing(s, super::quota::PHONE))
                        .disabled(!s.ready || s.busy);
                let mut has_options = false;
                for (option_index, option) in q
                    .list("options")
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .enumerate()
                {
                    has_options = true;
                    let option = option.to_owned();
                    let selected = chosen.contains(&option);
                    let choose = chosen_key.clone();
                    let cancel_skip = skip_key.clone();
                    let typed = text_key.clone();
                    let next = step_key.clone();
                    let action_id = id.clone();
                    let hash = payload_hash.clone();
                    options = options.choice(Choice::new(
                        format!("question-option-{id}-{index}-{option_index}"),
                        option.clone(),
                        selected,
                        move |s| {
                            s.edits.remove(&cancel_skip);
                            if instant {
                                s.dispatch(Action::Answer {
                                    id: action_id.clone(),
                                    payload_hash: hash.clone(),
                                    answer: option.clone(),
                                    secret: None,
                                    secrets: None,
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
                } else {
                    // Nothing to press: the key that sends stays in place while the answer is empty.
                    show_submit = true;
                }
                // The last row is where the owner writes an answer of their own: always there,
                // nothing to open first. With answers above, it is one more row of that list.
                let bind = text_key.clone();
                let clear_choices = chosen_key.clone();
                let cancel_skip = skip_key.clone();
                let submit_id = id.clone();
                let hash = payload_hash.clone();
                let submit_questions = questions.clone();
                let next = step_key.clone();
                let answer_focused = s.edit(&text_key).focused;
                let off = !s.ready || s.busy;
                use super::choice_group::{ANSWER_GAP, ANSWER_SIDE, NUMBER_KEY};
                let hint = tr("直接回答");
                let face = font(k, 15.0, 400.0);
                // The question bubble has 12pt extra inset. Keep the answer hint
                // ahead of the decorative pen when large text leaves little room.
                let room = (s.widgets.reply_room.get() - 12.).clamp(0., 320.);
                let show_pen = has_options
                    && (room == 0.0
                        || rune::text::measure(&hint, &[], face, None).0.ceil()
                            + ANSWER_SIDE
                            + NUMBER_KEY
                            + ANSWER_GAP
                            + 8.0
                            <= room);
                let input = TextInput::new(&s.edit(&text_key))
                    .width(None)
                    .text_style(face)
                    .label(format!("{prompt}：{hint}"))
                    .placeholder(hint)
                    .disabled(off)
                    .on_edit(move |s: &mut State| s.edit_mut(&bind))
                    .on_change(move |s: &mut State, _| {
                        s.edits.remove(&cancel_skip);
                        if !multiple {
                            s.edits.remove(&clear_choices);
                        }
                    })
                    .on_submit(move |s: &mut State, _| {
                        // Enter on an earlier question moves on; only the last sends.
                        if index + 1 < count {
                            *s.edit_mut(&next) = rune::TextEdit::new((index + 1).to_string());
                        } else {
                            submit_answers(s, &submit_id, &hash, &submit_questions)
                        }
                    })
                    .plain()
                    .build(k);
                let mut line = row().w_full().center_y();
                if show_pen {
                    // Where the numbers stand, a pen: this row is written, not pressed. The
                    // field brings 8 of its own room, so its words start under the answers'.
                    line = line.gap(ANSWER_GAP - 8.0).child(
                        el().size(NUMBER_KEY, NUMBER_KEY).center().child(
                            rune::icon(&super::panels::icons::PENCIL, 16.0)
                                .color(k.c.text_weak)
                                .a11y_hidden(),
                        ),
                    );
                }
                line = line.child(input.grow(1.0).min_w(0.0));
                let written = !s.edit(&text_key).text.trim().is_empty();
                if instant && has_options && written && !skipping {
                    // Pressing an answer sends it, so the written one is sent from its own row,
                    // by a key that is there once there are words to send.
                    let can_send = !off && s.edit(&text_key).preedit().is_none();
                    let send_id = id.clone();
                    let hash = payload_hash.clone();
                    let send_questions = questions.clone();
                    line = line.pr(4.0).child(super::icon_key::icon_key_corner(
                        format!("answer-submit-{id}"),
                        tr("发送"),
                        &super::icons::ARROW_UP_SEND,
                        28.0,
                        crate::theme::radius::XS,
                        k,
                        super::icon_key::Look::accent().disabled(!can_send),
                        move |s: &mut State| {
                            if can_send {
                                submit_answers(s, &send_id, &hash, &send_questions)
                            }
                        },
                    ));
                }
                // At rest it is one of the rows above, with no well's shade; typed in, the lit field.
                let state = crate::theme::Field::new(answer_focused).disabled(!answer_focused);
                let mut answer_well = crate::theme::well_state(k, line, state)
                    .key(format!("question-answer-{id}-{index}"))
                    // A press on its pen or its padding is a press in its field.
                    .role("textbox")
                    .min_h(super::choice_group::ANSWER_ROW);
                if show_pen {
                    answer_well = answer_well.pl(ANSWER_SIDE);
                }
                if !answer_focused {
                    answer_well = answer_well.fill(crate::theme::inset_fill(k));
                    if !off {
                        answer_well = answer_well.hover(crate::theme::hover_fill(k));
                    }
                }
                field = field.child(answer_well);
                body.push(col().min_w(room).gap(14.0).child(heading).child(field));
            }
            let toggle = skip_key.clone();
            footer.push(ghost_off(
                format!("question-skip-{id}"),
                tr(if skipping { "取消" } else { "跳过" }),
                k,
                !s.ready || s.busy,
                move |s| {
                    s.toggle_edit_flag(&toggle);
                },
            ));
            if !skipping && step > 0 {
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
            if skipping {
                let skip_id = id.clone();
                let skip_hash = payload_hash.clone();
                footer.push(
                    crate::theme::Button::new(tr("不回答并继续"))
                        .variant(rune_kit::ButtonVariant::Submit)
                        .disabled(!s.ready || s.busy)
                        .on_press(move |s: &mut State| {
                            if s.ready && !s.busy && s.edits.remove(&skip_key).is_some() {
                                s.dispatch(Action::Answer {
                                    id: skip_id.clone(),
                                    payload_hash: skip_hash.clone(),
                                    answer: tr("跳过"),
                                    secret: None,
                                    secrets: None,
                                    skip: false,
                                    bot: None,
                                });
                            }
                        })
                        .build_wrapped(k)
                        .key(format!("question-skip-confirm-{id}")),
                );
            } else if step + 1 < count {
                let next = step_key.clone();
                footer.push(
                    crate::theme::Button::new(tr("下一题"))
                        .variant(rune_kit::ButtonVariant::Submit)
                        .disabled(!s.ready || s.busy)
                        .on_press(move |s: &mut State| {
                            *s.edit_mut(&next) = rune::TextEdit::new((step + 1).to_string());
                        })
                        .build_wrapped(k)
                        .key(format!("question-next-{id}")),
                );
            } else if show_submit {
                let submit_id = id.clone();
                let hash = payload_hash.clone();
                footer.push(
                    crate::theme::Button::new(tr(if reviewing {
                        "提交回答"
                    } else {
                        "发送"
                    }))
                    .variant(rune_kit::ButtonVariant::Submit)
                    .disabled(!ready || !s.ready || s.busy)
                    .on_press(move |s: &mut State| submit_answers(s, &submit_id, &hash, &questions))
                    .build_wrapped(k)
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
            footer = approvals::foot(s, action, &id, &payload_hash, true, parts.confirm, k);
        }
    } else if pending {
        body.push(
            text(tr("正在读取操作详情…"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    if !pending {
        if question {
            footer.push(
                shelf_note(
                    tr(if terminal_card_view && action["status"] == "answered" {
                        "已完成"
                    } else {
                        question_ended(action)
                    }),
                    false,
                    k,
                )
                .grow(1.0)
                .align(if footer.is_empty() {
                    rune::Align::Start
                } else {
                    rune::Align::End
                }),
            );
        } else {
            let (shelf, error) = approvals::outcome(action, k);
            body.extend(error);
            footer.push(shelf);
        }
    }
    if question {
        let key = format!("action-{id}");
        return super::action_card::keep_focus(col(), &key, pending, k)
            .key(key)
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .children(body)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .justify_end()
                    .flex_wrap()
                    .children(footer.into_iter().map(|key| {
                        super::conversation::goes_on_typing(s, key.preserve_focus_on_press(false))
                    })),
            );
    }
    let card = ActionCard {
        key: format!("action-{id}"),
        app: app.unwrap_or_else(|| app_mark(rune::icon(&QUESTION, 20.0).color(k.c.icon_base), k)),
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
        .max_w(REPLY_WIDTH + owner_gutter(s))
        .pr(owner_gutter(s))
        .child(if is_landed(s, m) {
            card.build(k)
                .fill(landed(crate::theme::face_fill(k).alpha(1.0), k))
        } else {
            card.build(k)
        })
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
    let footer = approvals::foot(s, action, id, hash, false, parts.confirm, k);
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
    // This page has no message box to go to.
    .focus_return("tab-bots")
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
        secrets: None,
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
            asked_face(k),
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
            .label(tr("终端输出"))
            .placeholder(tr("终端输出"))
            .disabled(!s.ready || s.busy)
            .on_edit(move |s: &mut State| s.edit_mut(&bind))
            .build(k);
        let mut output_well = crate::theme::well(k, area.w_full(), focused)
            .pl(8.0)
            .key(format!("terminal-output-{id}"));
        if !focused && s.ready && !s.busy {
            output_well = output_well.fill(crate::theme::inset_paper(k));
        }
        body.push(output_well);
    }

    let toggle = out_toggle_key.clone();
    body.push(
        super::quiet_disclosure(
            k,
            format!("terminal-output-toggle-{id}"),
            tr("附带输出"),
            output_open,
        )
        .self_start()
        .ml(-6.0)
        .on_press(move |s: &mut State| {
            s.toggle_edit_flag(&toggle);
        }),
    );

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
                    secrets: None,
                    skip: false,
                    bot: None,
                });
            })
            .build_wrapped(k)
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
                .build_wrapped(k)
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
                s.dispatch(Action::Answer {
                    id: done_id.clone(),
                    payload_hash: done_hash.clone(),
                    answer,
                    secret: None,
                    secrets: None,
                    skip: false,
                    bot: None,
                });
            })
            .build_wrapped(k)
            .key(format!("terminal-done-{id}")),
    );
}

/// A service the Bot needs signed in: its mark and why, and the key that opens it. The server
/// goes on by itself once it is connected, so nothing here has to be pressed afterwards.
fn connect_card(
    s: &State,
    k: &Kit,
    action: &Value,
    service: &str,
    body: &mut Vec<El>,
    footer: &mut Vec<El>,
) {
    use super::panels::connections;
    let id = action["id"].as_str().unwrap_or_default().to_owned();
    let hash = action["payload_hash"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let words = action["request"]["body"]["questions"][0]["question"]
        .as_str()
        .unwrap_or_default();
    body.push(
        row()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .center_y()
            .child(super::action_card::app_mark(
                connections::brand_mark(service, k),
                k,
            ))
            .child(
                super::rich_links::prompt(
                    s,
                    k,
                    format!("connect-prompt-{id}"),
                    &format!("connect-{id}"),
                    words,
                    asked_face(k),
                )
                .grow(1.0)
                .shrink()
                .min_w(0.0),
            ),
    );
    let off = !s.ready || s.busy;
    let skip = id.clone();
    footer.push(ghost_off(
        format!("connect-skip-{id}"),
        tr("跳过"),
        k,
        off,
        move |s| {
            s.dispatch(Action::Answer {
                id: skip.clone(),
                payload_hash: hash.clone(),
                answer: tr("跳过"),
                secret: None,
                secrets: None,
                skip: false,
                bot: None,
            });
        },
    ));
    let name = genmubot_client_core::i18n::t_server(approvals::connector(s, service));
    let service = service.to_owned();
    footer.push(
        crate::theme::Button::new(genmubot_client_core::i18n::t("连接 {0}", &[&name]))
            .variant(rune_kit::ButtonVariant::Submit)
            .disabled(off)
            .on_press(move |s: &mut State| connections::open_asked(s, &service))
            .build_wrapped(k)
            .key(format!("connect-open-{id}")),
    );
}

fn secret_card(s: &State, k: &Kit, action: &Value, body: &mut Vec<El>, footer: &mut Vec<El>) {
    use super::vault::{Destination, chat_destination, key_input};
    let id = action["id"].as_str().unwrap_or_default().to_owned();
    let hash = action["payload_hash"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let bot = action["bot_id"].as_str().or(s.selected.as_deref());
    let fallback = tr("安全输入");
    let questions = action["request"]["body"].list("questions");
    let prompt = |index: usize, words: &str| {
        let suffix = if questions.len() == 1 {
            id.clone()
        } else {
            format!("{id}-{index}")
        };
        super::rich_links::prompt(
            s,
            k,
            format!("secret-prompt-{suffix}"),
            &format!("secret-{suffix}"),
            words,
            asked_face(k),
        )
    };
    let Some((bot, destination)) = bot
        .filter(|bot| Some(*bot) == s.selected.as_deref())
        .and_then(|bot| chat_destination(s, bot).map(|destination| (bot.to_owned(), destination)))
    else {
        for (index, question) in questions.iter().enumerate() {
            body.push(prompt(
                index,
                question.str_nonempty("question").unwrap_or(&fallback),
            ));
        }
        body.push(super::notice::danger(k, tr("此对话无权填写密钥。")));
        return;
    };
    let inputs = std::rc::Rc::new(State::secret_inputs(action));
    let complete = |s: &State, inputs: &[Vec<(String, String)>]| {
        !inputs.is_empty()
            && inputs.iter().all(|group| {
                !group.is_empty()
                    && group.iter().all(|(key, _)| {
                        s.edits
                            .get(key)
                            .is_some_and(|edit| !edit.text.trim().is_empty())
                    })
            })
    };
    let can_submit = s.ready && !s.busy && complete(s, &inputs);
    let chat_view = s.chat_view;
    let (submit_inputs, submit_id, submit_hash, submit_bot) =
        (inputs.clone(), id.clone(), hash.clone(), bot.clone());
    let submit = move |s: &mut State| {
        if !s.ready
            || s.busy
            || s.chat_view != chat_view
            || s.selected.as_deref() != Some(submit_bot.as_str())
            || chat_destination(s, &submit_bot) != Some(destination)
            || !complete(s, &submit_inputs)
        {
            return;
        }
        let mut values = submit_inputs.iter().map(|group| {
            let (first, name) = &group[0];
            if name.is_empty() {
                return s.edits[first].text.clone();
            }
            let mut bytes = Vec::new();
            let fields = group.iter().map(|(key, name)| (name, &s.edits[key].text));
            serde::Serializer::collect_map(&mut serde_json::Serializer::new(&mut bytes), fields)
                .expect("string fields serialize to JSON");
            String::from_utf8(bytes).expect("JSON is UTF-8")
        });
        let (secret, secrets) = if submit_inputs.len() == 1 {
            (values.next(), None)
        } else {
            (None, Some(values.collect()))
        };
        s.dispatch(Action::Answer {
            id: submit_id.clone(),
            payload_hash: submit_hash.clone(),
            answer: "secret".into(),
            secret,
            secrets,
            skip: false,
            bot: Some(submit_bot.clone()),
        });
    };
    for (index, (group, question)) in inputs.iter().zip(questions).enumerate() {
        let words = question.str_nonempty("question").unwrap_or(&fallback);
        body.push(prompt(index, words));
        for (key, name) in group {
            let submit_input = submit.clone();
            let (label, placeholder) = if name.is_empty() {
                (words, fallback.as_str())
            } else {
                (name.as_str(), "")
            };
            let input = key_input(
                s,
                k,
                key,
                label,
                placeholder,
                !s.ready || s.busy,
                move |s, _| submit_input(s),
            );
            body.push(if name.is_empty() {
                input
            } else {
                super::field::field(k, name, false, input)
            });
        }
    }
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
            for (key, _) in inputs.iter().flatten() {
                s.edits.remove(key);
            }
            s.dispatch(Action::Answer {
                id: skip_id.clone(),
                payload_hash: hash.clone(),
                answer: tr("跳过"),
                secret: None,
                secrets: None,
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
            .build_wrapped(k)
            .key(format!("secret-submit-{id}")),
    );
}

/// What a failed turn said: its end note and the engine's own words, or else its text.
pub(super) fn failure_words(m: &Value) -> String {
    let said = m["end_note"]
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
    match m["end_detail"].as_str() {
        Some(detail) => format!("{said}\n{detail}"),
        None => said.to_owned(),
    }
}

fn failed_turn_cat_prompt(m: &Value) -> String {
    let raw = failure_words(m);
    let cleaned = crate::presentation::redact_text(&raw, &[]);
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

/// The same key as the one that tries again beside it, with the Cat's mark before its words.
fn ask_cat_failed_button(k: &Kit, key: String, prompt: String) -> El {
    crate::theme::Button::new(tr("问小猫"))
        .compact()
        .label_with(|style, ink| {
            row()
                .gap(4.0)
                .center_y()
                .min_w(0.0)
                .shrink()
                .child(rune::icon(&icons::PAW, 13.0).color(ink).a11y_hidden())
                .child(
                    text(tr("问小猫"))
                        .font(style)
                        .color(ink)
                        .shrink()
                        .wrap_anywhere(),
                )
        })
        .on_press(move |s: &mut State| super::sidebar::ask_cat(s, Some(prompt.clone())))
        .build_keeps_typing(k)
        .shrink()
        .max_w_full()
        .py(2.0)
        .key(key)
}

#[cfg(test)]
mod tests;
