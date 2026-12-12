//! One run's changes, deliverables and recorded check results.
use super::timeline::TimelineIndex;
use super::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

/// Cap on how many recent verified PRs in a conversation auto-fetch preview status initially.
const MAX_AUTO_INITIAL_TURNS: usize = 3;
/// Cap on automatic background refreshes while a preview is still building (`pending`).
pub(crate) const MAX_PENDING_POLLS: u8 = 12;

/// Gentle backoff (`8s -> 15s -> 30s`) while a PR preview deployment is building.
pub(crate) fn pending_backoff(attempt: u8) -> Duration {
    match attempt {
        0 => Duration::from_secs(8),
        1 => Duration::from_secs(15),
        _ => Duration::from_secs(30),
    }
}

#[derive(Default)]
pub(crate) struct PreviewPolls {
    session: Option<u32>,
    chat_view: u64,
    initiated: HashSet<String>,
    in_flight: HashSet<String>,
    pending: HashMap<String, (u8, Instant)>,
}

#[derive(Clone, Debug)]
pub(crate) struct RollbackPreview {
    pub key: String,
    pub loading: bool,
    pub result: Option<Result<Value, String>>,
}

#[derive(Default)]
pub(crate) struct ChangesState {
    /// Selected file paths for selective revert, keyed by `scope_key(bot, task)`.
    pub selected: HashMap<String, BTreeSet<String>>,
    /// Active cumulative rollback dry-run preview for a turn.
    pub preview: Option<RollbackPreview>,
}

pub(crate) fn scope_key(bot: &str, task: &str) -> String {
    format!("{bot}\n{task}")
}

pub(crate) fn toggle_file_selection(s: &mut State, task: &str, path: &str) {
    let Some(bot) = s.selected.as_deref() else {
        return;
    };
    let key = scope_key(bot, task);
    let set = s.changes.selected.entry(key.clone()).or_default();
    if !set.remove(path) {
        set.insert(path.to_owned());
    }
    if set.is_empty() {
        s.changes.selected.remove(&key);
    }
}

pub(crate) fn clear_selection(s: &mut State, bot: &str, task: &str) {
    let key = scope_key(bot, task);
    s.changes.selected.remove(&key);
    if s.changes.preview.as_ref().is_some_and(|p| p.key == key) {
        s.changes.preview = None;
    }
}

pub(crate) fn apply_preview(s: &mut State, bot: &str, task: &str, reply: Result<Value, String>) {
    let key = scope_key(bot, task);
    if let Some(preview) = s.changes.preview.as_mut()
        && preview.key == key
    {
        preview.loading = false;
        preview.result = Some(reply);
    }
}

pub(super) fn reverted_info(m: &Value) -> (bool, HashSet<String>) {
    let mut set = HashSet::new();
    for path in m["reverted_files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !path.is_empty() {
            set.insert(path.to_owned());
        }
    }
    for path in m["reverted"]["reverted"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !path.is_empty() {
            set.insert(path.to_owned());
        }
    }
    let files_len = m["files"].as_array().map_or(0, Vec::len);
    let all = m["reverted"] == true
        || (files_len > 0 && set.len() >= files_len)
        || (m["reverted"].is_object() && set.is_empty() && files_len > 0);
    (all, set)
}

fn has_revertable_files(m: &Value) -> bool {
    let Some(files) = m["files"].as_array().filter(|files| !files.is_empty()) else {
        return false;
    };
    let (all_reverted, reverted_set) = reverted_info(m);
    if all_reverted {
        return false;
    }
    files
        .iter()
        .filter_map(|f| f["path"].as_str())
        .any(|p| !p.is_empty() && !reverted_set.contains(p))
}

pub(super) fn has_later_changes(s: &State, task: &str) -> bool {
    if task.is_empty() {
        return false;
    }
    let Some(pos) = s
        .messages
        .iter()
        .rposition(|m| m["role"] == "changes" && m["task_id"].as_str() == Some(task))
    else {
        return false;
    };
    s.messages[pos + 1..].iter().any(|m| {
        m["role"] == "changes"
            && m["task_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && id != task)
            && has_revertable_files(m)
    })
}

pub(super) fn turn_prompt_snippet(s: &State, task: &str) -> Option<String> {
    if task.is_empty() {
        return None;
    }
    let raw = s
        .messages
        .iter()
        .find(|m| m["role"] == "user" && m["task_id"].as_str() == Some(task))
        .and_then(|m| m["text"].as_str())?;
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let truncated: String = collapsed.chars().take(60).collect();
    Some(if collapsed.chars().count() > 60 {
        format!("{truncated}…")
    } else {
        truncated
    })
}

pub(super) fn format_relative_time(ts: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    let secs = (chrono::Utc::now() - at.with_timezone(&chrono::Utc))
        .num_seconds()
        .max(0);
    Some(if secs < 60 {
        tr("刚刚")
    } else if secs < 3600 {
        genmubot_client_core::i18n::t("{0} 分钟前", &[&(secs / 60).to_string()])
    } else if secs < 86_400 {
        genmubot_client_core::i18n::t("{0} 小时前", &[&(secs / 3600).to_string()])
    } else {
        genmubot_client_core::i18n::t("{0} 天前", &[&(secs / 86_400).to_string()])
    })
}

pub(super) fn turn_relative_time(s: &State, m: &Value, task: &str) -> Option<String> {
    let from_msg = |row: &Value| {
        row["created_at"]
            .as_str()
            .or_else(|| row["timestamp"].as_str())
            .and_then(format_relative_time)
    };
    from_msg(m).or_else(|| {
        s.messages
            .iter()
            .find(|row| row["role"] == "user" && row["task_id"].as_str() == Some(task))
            .and_then(from_msg)
    })
}

fn open(s: &State, key: &str) -> bool {
    s.edits.contains_key(key)
}

fn toggle(key: String) -> impl Fn(&mut State) + Clone + 'static {
    move |s: &mut State| {
        if s.edits.remove(&key).is_none() {
            s.edits.insert(key.clone(), rune::TextEdit::default());
        }
    }
}

/// A unified diff as Claude Code and Codex show it: old and new line numbers in the gutter,
/// added and removed lines tinted the width of the block, each hunk's header a faint band.
pub(super) fn diff(k: &Kit, diff: &str) -> El {
    super::diff::plain(k, diff)
}

fn submit_diff_note(s: &mut State, note_key: &str, location: &str, excerpt: &str) {
    if !s.ready || s.busy || s.long_send_active() {
        return;
    }
    let note = s
        .edits
        .get(note_key)
        .map(|edit| edit.text.trim().to_owned())
        .unwrap_or_default();
    if note.is_empty() {
        return;
    }
    if s.handoff_selection_note(location.to_owned(), excerpt, 2000, &note, false) {
        s.edits.remove(note_key);
    }
}

/// Interactive unified diff for developer mode: same dual-gutter line numbers and tint as [`diff`],
/// plus clicking any `+`/`-`/context line toggles an inline annotation bar to ask the Bot to edit.
pub(super) fn diff_interactive(s: &State, k: &Kit, key: &str, path: &str, diff_text: &str) -> El {
    let rows = super::diff::render_body(k, diff_text, false, |parsed, idx, line, mut shown| {
        let first = line.raw.as_bytes().first().copied();
        let line_no = line.new_num.or(line.old_num);
        let annotatable = s.developer && !matches!(first, Some(b'@' | b'\\')) && line_no.is_some();
        let (true, Some(line_no)) = (annotatable, line_no) else {
            return (shown, Vec::new());
        };
        let collides_with_new = line.new_num.is_none() && parsed.new_nums.contains(&line_no);
        let note_key = if collides_with_new {
            format!("diff-note-{key}-old-{line_no}")
        } else {
            format!("diff-note-{key}-{line_no}")
        };
        let is_open = s.edits.contains_key(&note_key);
        let toggle_key = note_key.clone();
        shown = shown
            .key(format!("{key}-line-{idx}"))
            .cursor(rune::Cursor::Pointer)
            .hover(crate::theme::hover_fill(k))
            .on_press(move |s: &mut State| {
                if s.edits.remove(&toggle_key).is_none() {
                    let mut edit = rune::TextEdit::new("");
                    edit.focused = true;
                    s.edits.insert(toggle_key.clone(), edit);
                }
            });
        let mut after = Vec::new();
        if is_open {
            let edit = s.edits.get(&note_key).cloned().unwrap_or_default();
            let location = format!("{path}:{line_no}");
            let excerpt = super::diff::excerpt(&parsed.lines, idx, 1, 1, true);
            let can_send =
                s.ready && !s.busy && !s.long_send_active() && !edit.text.trim().is_empty();

            let edit_key = note_key.clone();
            let submit_key = note_key.clone();
            let submit_loc = location.clone();
            let submit_excerpt = excerpt.clone();
            let send_key = note_key.clone();
            let send_loc = location.clone();
            let cancel_key = note_key.clone();

            let input = crate::theme::well(
                k,
                TextInput::new(&edit)
                    .label(tr("批注内容"))
                    .placeholder(tr("输入修改意见，发给 Bot…"))
                    .width(None)
                    .on_edit(move |s: &mut State| {
                        s.edits
                            .entry(edit_key.clone())
                            .or_insert_with(|| rune::TextEdit::new(""))
                    })
                    .on_submit(move |s: &mut State, _| {
                        submit_diff_note(s, &submit_key, &submit_loc, &submit_excerpt);
                    })
                    .plain()
                    .build(k),
                edit.focused,
            )
            .key(format!("{note_key}-input"))
            .w_full()
            .min_w(0.0);

            after.push(
                col()
                    .key(format!("{note_key}-bar"))
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(6.0)
                    .gap(6.0)
                    .fill(k.c.text_base.alpha(0.04))
                    .child(
                        text(location)
                            .font(super::code_block::mono(k))
                            .color(k.c.text_muted)
                            .max_lines(1)
                            .truncate(),
                    )
                    .child(input)
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .flex_wrap()
                            .child(button_off(
                                format!("{note_key}-send"),
                                tr("发给 Bot 修改"),
                                k,
                                !can_send,
                                move |s: &mut State| {
                                    submit_diff_note(s, &send_key, &send_loc, &excerpt);
                                },
                            ))
                            .child(ghost(
                                format!("{note_key}-cancel"),
                                tr("取消"),
                                k,
                                move |s: &mut State| {
                                    s.edits.remove(&cancel_key);
                                },
                            )),
                    ),
            );
        }
        (shown, after)
    });
    super::diff::wrap_card(k, rows, false)
}

/// One changed file, its diff a press away; the only file of a run shows its diff at once.
#[allow(clippy::too_many_arguments)]
fn file(
    s: &State,
    k: &Kit,
    card: &str,
    task: &str,
    file: &Value,
    only: bool,
    is_reverted: bool,
    can_select: bool,
    is_selected: bool,
) -> El {
    let path = file["path"].as_str().unwrap_or_default();
    let key = format!("{card}-{path}");
    let opened = only != open(s, &key);
    let shown = file["diff"].as_str().filter(|diff| !diff.is_empty());
    let what = if file["change"] == "added" || file.get("before").is_some_and(Value::is_null) {
        Some(tr("新文件"))
    } else if file["change"] == "deleted" || file.get("after").is_some_and(Value::is_null) {
        Some(tr("已删除"))
    } else if file["binary"] == true {
        Some(tr("二进制文件"))
    } else {
        None
    };
    let mut head = row()
        .key(key.clone())
        .grow(1.0)
        .min_w(0.0)
        .min_h(24.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::XS)
        .child(
            text(path)
                .font(super::code_block::mono(k))
                .color(if is_reverted {
                    k.c.text_muted
                } else {
                    k.c.text_base
                })
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        );
    if is_reverted {
        head = head.child(
            text(tr("已撤回"))
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_muted),
        );
    }
    if let Some(what) = what {
        head = head.child(text(what).font(font(k, 12.0, 400.0)).color(k.c.text_muted));
    }
    if let (Some(added), Some(removed)) = (file["added"].as_i64(), file["removed"].as_i64()) {
        head = head.child(super::diff::counts(k, added, removed));
    }
    if shown.is_some() {
        head = head
            .role("button")
            .label(path.to_owned())
            .expanded(opened)
            .focusable(true)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::XS)
            .child(disclosure_chevron(k, opened))
            .on_press(toggle(key.clone()));
    }
    let header_line = if can_select && !is_reverted && !path.is_empty() {
        let task_id = task.to_owned();
        let file_path = path.to_owned();
        row()
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .center_y()
            .child(
                super::checkbox::Checkbox::new(is_selected)
                    .label(path)
                    .hide_label()
                    .on_toggle(move |s: &mut State| {
                        toggle_file_selection(s, &task_id, &file_path);
                    })
                    .build(k)
                    .key(format!("{key}-select")),
            )
            .child(head)
    } else {
        head.w_full()
    };
    let mut block = col().w_full().min_w(0.0).gap(4.0).child(header_line);
    if let (true, Some(shown)) = (opened, shown) {
        block = block.child(if s.developer {
            diff_interactive(s, k, &key, path, shown)
        } else {
            diff(k, shown)
        });
    }
    block
}

fn title(m: &Value) -> String {
    let files = m["file_count"]
        .as_u64()
        .unwrap_or_else(|| m["files"].as_array().map_or(0, Vec::len) as u64);
    if files == 0 {
        tr("本轮结果")
    } else {
        genmubot_client_core::i18n::t("运行期间改了 {0} 个文件", &[&files.to_string()])
    }
}

fn section(k: &Kit, name: &str) -> El {
    text(name)
        .font(font(k, 12.0, 600.0))
        .color(k.c.text_muted)
        .pt(4.0)
}

fn open_pr_card(s: &mut State, url: &str) {
    let team_bot = s
        .selected
        .as_deref()
        .and_then(|id| s.bots.iter().find(|b| b["id"] == id))
        .map_or_else(|| s.team().is_some(), |b| b["team"].is_object());
    let kind = if team_bot { "team-github" } else { "github" };
    super::connector_widget::pull::open_link_with(s, url, kind);
}

fn pull(k: &Kit, key: &str, url: &str) -> Option<El> {
    let (repo, number) = url
        .strip_prefix("https://github.com/")?
        .split_once("/pull/")?;
    let url = url.to_owned();
    let caption = format!("{repo} #{number}");
    let item = row()
        .key(format!("{key}-pull-{repo}-{number}"))
        .role("button")
        .label(caption.clone())
        .focusable(true)
        .focus_halo(k, crate::theme::radius::XS)
        .radius(crate::theme::radius::XS)
        .min_h(28.0)
        .px(6.0)
        .gap(7.0)
        .center_y()
        .child(rune::icon(&icons::GITHUB, 14.0).color(k.c.text_muted))
        .child(
            text(caption)
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_accent)
                .wrap_anywhere(),
        )
        .on_press(move |s: &mut State| {
            open_pr_card(s, &url);
        });
    Some(super::list_row::states(k, item, false))
}

pub(crate) fn github_ci_read(path: &str) -> bool {
    let Some((route, query)) = path
        .strip_prefix("/bots/")
        .and_then(|path| path.split_once('?'))
    else {
        return false;
    };
    let mut segments = route.split('/');
    matches!(
        (segments.next(), segments.next(), segments.next(), segments.next(), segments.next()),
        (Some(bot), Some("turns"), Some(task), Some("github-ci"), None)
            if !bot.is_empty() && !task.is_empty() && query.starts_with("url=")
    )
}

fn ci_status(value: &Value) -> String {
    tr(match value.as_str() {
        Some("passed") => "检查通过",
        Some("failed") => "检查失败",
        Some("running") => "运行中",
        Some("skipped") => "跳过",
        Some("no_checks") => "暂无记录",
        _ => "无法读取 PR。",
    })
}

fn ci_line(k: &Kit, value: &str) -> El {
    text(value)
        .font(font(k, 12.0, 400.0))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

fn is_private_team_tab(s: &State) -> bool {
    s.team().is_some()
        && s.thread
            .as_deref()
            .is_some_and(|thread| thread.starts_with("u-"))
}

fn ci_path(s: &State, task: &str, url: &str) -> Option<String> {
    let bot = s.selected.as_deref()?;
    if task.is_empty() || (is_private_team_tab(s) && TimelineIndex::has_other_author(s, task)) {
        return None;
    }
    use crate::composition::encode;
    Some(format!(
        "/bots/{}/turns/{}/github-ci?url={}{}",
        encode(bot),
        encode(task),
        encode(url),
        if s.developer {
            ""
        } else {
            "&preview_only=true"
        },
    ))
}

fn request_ci(s: &mut State, path: &str) {
    if s.ready && !s.panel_cache.get(path).is_some_and(Value::is_null) {
        s.preview_polls.pending.remove(path);
        s.preview_polls.in_flight.remove(path);
        s.panel_cache.insert(path.to_owned(), Value::Null);
        s.dispatch(Action::ReadPanel(path.to_owned()));
    }
}

pub(super) fn preview_url(preview: &Value) -> Option<String> {
    if preview["status"] != "ready" {
        return None;
    }
    let parsed = url::Url::parse(preview["url"].as_str()?).ok()?;
    (parsed.scheme() == "https"
        && parsed.host_str().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none())
    .then(|| parsed.to_string())
}

fn preview_is_open(result: &Value) -> bool {
    result["state"]
        .as_str()
        .is_none_or(|state| state.eq_ignore_ascii_case("OPEN"))
}

fn preview_is_pending(result: &Value) -> bool {
    result["preview"]["status"] == "pending" && preview_is_open(result)
}

fn dispatch_preview_open(s: &mut State, read: &crate::model::GithubPreviewRead) {
    if s.ready
        && s.chat_view == read.view
        && s.panel_cache
            .get(&read.path)
            .and_then(|value| value["head_sha"].as_str())
            == Some(read.head_sha.as_str())
    {
        s.panel_cache.insert(read.path.clone(), Value::Null);
        s.dispatch(Action::ReadGithubPreview(read.clone()));
    }
}

pub(crate) fn ci_answered(s: &mut State, path: &str, now: Instant) {
    s.preview_polls.in_flight.remove(path);
    let pending = s
        .panel_cache
        .get(path)
        .is_some_and(|value| value.is_object() && preview_is_pending(value));
    if pending {
        let count = s
            .preview_polls
            .pending
            .get(path)
            .map_or(0, |(count, _)| *count);
        if count < MAX_PENDING_POLLS {
            s.preview_polls
                .pending
                .insert(path.to_owned(), (count, now + pending_backoff(count)));
        } else {
            s.preview_polls
                .pending
                .insert(path.to_owned(), (MAX_PENDING_POLLS, now));
        }
    } else {
        s.preview_polls.pending.remove(path);
    }
}

/// Auto-fetches preview status for recent verified PRs in the open conversation and gently
/// refreshes any that are still building (`pending`) on `8s -> 15s -> 30s` backoff.
pub(crate) fn poll(s: &mut State, now: Instant, tx: &mut rune::Tx) {
    if s.preview_polls.chat_view != s.chat_view || s.preview_polls.session != s.backend_session {
        s.preview_polls = PreviewPolls {
            session: s.backend_session,
            chat_view: s.chat_view,
            ..PreviewPolls::default()
        };
    }
    if !s.ready || s.selected.is_none() || s.fixture {
        return;
    }
    let mut active = Vec::new();
    let mut seen = HashSet::new();
    let mut visit = |message: &Value| {
        let Some(task) = message["task_id"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        let Some(pulls) = message["result"]["pulls"].as_array() else {
            return;
        };
        for item in pulls {
            if item["verified"] != true {
                continue;
            }
            let Some(url) = item["url"].as_str() else {
                continue;
            };
            let Some(path) = ci_path(s, task, url) else {
                continue;
            };
            if seen.insert(path.clone()) {
                active.push(path);
            }
        }
    };
    if s.chat_ui_fingerprint.is_some() {
        for &row in TimelineIndex::cached(s).pull_rows.iter().rev() {
            visit(&s.messages[row]);
        }
    } else {
        s.messages.iter().rev().for_each(visit);
    }
    s.preview_polls
        .pending
        .retain(|path, _| seen.contains(path));
    for path in active.iter().take(MAX_AUTO_INITIAL_TURNS) {
        if !s.panel_cache.contains_key(path)
            && !s.preview_polls.in_flight.contains(path)
            && s.preview_polls.initiated.insert(path.clone())
        {
            s.preview_polls.in_flight.insert(path.clone());
            s.dispatch(Action::ReadPanel(path.clone()));
        }
    }
    let mut wake: Option<Duration> = None;
    for path in &active {
        if s.preview_polls.in_flight.contains(path)
            || s.panel_cache.get(path).is_some_and(Value::is_null)
        {
            continue;
        }
        let Some(cached) = s.panel_cache.get(path).filter(|value| value.is_object()) else {
            continue;
        };
        if !preview_is_pending(cached) {
            s.preview_polls.pending.remove(path);
            continue;
        }
        let (count, due) = *s
            .preview_polls
            .pending
            .entry(path.clone())
            .or_insert_with(|| (0, now + pending_backoff(0)));
        if count >= MAX_PENDING_POLLS {
            continue;
        }
        if now >= due {
            let next_count = count + 1;
            s.preview_polls.pending.insert(
                path.clone(),
                (next_count, now + pending_backoff(next_count)),
            );
            s.preview_polls.in_flight.insert(path.clone());
            s.dispatch(Action::ReadPanel(path.clone()));
        } else {
            let wait = due - now;
            wake = Some(wake.map_or(wait, |prev| prev.min(wait)));
        }
    }
    if let Some(wait) = wake {
        tx.wake_after(wait);
    }
}

pub(crate) fn github_preview_answered(
    s: &mut State,
    read: crate::model::GithubPreviewRead,
    value: Result<Value, String>,
) -> Option<String> {
    if !s.panel_cache.get(&read.path).is_some_and(Value::is_null) {
        return None;
    }
    if s.chat_view != read.view || !s.ready {
        s.panel_cache.remove(&read.path);
        return None;
    }
    let value = value.unwrap_or_else(|error| serde_json::json!({"error":error}));
    // The fresh reply may show a new revision, but opening it needs a new click.
    let link =
        if preview_is_open(&value) && value["head_sha"].as_str() == Some(read.head_sha.as_str()) {
            preview_url(&value["preview"])
        } else {
            None
        };
    let path = read.path.clone();
    s.panel_cache.insert(read.path, value);
    ci_answered(s, &path, Instant::now());
    link
}

fn preview_result(s: &State, k: &Kit, path: &str, result: &Value) -> Option<El> {
    if !preview_is_open(result) {
        return None;
    }
    let preview = &result["preview"];
    let message = match preview["status"].as_str()? {
        "ready" => {
            if let Some(head_sha) = result["head_sha"].as_str().filter(|sha| !sha.is_empty())
                && preview_url(preview).is_some()
            {
                let read = crate::model::GithubPreviewRead {
                    path: path.to_owned(),
                    view: s.chat_view,
                    head_sha: head_sha.to_owned(),
                };
                return Some(button_off(
                    format!("{path}-preview"),
                    tr("打开预览"),
                    k,
                    !s.ready,
                    move |s| dispatch_preview_open(s, &read),
                ));
            }
            tr("预览暂不可用")
        }
        "private_repository" | "unverified_link" => tr("预览访问尚未验证"),
        "pending" => tr("预览构建中"),
        "failed" => tr("预览失败"),
        "unavailable" => tr("预览暂不可用"),
        _ => return None,
    };
    Some(ci_line(k, &message).role("status"))
}

fn github_ci(s: &State, k: &Kit, task: &str, url: &str) -> Option<El> {
    let path = ci_path(s, task, url)?;
    let loaded = s.panel_cache.get(&path);
    let pending = loaded.is_some_and(Value::is_null)
        || (loaded.is_none() && s.preview_polls.in_flight.contains(&path));
    if !s.developer
        && loaded.is_some_and(|value| {
            value.is_object() && value.get("error").is_none() && !value["preview"].is_object()
        })
    {
        return None;
    }
    let label = if loaded.is_some() && !pending {
        tr("刷新")
    } else if s.developer {
        tr("检查结果")
    } else {
        tr("预览")
    };
    let request = button_off(format!("{path}-refresh"), label, k, pending || !s.ready, {
        let path = path.clone();
        move |s: &mut State| request_ci(s, &path)
    });
    let mut result = col().gap(3.0).min_w(0.0).px(6.0).child(request);
    if pending {
        return Some(result.child(super::loading(k)));
    }
    if let Some(loaded) = loaded.filter(|value| value.is_object()) {
        if let Some(error) = loaded["error"].as_str() {
            let message = if s.developer {
                error
            } else {
                "预览暂不可用"
            };
            return Some(result.child(super::field::field_error(k, message)));
        }
        result = result.children(preview_result(s, k, &path, loaded));
        if s.developer {
            result = ci_details(k, loaded, result);
        }
    }
    Some(result)
}

fn ci_details(k: &Kit, loaded: &Value, mut result: El) -> El {
    result = result.child(ci_line(k, &ci_status(&loaded["status"])).role("status"));
    if loaded["incomplete"] == true && loaded["status"] != "unavailable" {
        result = result.child(ci_line(k, &tr("部分检查结果暂不可用")));
    }
    let checks = loaded["checks"].as_array().into_iter().flatten();
    let workflows = loaded["workflows"].as_array().into_iter().flatten();
    for item in checks.chain(workflows.clone()) {
        if let Some(name) = item["name"].as_str() {
            result = result.child(ci_line(
                k,
                &format!("{name} · {}", ci_status(&item["status"])),
            ));
        }
    }
    for workflow in workflows {
        for job in workflow["jobs"].as_array().into_iter().flatten() {
            let Some(name) = job["name"].as_str() else {
                continue;
            };
            if job["status"] == "failed" {
                result = result.child(ci_line(
                    k,
                    &format!("{name} · {}", ci_status(&job["status"])),
                ));
            }
            for step in job["failed_steps"].as_array().into_iter().flatten() {
                if let Some(step) = step["name"].as_str() {
                    result = result.child(ci_line(k, &format!("{name} · {step}")));
                }
            }
        }
    }
    result
}

fn check(k: &Kit, key: String, check: &Value) -> El {
    let passed = check["passed"] == true;
    let (icon, color, status) = if passed {
        (&icons::CHECK, k.c.success.fg, tr("检查通过"))
    } else {
        (&icons::CIRCLE_ALERT, k.c.danger.fg, tr("检查失败"))
    };
    let command = check["command"].as_str().unwrap_or_default();
    let mut detail = col().min_w(0.0).gap(2.0).child(
        text(command)
            .font(super::code_block::mono(k))
            .color(k.c.text_base)
            .wrap_anywhere(),
    );
    let evidence = check["exit_code"].as_i64().map_or_else(
        || status.clone(),
        |code| {
            format!(
                "{status} · {}",
                genmubot_client_core::i18n::t("退出码 {0}", &[&code.to_string()])
            )
        },
    );
    detail = detail.child(text(evidence).font(font(k, 12.0, 400.0)).color(color));
    row()
        .key(key)
        .w_full()
        .min_h(32.0)
        .center_y()
        .gap(7.0)
        .px(6.0)
        .child(rune::icon(icon, 14.0).color(color))
        .child(detail)
}

/// Diffs and evidence, opened under the line.
pub(super) fn list(s: &State, m: &Value, k: &Kit) -> El {
    list_with(s, m, k, "changes")
}

/// Same as [`list`], keyed separately for the docked `chat_side` Changes tab so keys never collide
/// when a turn is expanded in both places at once.
pub(super) fn side_list(s: &State, m: &Value, k: &Kit) -> El {
    list_with(s, m, k, "side-changes")
}

fn rollback_preview_card(
    s: &State,
    k: &Kit,
    key: &str,
    task: &str,
    preview: &RollbackPreview,
    off: bool,
) -> El {
    let mut card = col()
        .key(format!("{key}-rollback-preview"))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(8.0)
        .radius(crate::theme::radius::MD)
        .fill(k.c.text_base.alpha(0.04))
        .border(1.0, k.c.border_muted);
    if preview.loading {
        return card.child(
            row()
                .gap(8.0)
                .center_y()
                .child(super::loading(k))
                .child(
                    text(tr("正在检查影响范围…"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                )
                .child(ghost(
                    format!("{key}-rollback-cancel"),
                    tr("取消"),
                    k,
                    |s: &mut State| {
                        s.changes.preview = None;
                    },
                )),
        );
    }
    match &preview.result {
        Some(Ok(val)) => {
            let turns_count = val["affected_turns"]
                .as_array()
                .map(|a| a.len() as u64)
                .or_else(|| val["affected_turns"].as_u64())
                .or_else(|| val["turns"].as_array().map(|a| a.len() as u64))
                .or_else(|| val["turns_affected"].as_u64())
                .or_else(|| val["turn_count"].as_u64())
                .unwrap_or(1);
            let mut conflicts: Vec<&str> = Vec::new();
            for field in ["changed", "missing", "conflicts", "skipped"] {
                if let Some(arr) = val[field].as_array() {
                    for path in arr.iter().filter_map(Value::as_str) {
                        if !path.is_empty() && !conflicts.contains(&path) {
                            conflicts.push(path);
                        }
                    }
                }
            }
            let blocked = val["clean"] == false || !conflicts.is_empty();
            card = card.child(
                text(genmubot_client_core::i18n::t(
                    "将回退 {0} 轮改动",
                    &[&turns_count.to_string()],
                ))
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base),
            );
            if !conflicts.is_empty() {
                card = card.child(
                    text(genmubot_client_core::i18n::t(
                        "以下文件有后续修改冲突：{0}",
                        &[&conflicts.join(&tr("、"))],
                    ))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.warning.fg)
                    .wrap_anywhere(),
                );
            } else if blocked {
                card = card.child(
                    text(tr("当前工作区存在未解决改动，暂无法撤回。"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.warning.fg)
                        .wrap_anywhere(),
                );
            }
            let go_task = task.to_owned();
            card.child(
                row()
                    .gap(8.0)
                    .child(button_off(
                        format!("{key}-rollback-confirm"),
                        tr("确认撤回到此处"),
                        k,
                        off || !s.ready || blocked,
                        move |s: &mut State| {
                            if s.queue_revert_turn_with(&go_task, Vec::new(), true, false) {
                                s.changes.preview = None;
                            }
                        },
                    ))
                    .child(ghost(
                        format!("{key}-rollback-cancel"),
                        tr("取消"),
                        k,
                        |s: &mut State| {
                            s.changes.preview = None;
                        },
                    )),
            )
        }
        Some(Err(err)) => card.child(super::field::field_error(k, err)).child(ghost(
            format!("{key}-rollback-cancel"),
            tr("取消"),
            k,
            |s: &mut State| {
                s.changes.preview = None;
            },
        )),
        None => card,
    }
}

fn list_with(s: &State, m: &Value, k: &Kit, prefix: &str) -> El {
    let task = m["task_id"].as_str().unwrap_or_default().to_owned();
    let key = format!("{prefix}-{task}");
    let (all_reverted, reverted_set) = reverted_info(m);
    let any_reverted = all_reverted || !reverted_set.is_empty();
    let running = matches!(m["task_status"].as_str(), Some("queued" | "running"));
    let can_mutate = !running && m["view_only"] != true;
    let confirm = format!("{key}-confirm");
    let asking = open(s, &confirm);
    let files = m["files"].as_array().map(Vec::as_slice).unwrap_or_default();
    let bot = s.selected.as_deref().unwrap_or_default();
    let skey = scope_key(bot, &task);
    let selected_set = s.changes.selected.get(&skey);
    let revertable_paths: Vec<String> = files
        .iter()
        .filter_map(|f| f["path"].as_str())
        .filter(|p| !p.is_empty() && !all_reverted && !reverted_set.contains(*p))
        .map(str::to_owned)
        .collect();
    let can_select = can_mutate && !revertable_paths.is_empty();
    let selected_paths: Vec<String> = selected_set
        .into_iter()
        .flat_map(|set| set.iter())
        .filter(|p| revertable_paths.iter().any(|rp| rp == *p))
        .cloned()
        .collect();
    let mut list = col().w_full().min_w(0.0).gap(6.0);
    for one in files {
        let p = one["path"].as_str().unwrap_or_default();
        let is_reverted = all_reverted || reverted_set.contains(p);
        let is_selected = selected_set.is_some_and(|set| set.contains(p));
        list = list.child(file(
            s,
            k,
            &key,
            &task,
            one,
            files.len() == 1,
            is_reverted,
            can_select,
            is_selected,
        ));
    }
    if let Some(left) = m["reverted"]["skipped"]
        .as_array()
        .filter(|l| !l.is_empty())
    {
        let names: Vec<&str> = left.iter().filter_map(Value::as_str).collect();
        list = list.child(
            text(genmubot_client_core::i18n::t(
                "之后又改过，没有撤回：{0}",
                &[&names.join(&tr("、"))],
            ))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .wrap_anywhere(),
        );
    }
    let off = !s.ready || s.busy;
    let active_preview = s.changes.preview.as_ref().filter(|p| p.key == skey);
    if !files.is_empty() && can_mutate {
        let mut actions = row().gap(8.0).flex_wrap().center_y();
        let mut has_actions = false;
        if !revertable_paths.is_empty() {
            has_actions = true;
            if asking {
                let ask = toggle(confirm.clone());
                let go_task = task.clone();
                let go_files = selected_paths.clone();
                let go_confirm = confirm.clone();
                let go = move |s: &mut State| {
                    s.edits.remove(&go_confirm);
                    if go_files.is_empty() {
                        s.queue_revert_turn(&go_task);
                    } else {
                        let _ = s.queue_revert_turn_with(&go_task, go_files.clone(), false, false);
                    }
                };
                let confirm_label = if selected_paths.is_empty() {
                    tr("确认撤回")
                } else {
                    genmubot_client_core::i18n::t(
                        "确认撤回 {0} 个文件",
                        &[&selected_paths.len().to_string()],
                    )
                };
                actions = actions
                    .child(button_off(
                        format!("{key}-revert-go"),
                        confirm_label,
                        k,
                        off,
                        go,
                    ))
                    .child(ghost(format!("{key}-revert-cancel"), tr("取消"), k, ask));
            } else {
                let ask = toggle(confirm.clone());
                let label = if !selected_paths.is_empty() {
                    genmubot_client_core::i18n::t(
                        "撤回选中 ({0})",
                        &[&selected_paths.len().to_string()],
                    )
                } else {
                    tr("撤回这些改动")
                };
                actions = actions.child(button_off(format!("{key}-revert"), label, k, off, ask));
            }
        }
        if !revertable_paths.is_empty() && has_later_changes(s, &task) && active_preview.is_none() {
            has_actions = true;
            let preflight_task = task.clone();
            let preflight_key = skey.clone();
            actions = actions.child(button_off(
                format!("{key}-rollback-here"),
                tr("撤回到此处"),
                k,
                off,
                move |s: &mut State| {
                    if s.queue_revert_turn_with(&preflight_task, Vec::new(), true, true) {
                        s.changes.preview = Some(RollbackPreview {
                            key: preflight_key.clone(),
                            loading: true,
                            result: None,
                        });
                    }
                },
            ));
        }
        if any_reverted {
            has_actions = true;
            let reapply_task = task.clone();
            actions = actions.child(button_off(
                format!("{key}-reapply"),
                tr("重新应用"),
                k,
                off,
                move |s: &mut State| {
                    s.queue_reapply_turn(&reapply_task, Vec::new());
                },
            ));
        }
        if has_actions {
            list = list.child(actions);
        }
        if let Some(preview) = active_preview {
            list = list.child(rollback_preview_card(s, k, &key, &task, preview, off));
        }
    }
    let result = &m["result"];
    if let Some(files) = result["delivered"]
        .as_array()
        .filter(|files| !files.is_empty())
    {
        list = list.child(section(k, &tr("交付文件")));
        for file in files {
            list = list.child(super::chat_side::attachment(
                s,
                k,
                file,
                &format!("{key}-delivered"),
            ));
        }
    }
    if let Some(pulls) = result["pulls"].as_array().filter(|pulls| !pulls.is_empty()) {
        list = list.child(section(k, "PR"));
        for item in pulls {
            if let Some(link) = item["url"].as_str() {
                list = list.children(pull(k, &key, link));
                if item["verified"] == true {
                    list = list.children(github_ci(
                        s,
                        k,
                        m["task_id"].as_str().unwrap_or_default(),
                        link,
                    ));
                }
            }
        }
    }
    if let Some(checks) = result["checks"]
        .as_array()
        .filter(|checks| !checks.is_empty())
    {
        list = list.child(section(k, &tr("检查结果")));
        if s.developer {
            for (index, item) in checks.iter().enumerate() {
                list = list.child(check(k, format!("{key}-check-{index}"), item));
            }
        } else {
            let status = failed_checks(result).unwrap_or_else(|| tr("检查通过"));
            list = list.child(ci_line(k, &status));
        }
    }
    list
}

/// The sum of the run's lines added and removed.
fn total(k: &Kit, m: &Value) -> El {
    let files = m["files"].as_array().map(Vec::as_slice).unwrap_or_default();
    if files.is_empty() {
        let mut total = row().gap(8.0);
        for (field, icon) in [
            ("delivered", &panels::icons::FILE_TEXT),
            ("pulls", &icons::GITHUB),
            ("checks", &icons::LIST_CHECKS),
        ] {
            let count = m["result"][field].as_array().map_or(0, Vec::len);
            if count > 0 {
                total = total.child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(rune::icon(icon, 13.0).color(k.c.text_muted))
                        .child(
                            text(count.to_string())
                                .font(font(k, 12.0, 500.0))
                                .color(k.c.text_muted),
                        ),
                );
            }
        }
        return total;
    }
    let added: i64 = files.iter().filter_map(|f| f["added"].as_i64()).sum();
    let removed: i64 = files.iter().filter_map(|f| f["removed"].as_i64()).sum();
    super::diff::counts(k, added, removed)
}

/// Fold retries by exact command only in the summary. Developer details keep every execution.
fn latest_checks(result: &Value) -> impl Iterator<Item = bool> + '_ {
    let mut seen = HashSet::new();
    result["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .filter_map(move |check| {
            let passed = check["passed"].as_bool()?;
            if let Some(cmd) = check["command"].as_str()
                && super::run_steps::can_identify_retry(cmd)
                && !seen.insert(cmd)
            {
                return None;
            }
            Some(passed)
        })
}

fn failed_checks(result: &Value) -> Option<String> {
    let failures = latest_checks(result).filter(|passed| !passed).count();
    (failures > 0)
        .then(|| genmubot_client_core::i18n::t("{0} 项检查未通过", &[&failures.to_string()]))
}

/// Outside developer mode show deliverables, PRs and outcomes without commands or local paths.
pub(super) fn shown<'a>(s: &State, m: &'a Value) -> Option<std::borrow::Cow<'a, Value>> {
    if s.developer {
        return Some(std::borrow::Cow::Borrowed(m));
    }
    let result = &m["result"];
    let some = |field: &str| {
        result[field]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    };
    let checks: Vec<_> = latest_checks(result)
        .map(|passed| serde_json::json!({"passed":passed}))
        .collect();
    (some("delivered") || some("pulls") || !checks.is_empty()).then(|| {
        std::borrow::Cow::Owned(serde_json::json!({
            "task_id": m["task_id"],
            "result": {"delivered": result["delivered"], "pulls": result["pulls"], "checks":checks},
        }))
    })
}

/// The row of the run's reply (or of its steps, with no reply) that carries its changes.
pub(super) fn host<'a>(s: &'a State, task: &Value) -> Option<&'a Value> {
    let task = task.as_str().filter(|id| !id.is_empty())?;
    s.messages
        .iter()
        .filter(|m| {
            m["task_id"].as_str() == Some(task)
                && matches!(m["role"].as_str(), Some("assistant" | "plan"))
                && m["notice"] != true
        })
        .max_by_key(|m| m["activity"].is_object() || m["steps"].is_array())
}

/// The newest turn-changes message in this conversation, if any.
pub(super) fn latest_changes(s: &State) -> Option<&Value> {
    s.messages.iter().rev().find(|m| m["role"] == "changes")
}

fn inline_pulls(s: &State, k: &Kit, key: &str, task: &str, m: &Value) -> Vec<El> {
    let mut items = Vec::new();
    let Some(pulls) = m["result"]["pulls"].as_array() else {
        return items;
    };
    for (idx, item) in pulls.iter().enumerate() {
        if item["verified"] != true {
            continue;
        }
        let Some(url) = item["url"].as_str() else {
            continue;
        };
        if url
            .strip_prefix("https://github.com/")
            .and_then(|rest| rest.split_once("/pull/"))
            .is_none()
        {
            continue;
        }
        let open_url = url.to_owned();
        items.push(
            row()
                .key(format!("{key}-view-pr-{idx}"))
                .role("button")
                .label(tr("查看 PR"))
                .focusable(true)
                .h(24.0)
                .px(8.0)
                .gap(4.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .fill(k.c.text_base.alpha(0.06))
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::PILL)
                .child(rune::icon(&icons::GITHUB, 13.0).color(k.c.text_weak))
                .child(
                    text(tr("查看 PR"))
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_weak),
                )
                .on_press(move |s: &mut State| open_pr_card(s, &open_url)),
        );
        let Some(path) = ci_path(s, task, url) else {
            continue;
        };
        let Some(loaded) = s
            .panel_cache
            .get(&path)
            .filter(|value| value.is_object() && value.get("error").is_none())
        else {
            continue;
        };
        if !preview_is_open(loaded) {
            continue;
        }
        match loaded["preview"]["status"].as_str() {
            Some("ready") => {
                if let Some(head_sha) = loaded["head_sha"].as_str().filter(|sha| !sha.is_empty())
                    && preview_url(&loaded["preview"]).is_some()
                {
                    let read = crate::model::GithubPreviewRead {
                        path: path.clone(),
                        view: s.chat_view,
                        head_sha: head_sha.to_owned(),
                    };
                    let mut btn = row()
                        .key(format!("{key}-inline-preview-{idx}"))
                        .role("button")
                        .label(tr("打开预览"))
                        .focusable(s.ready)
                        .disabled(!s.ready)
                        .h(24.0)
                        .px(8.0)
                        .gap(4.0)
                        .center_y()
                        .radius(crate::theme::radius::PILL)
                        .fill(crate::theme::accent_wash(k, crate::theme::face_fill(k)))
                        .focus_halo(k, crate::theme::radius::PILL)
                        .child(rune::icon(&icons::GLOBE, 13.0).color(k.c.text_accent))
                        .child(
                            text(tr("打开预览"))
                                .font(font(k, 12.0, 500.0))
                                .color(k.c.text_accent),
                        );
                    if s.ready {
                        btn = btn
                            .hover(crate::theme::hover_fill(k))
                            .on_press(move |s: &mut State| dispatch_preview_open(s, &read));
                    } else {
                        btn = btn.opacity(0.45);
                    }
                    items.push(btn);
                }
            }
            Some("pending") => {
                items.push(
                    super::badge::badge(tr("预览构建中"), super::badge::Tone::Warning, k)
                        .key(format!("{key}-inline-preview-{idx}")),
                );
            }
            Some("failed") => {
                items.push(
                    super::badge::badge(tr("预览失败"), super::badge::Tone::Danger, k)
                        .key(format!("{key}-inline-preview-{idx}")),
                );
            }
            _ => {}
        }
    }
    items
}

/// What a turn changed, as other agents' apps note it: on the line with the run's time, or alone
/// when it has none. The second part is the files, unfolded under that line.
pub(super) fn line(s: &State, m: &Value, k: &Kit) -> (El, Option<El>) {
    let task = m["task_id"].as_str().unwrap_or_default().to_owned();
    let key = format!("changes-{task}");
    let opened = open(s, &key);
    let has_files = m["files"].as_array().is_some_and(|files| !files.is_empty());
    let title = title(m);
    let failed = failed_checks(&m["result"]);
    let label = failed
        .as_ref()
        .map_or_else(|| title.clone(), |failed| format!("{title} · {failed}"));
    let mut head = row()
        .key(key.clone())
        .role("button")
        .label(label)
        .expanded(opened)
        .focusable(true)
        .min_h(24.0)
        .min_w(0.0)
        .flex_wrap()
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::XS)
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::XS)
        .child(text(title).font(font(k, 12.0, 400.0)).color(k.c.text_muted))
        .child(total(k, m));
    if let Some(failed) = failed {
        head = head.child(
            row()
                .key(format!("{key}-failure"))
                .gap(3.0)
                .center_y()
                .child(rune::icon(&icons::CIRCLE_ALERT, 13.0).color(k.c.danger.fg))
                .child(text(failed).font(font(k, 12.0, 500.0)).color(k.c.danger.fg)),
        );
    }
    let (all_reverted, reverted_set) = reverted_info(m);
    if all_reverted || !reverted_set.is_empty() {
        head = head.child(
            text(tr("已撤回"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    let press = key.clone();
    let current_check = m["result"]["pulls"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["verified"] == true)
        .and_then(|item| item["url"].as_str())
        .map(str::to_owned);
    let inline = inline_pulls(s, k, &key, &task, m);
    head = head
        .child(disclosure_chevron(k, opened))
        .on_press(move |s: &mut State| {
            toggle(press.clone())(s);
            if !opened
                && let Some(path) = current_check
                    .as_deref()
                    .and_then(|url| ci_path(s, &task, url))
            {
                request_ci(s, &path);
            }
        });
    let side_btn = (s.developer && has_files && !super::island_dock::narrow(s)).then(|| {
        let side_task = m["task_id"].as_str().unwrap_or_default().to_owned();
        row()
            .key(format!("{key}-side"))
            .role("button")
            .label(tr("在侧栏查看"))
            .focusable(true)
            .h(24.0)
            .px(8.0)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .fill(k.c.text_base.alpha(0.06))
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::PILL)
            .child(
                text(tr("在侧栏查看"))
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_weak),
            )
            .on_press(move |s: &mut State| {
                super::chat_side::open_changes_turn(s, &side_task);
            })
    });
    let header = row()
        .key(format!("{key}-wrap"))
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .min_w(0.0)
        .child(head)
        .children(inline)
        .children(side_btn);
    let files = opened.then(|| list(s, m, k).pl(12.0));
    (header, files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn checks_fold_retries_but_keep_all_attempts_inside_developer_details() {
        let mut s = State {
            developer: false,
            ..State::default()
        };
        let change = json!({"task_id":"t", "result":{"checks":[
            {"command":"cargo test","passed":false},
            {"command":"cargo check","passed":false},
            {"command":"cargo test","passed":true}
        ]}});
        let compact = shown(&s, &change).unwrap();
        assert_eq!(
            latest_checks(&compact["result"])
                .filter(|passed| !passed)
                .count(),
            1
        );
        assert!(!compact.to_string().contains("cargo"));
        s.developer = true;
        let full = shown(&s, &change).unwrap();
        assert_eq!(
            latest_checks(&full["result"])
                .filter(|passed| !passed)
                .count(),
            1
        );
        assert_eq!(full["result"]["checks"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn github_preview_click_opens_only_a_freshly_approved_link_for_the_same_revision() {
        const URL: &str = "https://github.com/team/website/pull/17";
        const OLD: &str = "https://preview.example.com/old";
        const FRESH: &str = "https://preview.example.com/fresh";
        let mut state = State {
            ready: true,
            selected: Some("bot".into()),
            boot: json!({"team":{}}),
            ..State::default()
        };
        let path = ci_path(&state, "turn", URL).unwrap();
        state.panel_cache.insert(
            path.clone(),
            json!({"head_sha":"current","preview":{"status":"ready","url":OLD}}),
        );
        let mut runtime = Runtime::new(
            state,
            |s, _| github_ci(s, &crate::theme::kit(false), "turn", URL).unwrap_or_else(col),
            (390.0, 260.0),
            Env::new(false, 1.0),
        );
        runtime.frame(0.0);
        let (x, y) = runtime.find(&format!("{path}-preview")).unwrap();
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(0.0);
        let [Action::ReadGithubPreview(read)] = &runtime.state.actions[..] else {
            panic!("the click must ask for a fresh preview");
        };
        let read = read.clone();
        assert!(runtime.state.panel_cache[&path].is_null());

        let fresh = json!({"head_sha":"current","preview":{"status":"ready","url":FRESH}});
        let mut changed = fresh.clone();
        changed["head_sha"] = json!("changed");
        for answer in [
            Err("PR closed".into()),
            Ok(json!({"head_sha":"current","preview":{"status":"private_repository"}})),
            Ok(json!({"head_sha":"current"})),
            Ok(changed.clone()),
        ] {
            runtime.state.panel_cache.insert(path.clone(), Value::Null);
            assert_eq!(
                github_preview_answered(&mut runtime.state, read.clone(), answer),
                None
            );
        }
        assert_eq!(runtime.state.panel_cache[&path], changed);
        runtime.state.panel_cache.insert(path.clone(), Value::Null);
        assert_eq!(
            github_preview_answered(&mut runtime.state, read.clone(), Ok(fresh.clone())),
            Some(FRESH.into()),
        );
        assert_eq!(
            github_preview_answered(&mut runtime.state, read.clone(), Ok(fresh.clone())),
            None
        );
        runtime.state.panel_cache.insert(path.clone(), Value::Null);
        runtime.state.begin_chat_view();
        assert_eq!(
            github_preview_answered(&mut runtime.state, read, Ok(fresh)),
            None
        );
        assert!(!runtime.state.panel_cache.contains_key(&path));
    }

    #[test]
    fn github_preview_opens_from_its_result_card_and_hides_the_link_without_access() {
        const URL: &str = "https://github.com/org/project/pull/10";
        const LINK: &str =
            "https://preview.example.com/builds/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/";
        let mut state = State {
            ready: true,
            selected: Some("bot".into()),
            boot: json!({"team":{"me":"alice"}}),
            messages: vec![
                json!({"task_id":"turn","role":"user","author":{"user":"alice"}}),
                json!({"task_id":"turn","role":"assistant","result":{"pulls":[{"url":URL,"verified":true}]}}),
            ],
            ..State::default()
        };
        let path = ci_path(&state, "turn", URL).unwrap();
        assert!(path.ends_with("&preview_only=true"));
        let ready = json!({
            "head_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "status":"failed",
            "checks":[{"name":"Unit tests","status":"failed"}],
            "preview":{"status":"ready","url":LINK},
        });
        state.panel_cache.insert(path.clone(), ready.clone());
        let mut runtime = Runtime::new(
            state,
            |s, _| list(s, &s.messages[1], &crate::theme::kit(false)),
            (390.0, 260.0),
            Env::new(false, 1.0),
        );
        let preview = format!("{path}-preview");
        let checks = |rt: &Runtime<State>| {
            rt.elements().iter().any(|element| {
                element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("Unit tests"))
            })
        };
        runtime.frame(0.0);
        assert!(!checks(&runtime));
        let (x, y) = runtime.find(&preview).unwrap();
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(0.0);
        let [Action::ReadGithubPreview(read)] = runtime.state.actions.as_slice() else {
            panic!("opening the preview must revalidate the result");
        };
        let read = read.clone();
        assert_eq!(
            github_preview_answered(&mut runtime.state, read, Ok(ready.clone())).as_deref(),
            Some(LINK)
        );

        runtime.update(|s, _| s.developer = true);
        let checks_path = ci_path(&runtime.state, "turn", URL).unwrap();
        assert_ne!(checks_path, path);
        runtime.frame(0.0);
        assert!(!checks(&runtime));
        runtime.update(|s, _| {
            s.panel_cache.insert(checks_path.clone(), ready.clone());
        });
        runtime.frame(0.0);
        assert!(runtime.find(&format!("{checks_path}-preview")).is_some());
        assert!(checks(&runtime));

        runtime.update(|s, _| {
            s.developer = false;
            s.panel_cache.insert(
                path.clone(),
                json!({"preview":{"status":"private_repository"}}),
            );
        });
        runtime.frame(0.0);
        assert!(runtime.find(&preview).is_none());
        assert!(runtime.elements().iter().any(|element| {
            element.text.as_deref() == Some(tr("预览访问尚未验证").as_str())
        }));

        // Shared team thread allows another member to see and open the preview.
        runtime.update(|s, _| {
            s.boot["team"]["me"] = json!("brian");
            s.thread = None;
            s.panel_cache.insert(path.clone(), ready.clone());
        });
        runtime.frame(0.0);
        assert!(runtime.find(&preview).is_some());
        assert!(runtime.find(&format!("{path}-refresh")).is_some());

        // Private u-* tab keeps another member from seeing the author's preview.
        runtime.update(|s, _| {
            s.thread = Some("u-alice-bot".into());
            s.panel_cache.insert(path.clone(), ready);
        });
        runtime.frame(0.0);
        assert!(runtime.find(&preview).is_none());
        assert!(runtime.find(&format!("{path}-refresh")).is_none());
    }

    #[test]
    fn inline_turn_row_shows_view_pr_and_preview_controls_in_personal_and_shared_team_modes() {
        const URL: &str = "https://github.com/me/site/pull/42";
        const PREVIEW: &str = "https://preview.example.com/pr-42/";

        let mut state = State {
            ready: true,
            selected: Some("bot-1".into()),
            messages: vec![json!({
                "role": "changes",
                "task_id": "t42",
                "result": {
                    "pulls": [
                        {"url": URL, "verified": true},
                        {"url": "https://github.com/me/site/pull/99", "verified": false},
                    ]
                }
            })],
            ..State::default()
        };
        let path = ci_path(&state, "t42", URL).unwrap();
        let ready = json!({
            "state": "OPEN",
            "head_sha": "sha111",
            "preview": {"status": "ready", "url": PREVIEW},
        });
        state.panel_cache.insert(path.clone(), ready.clone());

        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                let changes = s.messages.iter().find(|m| m["role"] == "changes").unwrap();
                let (head, files) = line(s, changes, &k);
                col().w_full().child(head).children(files)
            },
            (720.0, 260.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("changes-t42-view-pr-0").is_some());
        assert!(rt.find("changes-t42-inline-preview-0").is_some());
        assert!(rt.find("changes-t42-view-pr-1").is_none());
        assert!(rt.find("changes-t42-inline-preview-1").is_none());

        let (vx, vy) = rt.find("changes-t42-view-pr-0").unwrap();
        rt.pointer_down(vx, vy);
        rt.pointer_up(vx, vy);
        rt.frame(0.0);
        assert!(
            rt.state
                .connector_widgets
                .reading
                .contains("/project-updates/pull?repo=me%2Fsite&number=42")
        );
        rt.update(|s, _| s.actions.clear());

        let (px, py) = rt.find("changes-t42-inline-preview-0").unwrap();
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        let [Action::ReadGithubPreview(read)] = rt.state.actions.as_slice() else {
            panic!("clicking inline 打开预览 must revalidate head_sha");
        };
        let read = read.clone();
        let mut stale = ready.clone();
        stale["head_sha"] = json!("sha222");
        assert_eq!(
            github_preview_answered(&mut rt.state, read.clone(), Ok(stale)),
            None
        );
        rt.state.panel_cache.insert(path.clone(), Value::Null);
        assert_eq!(
            github_preview_answered(&mut rt.state, read, Ok(ready.clone())).as_deref(),
            Some(PREVIEW)
        );

        // Pending & failed statuses render inline badges; closed/disabled hide inline preview.
        for (status, expected_text) in [
            ("pending", Some(tr("预览构建中"))),
            ("failed", Some(tr("预览失败"))),
            ("disabled", None),
            ("closed", None),
        ] {
            rt.update(|s, _| {
                s.panel_cache.insert(
                    path.clone(),
                    json!({"state": "OPEN", "head_sha": "sha111", "preview": {"status": status}}),
                );
            });
            rt.frame(0.0);
            if let Some(label) = expected_text {
                assert!(rt.find("changes-t42-inline-preview-0").is_some());
                assert!(
                    rt.elements()
                        .iter()
                        .any(|el| el.text.as_deref() == Some(label.as_str())),
                    "{status}"
                );
            } else {
                assert!(
                    rt.find("changes-t42-inline-preview-0").is_none(),
                    "{status}"
                );
            }
        }

        rt.update(|s, _| {
            s.boot = json!({"team": {"me": "brian"}});
            s.thread = None;
            s.messages.insert(
                0,
                json!({"task_id": "t42", "role": "user", "author": {"user": "alice"}}),
            );
            s.panel_cache.insert(path.clone(), ready);
            s.actions.clear();
        });
        rt.frame(0.0);
        assert!(rt.find("changes-t42-inline-preview-0").is_some());
        let (vx, vy) = rt.find("changes-t42-view-pr-0").unwrap();
        rt.pointer_down(vx, vy);
        rt.pointer_up(vx, vy);
        rt.frame(0.0);
        assert!(
            rt.state
                .connector_widgets
                .reading
                .contains("/team/project-updates/pull?repo=me%2Fsite&number=42")
        );
    }

    #[test]
    fn preview_poll_rechecks_links_and_private_authors_without_reindexing_on_ticks() {
        const URL: &str = "https://github.com/team/website/pull/17";
        for versioned in [false, true] {
            super::super::timeline::reset_timeline_index_cache_for_test();
            let stamp = |n| versioned.then_some((1, n));
            let mut s = State {
                ready: true,
                backend_session: Some(1),
                selected: Some("bot".into()),
                thread: Some("u-private".into()),
                boot: json!({"team":{"me":"a"}}),
                chat_ui_fingerprint: stamp(1),
                messages: vec![
                    json!({"role":"user","task_id":"t","author":{"user":"a"}}),
                    json!({"role":"assistant","task_id":"t"}),
                ],
                ..State::default()
            };
            let now = Instant::now();
            let mut tx = rune::Tx::default();
            poll(&mut s, now, &mut tx);
            assert!(s.actions.is_empty());
            s.messages[1]["result"] = json!({"pulls":[{"url":URL,"verified":false}]});
            s.chat_ui_fingerprint = stamp(2);
            poll(&mut s, now, &mut tx);
            assert!(s.actions.is_empty());
            s.messages[1]["result"]["pulls"][0]["verified"] = json!(true);
            s.chat_ui_fingerprint = stamp(3);
            s.boot["team"]["me"] = json!("b");
            poll(&mut s, now, &mut tx);
            assert!(s.actions.is_empty());
            s.boot["team"]["me"] = json!("a");
            poll(&mut s, now, &mut tx);
            assert_eq!(s.actions.len(), 1);
            s.actions.clear();
            let path = ci_path(&s, "t", URL).unwrap();
            s.panel_cache
                .insert(path.clone(), json!({"preview":{"status":"pending"}}));
            ci_answered(&mut s, &path, now);
            let builds = super::super::timeline::timeline_index_build_count();
            assert_eq!(builds, if versioned { 2 } else { 0 });
            poll(&mut s, now + Duration::from_secs(1), &mut tx);
            assert_eq!(builds, super::super::timeline::timeline_index_build_count());
            s.messages[0]["author"]["user"] = json!("b");
            s.chat_ui_fingerprint = stamp(4);
            poll(&mut s, now + Duration::from_secs(9), &mut tx);
            assert!(s.actions.is_empty());
            assert!(!s.preview_polls.pending.contains_key(&path));
            assert!(ci_path(&s, "t", URL).is_none());
            s.messages[0]["task_id"] = json!("other");
            s.chat_ui_fingerprint = stamp(5);
            assert!(ci_path(&s, "t", URL).is_some());
        }
    }

    #[test]
    fn auto_poll_fetches_recent_verified_pr_and_backs_off_while_pending() {
        let read_paths = |actions: &mut Vec<Action>| -> Vec<String> {
            actions
                .drain(..)
                .filter_map(|a| match a {
                    Action::ReadPanel(p) => Some(p),
                    Action::Scoped { action, .. } => match *action {
                        Action::ReadPanel(p) => Some(p),
                        _ => None,
                    },
                    _ => None,
                })
                .collect()
        };
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            messages: (1..=5)
                .map(|i| {
                    json!({
                        "role": "changes",
                        "task_id": format!("t{i}"),
                        "result": {"pulls": [{"url": format!("https://github.com/org/app/pull/{i}"), "verified": true}]}
                    })
                })
                .collect(),
            ..State::default()
        };
        let t0 = Instant::now();
        let mut tx = rune::Tx::default();
        poll(&mut s, t0, &mut tx);
        // Bounded to the 3 most recent verified PRs (t5, t4, t3).
        let initial_reads = read_paths(&mut s.actions);
        assert_eq!(initial_reads.len(), MAX_AUTO_INITIAL_TURNS);
        assert!(initial_reads[0].contains("/turns/t5/"));
        assert!(initial_reads[2].contains("/turns/t3/"));

        // Answer t5 as pending, t4 as ready, t3 as disabled.
        let p5 = initial_reads[0].clone();
        let p4 = initial_reads[1].clone();
        let p3 = initial_reads[2].clone();
        s.panel_cache.insert(
            p5.clone(),
            json!({"state":"OPEN","head_sha":"aaa","preview":{"status":"pending"}}),
        );
        s.panel_cache.insert(
            p4.clone(),
            json!({"state":"OPEN","head_sha":"bbb","preview":{"status":"ready","url":"https://preview.example.com/4"}}),
        );
        s.panel_cache.insert(
            p3.clone(),
            json!({"state":"OPEN","head_sha":"ccc","preview":{"status":"disabled"}}),
        );
        ci_answered(&mut s, &p5, t0);
        ci_answered(&mut s, &p4, t0);
        ci_answered(&mut s, &p3, t0);

        // Before 8s: no poll fired yet.
        poll(&mut s, t0 + Duration::from_secs(7), &mut tx);
        assert!(s.actions.is_empty());

        // At 8s: first pending refresh fires ONLY for p5.
        poll(&mut s, t0 + Duration::from_secs(8), &mut tx);
        assert_eq!(read_paths(&mut s.actions), vec![p5.clone()]);

        // Still pending after reply at t0 + 8s -> next backoff is 15s (due at t0 + 23s).
        let t1 = t0 + Duration::from_secs(8);
        ci_answered(&mut s, &p5, t1);
        poll(&mut s, t1 + Duration::from_secs(14), &mut tx);
        assert!(s.actions.is_empty());
        poll(&mut s, t1 + Duration::from_secs(15), &mut tx);
        assert_eq!(read_paths(&mut s.actions), vec![p5.clone()]);

        // Once status becomes ready, polling stops completely.
        let t2 = t1 + Duration::from_secs(15);
        s.panel_cache.insert(
            p5.clone(),
            json!({"state":"OPEN","head_sha":"aaa","preview":{"status":"ready","url":"https://preview.example.com/5"}}),
        );
        ci_answered(&mut s, &p5, t2);
        poll(&mut s, t2 + Duration::from_secs(60), &mut tx);
        assert!(s.actions.is_empty());
    }

    #[test]
    fn preview_poll_stops_permanently_after_max_pending_polls() {
        let read_paths = |actions: &mut Vec<Action>| -> Vec<String> {
            actions
                .drain(..)
                .filter_map(|a| match a {
                    Action::ReadPanel(p) => Some(p),
                    Action::Scoped { action, .. } => match *action {
                        Action::ReadPanel(p) => Some(p),
                        _ => None,
                    },
                    _ => None,
                })
                .collect()
        };
        let mut s = State {
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            messages: vec![json!({
                "role": "changes",
                "task_id": "t1",
                "result": {"pulls": [{"url": "https://github.com/org/app/pull/1", "verified": true}]}
            })],
            ..State::default()
        };
        let mut now = Instant::now();
        let mut tx = rune::Tx::default();

        poll(&mut s, now, &mut tx);
        let initial = read_paths(&mut s.actions);
        assert_eq!(initial.len(), 1);
        let path = initial[0].clone();
        let pending_reply =
            json!({"state": "OPEN", "head_sha": "aaa", "preview": {"status": "pending"}});
        s.panel_cache.insert(path.clone(), pending_reply.clone());
        ci_answered(&mut s, &path, now);

        for attempt in 0..MAX_PENDING_POLLS {
            now += pending_backoff(attempt);
            poll(&mut s, now, &mut tx);
            assert_eq!(
                read_paths(&mut s.actions),
                vec![path.clone()],
                "expected pending poll #{attempt}"
            );
            s.panel_cache.insert(path.clone(), pending_reply.clone());
            ci_answered(&mut s, &path, now);
        }

        for extra in 0..5 {
            now += Duration::from_secs(60);
            poll(&mut s, now, &mut tx);
            assert!(
                s.actions.is_empty(),
                "polling must stay stopped after MAX_PENDING_POLLS (extra tick {extra})"
            );
        }
    }

    #[test]
    fn diff_interactive_line_click_stages_reply_and_sends_and_side_button_opens_changes_tab() {
        let mut state = State {
            developer: true,
            fixture: true,
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            messages: vec![json!({
                "role": "changes",
                "task_id": "t1",
                "files": [{
                    "path": "src/lib.rs",
                    "added": 1,
                    "removed": 1,
                    "diff": "@@ -10,2 +10,2 @@\n keep\n-old_fn()\n+new_fn()\n"
                }]
            })],
            ..State::default()
        };
        state
            .edits
            .insert("changes-t1".into(), rune::TextEdit::default());
        assert_eq!(
            latest_changes(&state).and_then(|m| m["task_id"].as_str()),
            Some("t1")
        );

        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                let (head, files) = line(s, &s.messages[0], &k);
                col().w_full().child(head).children(files)
            },
            (720.0, 480.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let (sx, sy) = rt.find("changes-t1-side").unwrap();
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(rt.state.chat_side);
        assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Changes);

        // Clicking the added line ("+new_fn()", index 3) opens the inline annotation bar.
        let (lx, ly) = rt.find("changes-t1-src/lib.rs-line-3").unwrap();
        rt.pointer_down(lx, ly);
        rt.pointer_up(lx, ly);
        rt.frame(0.0);
        let note_key = "diff-note-changes-t1-src/lib.rs-11";
        assert!(rt.state.edits.contains_key(note_key));
        assert!(rt.find(&format!("{note_key}-bar")).is_some());

        rt.update(|s, _| {
            s.edits
                .insert(note_key.into(), rune::TextEdit::new("请把这里改成异步调用"));
        });
        rt.settle_all();
        rt.frame(0.0);
        let (bx, by) = rt.find(&format!("{note_key}-send")).unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);

        assert!(!rt.state.edits.contains_key(note_key));
        let sent = rt.state.actions.iter().find_map(|a| match a {
            Action::Send { snapshot, .. } => Some(snapshot),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::Send { snapshot, .. } => Some(snapshot),
                _ => None,
            },
            _ => None,
        });
        let snapshot = sent.expect("submitting diff note must queue a send");
        assert_eq!(snapshot.original_text, "请把这里改成异步调用");
        let reply = snapshot
            .references
            .reply
            .as_ref()
            .expect("send must carry quoted diff line reply");
        assert_eq!(reply.entry, 0);
        assert_eq!(reply.from, crate::composition::ReplyFrom::Selection);
        assert_eq!(reply.name.as_deref(), Some("src/lib.rs:11"));
        assert!(reply.text.contains("+new_fn()"));
    }

    #[test]
    fn submit_diff_note_preserves_unsent_draft_and_never_replaces_editing_turn() {
        // Case 1: Non-empty composer draft must not be clobbered or auto-sent.
        let mut s = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            composer: rune::TextEdit::new("先别发，还有一句话"),
            ..State::default()
        };
        let note_key = "diff-note-changes-t1-src/lib.rs-11";
        s.edits
            .insert(note_key.into(), rune::TextEdit::new("顺便把这里改掉"));

        submit_diff_note(&mut s, note_key, "src/lib.rs:11", "+new_fn()");

        assert!(!s.edits.contains_key(note_key));
        assert!(
            s.actions.is_empty(),
            "non-empty draft must not auto-send diff note"
        );
        assert!(s.composer.text.contains("先别发，还有一句话"));
        assert!(s.composer.text.contains("顺便把这里改掉"));
        assert!(s.composer.focused);
        assert_eq!(
            s.selected_references().reply.and_then(|reply| reply.name),
            Some("src/lib.rs:11".into())
        );

        // Case 2: Active editing_turn (even with empty composer) must not auto-send or emit replaces.
        let mut s2 = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            composer: rune::TextEdit::new(""),
            editing_turn: Some(crate::model::TurnEdit {
                conversation: crate::composition::Conversation::new("bot-1", None),
                task: "turn-orig".into(),
                saved_text: String::new(),
                saved_references: crate::composition::References::default(),
            }),
            ..State::default()
        };
        s2.edits
            .insert(note_key.into(), rune::TextEdit::new("改成非阻塞"));

        submit_diff_note(&mut s2, note_key, "src/lib.rs:11", "+new_fn()");

        assert!(!s2.edits.contains_key(note_key));
        assert!(
            !s2.actions.iter().any(|a| matches!(
                a,
                Action::Send { snapshot, .. } if snapshot.replaces.is_some()
            )),
            "active editing_turn must never emit replaces via submit_diff_note"
        );
        assert!(
            s2.actions.is_empty(),
            "active editing_turn must not auto-send"
        );
        assert_eq!(s2.composer.text, "改成非阻塞");
        assert!(s2.composer.focused);
    }

    #[test]
    fn selective_revert_cumulative_preview_and_reapply_ui_flow() {
        let now_ts = chrono::Utc::now().to_rfc3339();
        let state = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            messages: vec![
                json!({
                    "role": "user",
                    "task_id": "t1",
                    "text": "修复登录超时并添加重试逻辑",
                    "created_at": now_ts
                }),
                json!({
                    "role": "changes",
                    "task_id": "t1",
                    "created_at": now_ts,
                    "files": [
                        {"path": "src/a.rs", "added": 2, "removed": 0},
                        {"path": "src/b.rs", "added": 1, "removed": 1}
                    ]
                }),
                json!({
                    "role": "changes",
                    "task_id": "t2",
                    "files": [
                        {"path": "src/c.rs", "added": 3, "removed": 0},
                        {"path": "src/d.rs", "added": 1, "removed": 0}
                    ],
                    "reverted_files": ["src/c.rs"]
                }),
            ],
            ..State::default()
        };

        assert_eq!(
            turn_prompt_snippet(&state, "t1").as_deref(),
            Some("修复登录超时并添加重试逻辑")
        );
        assert_eq!(
            turn_relative_time(&state, &state.messages[1], "t1").as_deref(),
            Some("刚刚")
        );
        assert!(has_later_changes(&state, "t1"));
        assert!(!has_later_changes(&state, "t2"));

        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .gap(8.0)
                    .child(list(s, &s.messages[1], &k))
                    .child(list(s, &s.messages[2], &k))
            },
            (720.0, 600.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        fn click_key(rt: &mut Runtime<State>, key: &str) {
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        }
        fn unwrap_action(a: &Action) -> &Action {
            match a {
                Action::Scoped { action, .. } => action.as_ref(),
                other => other,
            }
        }

        click_key(&mut rt, "changes-t1-src/a.rs-select");
        let expected_selected_label = genmubot_client_core::i18n::t("撤回选中 ({0})", &["1"]);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(expected_selected_label.as_str()))
        );
        click_key(&mut rt, "changes-t1-revert");
        click_key(&mut rt, "changes-t1-revert-go");
        assert!(
            rt.state.actions.iter().any(|a| matches!(
                unwrap_action(a),
                Action::RevertTurn(rev)
                    if rev.task == "t1"
                        && rev.files == vec!["src/a.rs".to_owned()]
                        && !rev.cumulative
                        && !rev.dry_run
            )),
            "expected selective RevertTurn, actions_len={}, error={:?}",
            rt.state.actions.len(),
            rt.state.error,
        );

        rt.update(|s, _| s.actions.clear());
        click_key(&mut rt, "changes-t1-rollback-here");
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::RevertTurn(rev) if rev.task == "t1" && rev.cumulative && rev.dry_run
        )));

        // Applying a dirty server dry-run response displays affected_turns count + merged changed/missing conflicts and disables confirm.
        rt.update(|s, _| {
            s.actions.clear();
            apply_preview(
                s,
                "bot-1",
                "t1",
                Ok(json!({
                    "ok": true,
                    "dry_run": true,
                    "clean": false,
                    "affected_turns": [
                        {"task_id": "t1", "files": ["src/a.rs", "src/b.rs"]},
                        {"task_id": "t2", "files": ["src/d.rs"]}
                    ],
                    "changed": ["src/c.rs"],
                    "missing": ["src/e.rs"],
                    "files": ["src/a.rs", "src/b.rs", "src/d.rs"]
                })),
            );
        });
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("2")))
        );
        assert!(rt.elements().iter().any(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("src/c.rs") && t.contains("src/e.rs"))
        }));
        click_key(&mut rt, "changes-t1-rollback-confirm");
        assert!(
            rt.state.actions.is_empty(),
            "dirty dry-run preview must keep rollback-confirm disabled"
        );
        assert!(rt.state.changes.preview.is_some());

        // Applying a clean server dry-run response enables confirm and dispatches cumulative revert.
        rt.update(|s, _| {
            s.actions.clear();
            apply_preview(
                s,
                "bot-1",
                "t1",
                Ok(json!({
                    "ok": true,
                    "dry_run": true,
                    "clean": true,
                    "affected_turns": [
                        {"task_id": "t1", "files": ["src/a.rs", "src/b.rs"]},
                        {"task_id": "t2", "files": ["src/d.rs"]}
                    ],
                    "changed": [],
                    "missing": [],
                    "files": ["src/a.rs", "src/b.rs", "src/d.rs"]
                })),
            );
        });
        rt.frame(0.0);
        click_key(&mut rt, "changes-t1-rollback-confirm");
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::RevertTurn(rev) if rev.task == "t1" && rev.cumulative && !rev.dry_run
        )));
        assert!(rt.state.changes.preview.is_none());

        rt.update(|s, _| s.actions.clear());
        click_key(&mut rt, "changes-t2-reapply");
        assert!(rt.state.actions.iter().any(|a| matches!(
            unwrap_action(a),
            Action::ReapplyTurn(reapply) if reapply.task == "t2" && reapply.files.is_empty()
        )));
    }

    #[test]
    fn rollback_here_requires_revertable_files_and_later_unreverted_turn() {
        let mut s_reverted = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            messages: vec![
                json!({
                    "role": "changes",
                    "task_id": "t1",
                    "files": [{"path": "src/a.rs", "added": 1, "removed": 0}],
                    "reverted_files": ["src/a.rs"]
                }),
                json!({
                    "role": "changes",
                    "task_id": "t2",
                    "files": [{"path": "src/b.rs", "added": 1, "removed": 0}]
                }),
            ],
            ..State::default()
        };
        assert!(has_later_changes(&s_reverted, "t1"));
        assert!(!s_reverted.queue_revert_turn_with("", Vec::new(), true, true));
        let mut rt1 = Runtime::new(
            s_reverted,
            |s, _| {
                let k = crate::theme::kit(false);
                list(s, &s.messages[0], &k)
            },
            (720.0, 300.0),
            Env::new(false, 1.0),
        );
        rt1.frame(0.0);
        assert!(
            rt1.find("changes-t1-rollback-here").is_none(),
            "fully reverted turn must not render rollback-here button"
        );

        // Case 2: t1 has un-reverted files, but later turn t2 is fully reverted -> has_later_changes is false.
        let s_later_reverted = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            messages: vec![
                json!({
                    "role": "changes",
                    "task_id": "t1",
                    "files": [{"path": "src/a.rs", "added": 1, "removed": 0}]
                }),
                json!({
                    "role": "changes",
                    "task_id": "t2",
                    "files": [{"path": "src/b.rs", "added": 1, "removed": 0}],
                    "reverted_files": ["src/b.rs"]
                }),
            ],
            ..State::default()
        };
        assert!(!has_later_changes(&s_later_reverted, "t1"));
        let mut rt2 = Runtime::new(
            s_later_reverted,
            |s, _| {
                let k = crate::theme::kit(false);
                list(s, &s.messages[0], &k)
            },
            (720.0, 300.0),
            Env::new(false, 1.0),
        );
        rt2.frame(0.0);
        assert!(
            rt2.find("changes-t1-rollback-here").is_none(),
            "when all later turns are reverted, rollback-here must not render"
        );

        // Case 3: queue_revert_turn_with returns false when busy, so preview is not set.
        let mut busy_state = State {
            developer: true,
            ready: true,
            busy: true,
            backend_session: Some(1),
            selected: Some("bot-1".into()),
            ..State::default()
        };
        assert!(!busy_state.queue_revert_turn_with("t1", Vec::new(), true, true));
        assert!(busy_state.actions.is_empty());
    }

    #[test]
    fn narrow_viewport_hides_view_in_sidebar_button_on_changes_card() {
        let base = |is_narrow: bool| {
            let s = State {
                developer: true,
                ready: true,
                selected: Some("bot-1".into()),
                messages: vec![json!({
                    "role": "changes",
                    "task_id": "t-narrow",
                    "files": [{"path": "src/main.rs", "added": 3, "removed": 1}]
                })],
                ..State::default()
            };
            super::island_dock::measure(
                &s,
                if is_narrow { 420.0 } else { 1280.0 },
                800.0,
                0.0,
                is_narrow,
            );
            s
        };
        let mut wide = Runtime::new(
            base(false),
            |s, _| line(s, &s.messages[0], &crate::theme::kit(false)).0,
            (720.0, 240.0),
            Env::new(false, 1.0),
        );
        wide.frame(0.0);
        assert!(wide.find("changes-t-narrow-side").is_some());

        let mut narrow = Runtime::new(
            base(true),
            |s, _| line(s, &s.messages[0], &crate::theme::kit(false)).0,
            (420.0, 240.0),
            Env::new(false, 1.0),
        );
        narrow.frame(0.0);
        assert!(
            narrow.find("changes-t-narrow-side").is_none(),
            "narrow viewport must hide the side-panel trigger on changes cards"
        );
    }
}
