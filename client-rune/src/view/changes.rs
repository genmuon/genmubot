//! One run's changes, deliverables and recorded check results.
use super::timeline::TimelineIndex;
use super::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

/// Pressing a key of a run's results leaves the keyboard in a message being typed.
fn keeps_typing(key: El) -> El {
    super::icon_key::keeps_typing(key, super::quota::PHONE)
}

fn button_off(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    off: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    keeps_typing(super::button_off(key, caption, k, off, action))
}

fn compact_off(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    off: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    keeps_typing(super::compact_off(key, caption, k, off, action))
}

fn compact_ghost(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    keeps_typing(
        crate::theme::Button::new(caption)
            .compact()
            .variant(rune_kit::ButtonVariant::Ghost)
            .on_press(action)
            .build_wrapped(k)
            .key(key),
    )
}

fn ghost(
    key: impl rune::memo::IntoMemoKey,
    caption: impl Into<String>,
    k: &Kit,
    action: impl Fn(&mut State) + 'static,
) -> El {
    keeps_typing(super::ghost(key, caption, k, action))
}

/// Cap on how many recent verified PRs in a conversation auto-fetch preview status initially.
const MAX_AUTO_INITIAL_TURNS: usize = 3;
/// Cap on automatic background refreshes while a preview is still building (`pending`).
pub(crate) const MAX_PENDING_POLLS: u8 = 12;

/// Gentle backoff (`8s -> 15s -> 30s`) while a PR preview deployment is building.
pub(crate) fn pending_backoff(attempt: u8) -> Duration {
    Duration::from_secs(match attempt {
        0 => 8,
        1 => 15,
        _ => 30,
    })
}

/// Shared pending-preview polling step: `Some(None)` = poll now, `Some(Some(wait))` = wait, `None` = capped.
pub(crate) fn step_preview_poll(
    attempts: &mut u8,
    next_due: &mut Option<Instant>,
    now: Instant,
) -> Option<Option<Duration>> {
    if *attempts >= MAX_PENDING_POLLS {
        return None;
    }
    let due = *next_due.get_or_insert_with(|| now + pending_backoff(*attempts));
    if now < due {
        return Some(Some(due - now));
    }
    *attempts += 1;
    *next_due = None;
    Some(None)
}

pub(crate) fn preview_is_open(result: &Value) -> bool {
    result["state"]
        .as_str()
        .is_none_or(|state| state.eq_ignore_ascii_case("OPEN"))
}

pub(crate) fn preview_is_pending(result: &Value) -> bool {
    result["preview"]["status"] == "pending" && preview_is_open(result)
}

#[derive(Default)]
pub(crate) struct PreviewPolls {
    session: Option<u32>,
    chat_view: u64,
    initiated: HashSet<String>,
    in_flight: HashSet<String>,
    pending: HashMap<String, (u8, Option<Instant>)>,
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
    // All three views share the selection. A new scope needs a fresh confirmation.
    for prefix in ["changes", "side-changes", "normal-changes"] {
        s.edits.remove(&format!("{prefix}-{task}-confirm"));
    }
    let set = s.changes.selected.entry(key.clone()).or_default();
    if !set.remove(path) {
        set.insert(path.to_owned());
        if !task.is_empty() {
            s.edits
                .entry(format!("chat-side-changes-head-{task}-false-folded"))
                .or_default();
        }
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
    for path in m.list("reverted_files").iter().filter_map(Value::as_str) {
        if !path.is_empty() {
            set.insert(path.to_owned());
        }
    }
    for path in m["reverted"]
        .list("reverted")
        .iter()
        .filter_map(Value::as_str)
    {
        if !path.is_empty() {
            set.insert(path.to_owned());
        }
    }
    let files_len = m.list("files").len();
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

pub(super) fn turn_prompt_snippet(prompt: Option<&Value>) -> Option<String> {
    let mut chars = prompt?["text"]
        .as_str()?
        .split_whitespace()
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1);
    let mut snippet: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        snippet.push('…');
    }
    (!snippet.is_empty()).then_some(snippet)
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

pub(super) fn turn_relative_time(m: &Value, prompt: Option<&Value>) -> Option<String> {
    let from_msg = |row: &Value| {
        row["created_at"]
            .as_str()
            .or_else(|| row["timestamp"].as_str())
            .and_then(format_relative_time)
    };
    from_msg(m).or_else(|| prompt.and_then(from_msg))
}

fn open(s: &State, key: &str) -> bool {
    s.edits.contains_key(key)
}

fn toggle(key: String) -> impl Fn(&mut State) + Clone + 'static {
    move |s: &mut State| {
        s.toggle_edit_flag(&key);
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
pub(super) fn diff_interactive(
    s: &State,
    k: &Kit,
    key: &str,
    task: &str,
    path: &str,
    diff_text: &str,
) -> El {
    super::diff::render_card(k, diff_text, |parsed, idx, line, mut shown| {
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
        let side_fold_key = (key.starts_with("side-changes-") && !task.is_empty())
            .then(|| format!("chat-side-changes-head-{task}-false-folded"));
        let annotate =
            genmubot_client_core::i18n::t("在第 {0} 行添加批注", &[&line_no.to_string()]);
        shown = shown
            .key(format!("{key}-line-{idx}"))
            .role("button")
            .label(format!("{path}, {annotate}, {}", line.raw))
            .expanded(is_open)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::XS)
            .cursor(rune::Cursor::Pointer)
            .hover(crate::theme::hover_fill(k))
            .on_press(move |s: &mut State| {
                if s.edits.remove(&toggle_key).is_none() {
                    let mut edit = rune::TextEdit::new("");
                    edit.focused = true;
                    s.edits.insert(toggle_key.clone(), edit);
                    if let Some(fold_key) = &side_fold_key {
                        s.edits.entry(fold_key.clone()).or_default();
                    }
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
                            .min_w(0.0)
                            .gap(6.0)
                            .center_y()
                            .flex_wrap()
                            .justify_end()
                            .child(
                                ghost(
                                    format!("{note_key}-cancel"),
                                    tr("取消"),
                                    k,
                                    move |s: &mut State| {
                                        s.edits.remove(&cancel_key);
                                    },
                                )
                                .min_w(0.0)
                                .shrink(),
                            )
                            .child(
                                button_off(
                                    format!("{note_key}-send"),
                                    tr("发给 Bot 修改"),
                                    k,
                                    !can_send,
                                    move |s: &mut State| {
                                        submit_diff_note(s, &send_key, &send_loc, &excerpt);
                                    },
                                )
                                .min_w(0.0)
                                .shrink(),
                            ),
                    ),
            );
        }
        (shown, after)
    })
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
    let shown = file.str_nonempty("diff");
    let what = if file["change"] == "added" || file.get("before").is_some_and(Value::is_null) {
        Some(tr("新文件"))
    } else if file["change"] == "deleted" || file.get("after").is_some_and(Value::is_null) {
        Some(tr("已删除"))
    } else if file["binary"] == true {
        Some(tr("二进制文件"))
    } else {
        None
    };
    let name = text(path)
        .font(super::code_block::mono(k))
        .color(if is_reverted {
            k.c.text_muted
        } else {
            k.c.text_base
        })
        .grow(1.0)
        .min_w(0.0)
        .truncate_head();
    let mut head = row()
        .key(key.clone())
        .grow(1.0)
        .min_w(0.0)
        .min_h(28.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::XS)
        .help(path.to_owned())
        .child(name);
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
    // The only file of a run has the counts of the line above it.
    if let (false, Some(added), Some(removed)) =
        (only, file["added"].as_i64(), file["removed"].as_i64())
    {
        head = head.child(super::diff::counts(k, added, removed));
    }
    if shown.is_some() {
        head = keeps_typing(head)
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
                    .preserve_focus_on_press(!super::quota::PHONE)
                    .key(format!("{key}-select")),
            )
            .child(head)
    } else {
        head.w_full()
    };
    let mut block = col().w_full().min_w(0.0).gap(4.0).child(header_line);
    if let (true, Some(shown)) = (opened, shown) {
        block = block.child(if s.developer {
            diff_interactive(s, k, &key, task, path, shown)
        } else {
            diff(k, shown)
        });
    }
    block
}

fn title(m: &Value) -> String {
    let files = m["file_count"]
        .as_u64()
        .unwrap_or_else(|| m.list("files").len() as u64);
    if files == 0 {
        tr("本轮结果")
    } else {
        genmubot_client_core::i18n::t("改了 {0} 个文件", &[&files.to_string()])
    }
}

fn section(k: &Kit, name: &str) -> El {
    text(name)
        .font(font(k, 12.0, 600.0))
        .color(k.c.text_muted)
        .px(6.0)
        .pt(4.0)
}

fn open_pr_card(s: &mut State, url: &str) {
    let team_bot = s
        .selected
        .as_deref()
        .map_or_else(|| s.team().is_some(), |id| s.is_team_bot(id));
    let kind = if team_bot { "team-github" } else { "github" };
    super::connector_widget::pull::open_link_with(s, url, kind);
}

fn parse_github_pr(url: &str) -> Option<(&str, &str)> {
    url.strip_prefix("https://github.com/")?
        .split_once("/pull/")
}

fn pull(k: &Kit, key: &str, url: &str) -> Option<El> {
    let (repo, number) = parse_github_pr(url)?;
    let url = url.to_owned();
    let caption = format!("{repo} #{number}");
    let item = keeps_typing(row())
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
        .child(rune::icon(&icons::GITHUB, 14.0).color(k.c.icon_base))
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
        .max_w_full()
        .min_w(0.0)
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
    if s.ready
        && !s.preview_polls.in_flight.contains(path)
        && !s.panel_cache.get(path).is_some_and(Value::is_null)
    {
        s.preview_polls.pending.remove(path);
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
    if s.panel_cache
        .get(path)
        .is_some_and(|v| v.is_object() && preview_is_pending(v))
    {
        let (attempts, due) = s
            .preview_polls
            .pending
            .entry(path.to_owned())
            .or_insert((0, None));
        *due = (*attempts < MAX_PENDING_POLLS).then(|| now + pending_backoff(*attempts));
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
        let Some(task) = message.str_nonempty("task_id") else {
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
        let (attempts, due) = s
            .preview_polls
            .pending
            .entry(path.clone())
            .or_insert((0, None));
        match step_preview_poll(attempts, due, now) {
            Some(None) => {
                s.preview_polls.in_flight.insert(path.clone());
                s.dispatch(Action::ReadPanel(path.clone()));
            }
            Some(Some(wait)) => wake = Some(wake.map_or(wait, |prev| prev.min(wait))),
            None => {}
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
    let link = (preview_is_open(&value) && value["head_sha"].as_str() == Some(&read.head_sha))
        .then(|| preview_url(&value["preview"]))
        .flatten();
    let path = read.path.clone();
    s.panel_cache.insert(read.path, value);
    ci_answered(s, &path, Instant::now());
    link
}

fn release_lines(result: &Value) -> Vec<String> {
    match result["state"].as_str() {
        Some("closed") => vec![tr("PR 已关闭，未合并")],
        Some("merged") => {
            let release = &result["release"];
            let deployment = match release["deployment"].as_str() {
                Some("success") => "部署成功",
                Some("inactive") => "部署已失效",
                Some("failed") => "部署失败",
                Some("pending") => "部署中",
                _ => "部署未确认",
            };
            let verified = release["deployment"] == "success" && release["public_readback"] == true;
            vec![
                tr("PR 已合并"),
                tr(deployment),
                tr(if verified {
                    "托管方已核验公开页面"
                } else {
                    "公开页面未核验"
                }),
            ]
        }
        _ => vec![],
    }
}

fn preview_result(s: &State, k: &Kit, key: &str, path: &str, result: &Value) -> Option<El> {
    if !preview_is_open(result) {
        return None;
    }
    let preview = &result["preview"];
    let message = match preview["status"].as_str()? {
        "ready" => {
            if let Some(head_sha) = result.str_nonempty("head_sha")
                && preview_url(preview).is_some()
            {
                let read = crate::model::GithubPreviewRead {
                    path: path.to_owned(),
                    view: s.chat_view,
                    head_sha: head_sha.to_owned(),
                };
                return Some(
                    compact_off(
                        format!("{key}-preview"),
                        tr("打开预览"),
                        k,
                        !s.ready,
                        move |s| dispatch_preview_open(s, &read),
                    )
                    .self_start(),
                );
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

fn github_ci(s: &State, k: &Kit, key: &str, task: &str, url: &str) -> Option<El> {
    let path = ci_path(s, task, url)?;
    let loaded = s.panel_cache.get(&path);
    let pending = loaded.is_some_and(Value::is_null) || s.preview_polls.in_flight.contains(&path);
    if !s.developer
        && loaded.is_some_and(|value| {
            value.is_object()
                && value.get("error").is_none()
                && !value["preview"].is_object()
                && preview_is_open(value)
        })
    {
        return None;
    }
    let has_loaded = loaded.is_some_and(Value::is_object);
    let refresh_key = format!("{key}-refresh");
    let refresh_off = pending || !s.ready;
    let request = if has_loaded {
        icon_button_off(
            refresh_key,
            tr("刷新"),
            &icons::REFRESH,
            24.0,
            k,
            refresh_off,
            {
                let path = path.clone();
                move |s: &mut State| request_ci(s, &path)
            },
        )
        .self_start()
    } else {
        let label = if s.developer {
            tr("检查结果")
        } else {
            tr("预览")
        };
        compact_off(refresh_key, label, k, refresh_off, {
            let path = path.clone();
            move |s: &mut State| request_ci(s, &path)
        })
        .self_start()
    };
    let mut result = col().gap(3.0).min_w(0.0).px(6.0).child(request);
    if pending && !loaded.is_some_and(Value::is_object) {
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
        if !preview_is_open(loaded) {
            return Some(
                result.children(
                    release_lines(loaded)
                        .iter()
                        .map(|line| ci_line(k, line).role("status")),
                ),
            );
        }
        result = result.children(preview_result(s, k, key, &path, loaded));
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
    let checks = loaded.list("checks").iter();
    let workflows = loaded.list("workflows").iter();
    for item in checks.chain(workflows.clone()) {
        if let Some(name) = item["name"].as_str() {
            result = result.child(ci_line(
                k,
                &format!("{name}\u{2003}{}", ci_status(&item["status"])),
            ));
        }
    }
    for workflow in workflows {
        for job in workflow.list("jobs") {
            let Some(name) = job["name"].as_str() else {
                continue;
            };
            if job["status"] == "failed" {
                result = result.child(ci_line(
                    k,
                    &format!("{name}\u{2003}{}", ci_status(&job["status"])),
                ));
            }
            for step in job.list("failed_steps") {
                if let Some(step) = step["name"].as_str() {
                    result = result.child(ci_line(k, &format!("{name}\u{2003}{step}")));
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
    let cmd_style = super::code_block::mono(k);
    let cmd_min = rune::text::measure(command, &[], cmd_style, None)
        .0
        .ceil()
        .min(96.0);
    let command = text(command)
        .font(cmd_style)
        .color(k.c.text_base)
        .wrap_anywhere();
    let evidence = check["exit_code"].as_i64().map_or_else(
        || status.clone(),
        |code| {
            format!(
                "{status}\u{2003}{}",
                genmubot_client_core::i18n::t("退出码 {0}", &[&code.to_string()])
            )
        },
    );
    // Keep command readable on narrow side panels by allowing long localized evidence to wrap
    // underneath instead of crushing command to zero width.
    let detail = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(command.grow(1.0).min_w(cmd_min))
        .child(
            text(evidence)
                .font(font(k, 12.0, 400.0))
                .color(color)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere(),
        );
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .min_h(32.0)
        .items_start()
        .py(6.0)
        .gap(7.0)
        .px(6.0)
        .child(
            el().h(20.0)
                .center()
                .child(rune::icon(icon, 14.0).color(color)),
        )
        .child(detail)
}

fn listed((list, keys): (El, Option<El>)) -> El {
    list.children(keys)
}

/// Diffs and evidence, opened under the line.
pub(super) fn list(s: &State, m: &Value, k: &Kit) -> El {
    listed(list_with(s, m, k, "changes", true))
}

/// Same as [`list`], keyed separately for the docked `chat_side` Changes tab so keys never collide
/// when a turn is expanded in both places at once. The keys that undo it are apart, for the
/// card's shelf.
pub(super) fn side_list(s: &State, m: &Value, k: &Kit) -> (El, Option<El>) {
    list_with(s, m, k, "side-changes", true)
}

/// Inline changed-files list and unified diffs opened from the normal-mode summary pill.
fn normal_files_list(s: &State, m: &Value, k: &Kit) -> El {
    let task = m["task_id"].as_str().unwrap_or_default();
    listed(list_with(s, m, k, "normal-changes", false)).key(format!("normal-changes-card-{task}"))
}

/// Normal-mode summary pill and its inline changed-files disclosure.
pub(super) fn normal_line(
    s: &State,
    task: &str,
    count: usize,
    raw_changes: Option<&Value>,
    k: &Kit,
) -> (El, Option<El>) {
    let flag = format!("normal-changes-open-{task}");
    let opened = open(s, &flag);
    let label = genmubot_client_core::i18n::t("修改了 {0} 个文件", &[&count.to_string()]);
    let raw_files = raw_changes
        .and_then(|row| row["files"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let (added, removed) = file_totals(raw_files);
    let mut pill = keeps_typing(row())
        .key(format!("normal-changes-{task}"))
        .role("button")
        .label(label.clone())
        .expanded(opened)
        .focusable(true)
        .min_h(24.0)
        .min_w(0.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::XS)
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::XS)
        .child(text(label).font(font(k, 12.0, 400.0)).color(k.c.text_muted));
    if added > 0 || removed > 0 {
        pill = pill.child(super::diff::counts(k, added, removed));
    }
    let pill = pill
        .child(disclosure_chevron(k, opened))
        .on_press(toggle(flag));
    let files = opened
        .then(|| raw_changes.map(|row| normal_files_list(s, row, k)))
        .flatten();
    (pill, files)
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
        .fill(crate::theme::well_fill(k));
    let in_bubble = !key.starts_with("side-changes-");
    let cancel = |compact: bool| {
        if compact {
            compact_ghost(
                format!("{key}-rollback-cancel"),
                tr("取消"),
                k,
                |s: &mut State| {
                    s.changes.preview = None;
                },
            )
        } else {
            ghost(
                format!("{key}-rollback-cancel"),
                tr("取消"),
                k,
                |s: &mut State| {
                    s.changes.preview = None;
                },
            )
        }
    };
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
                .child(cancel(true)),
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
            let confirm_btn = if in_bubble {
                compact_off(
                    format!("{key}-rollback-confirm"),
                    tr("确认撤回到此处"),
                    k,
                    off || !s.ready || blocked,
                    move |s: &mut State| {
                        if s.queue_revert_turn_with(&go_task, Vec::new(), true, false) {
                            s.changes.preview = None;
                        }
                    },
                )
            } else {
                button_off(
                    format!("{key}-rollback-confirm"),
                    tr("确认撤回到此处"),
                    k,
                    off || !s.ready || blocked,
                    move |s: &mut State| {
                        if s.queue_revert_turn_with(&go_task, Vec::new(), true, false) {
                            s.changes.preview = None;
                        }
                    },
                )
            };
            card.child(
                row()
                    .min_w(0.0)
                    .shrink()
                    .flex_wrap()
                    .gap(8.0)
                    .child(cancel(in_bubble))
                    .child(confirm_btn),
            )
        }
        Some(Err(err)) => card
            .child(super::field::field_error(k, err))
            .child(cancel(true).self_start()),
        None => card,
    }
}

fn list_with(
    s: &State,
    m: &Value,
    k: &Kit,
    prefix: &str,
    include_result: bool,
) -> (El, Option<El>) {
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
            .px(6.0)
            .wrap_anywhere(),
        );
    }
    let mut keys = None;
    let off = !s.ready || s.busy;
    let active_preview = s.changes.preview.as_ref().filter(|p| p.key == skey);
    let in_bubble = prefix != "side-changes";
    let action_btn = |btn_key: String, caption: String, press: Box<dyn Fn(&mut State)>| {
        if in_bubble {
            compact_off(btn_key, caption, k, off, press)
        } else {
            button_off(btn_key, caption, k, off, press)
        }
    };
    let cancel_btn = |btn_key: String, press: Box<dyn Fn(&mut State)>| {
        if in_bubble {
            compact_ghost(btn_key, tr("取消"), k, press)
        } else {
            ghost(btn_key, tr("取消"), k, press)
        }
    };
    if !files.is_empty() && can_mutate {
        let mut actions = row()
            .min_w(0.0)
            .shrink()
            .justify_end()
            .gap(8.0)
            .flex_wrap()
            .center_y();
        let mut has_actions = false;
        if active_preview.is_none() {
            if !revertable_paths.is_empty() {
                has_actions = true;
                if asking {
                    let ask = toggle(confirm.clone());
                    let go_task = task.clone();
                    let go_files = selected_paths.clone();
                    let go_confirm = confirm.clone();
                    let go = move |s: &mut State| {
                        s.edits.remove(&go_confirm);
                        s.queue_revert_turn_with(&go_task, go_files.clone(), false, false);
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
                        // Not under a double click on the key these replace.
                        .child(action_btn(
                            format!("{key}-revert-go"),
                            confirm_label,
                            Box::new(go),
                        ))
                        .child(cancel_btn(format!("{key}-revert-cancel"), Box::new(ask)));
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
                    actions =
                        actions.child(action_btn(format!("{key}-revert"), label, Box::new(ask)));
                }
            }
            if !asking && !revertable_paths.is_empty() && has_later_changes(s, &task) {
                has_actions = true;
                let preflight_task = task.clone();
                let preflight_key = skey.clone();
                actions = actions.child(action_btn(
                    format!("{key}-rollback-here"),
                    tr("撤回到此处"),
                    Box::new(move |s: &mut State| {
                        if s.queue_revert_turn_with(&preflight_task, Vec::new(), true, true) {
                            if !preflight_task.is_empty() {
                                s.edits
                                    .entry(format!(
                                        "chat-side-changes-head-{preflight_task}-false-folded"
                                    ))
                                    .or_default();
                            }
                            s.changes.preview = Some(RollbackPreview {
                                key: preflight_key.clone(),
                                loading: true,
                                result: None,
                            });
                        }
                    }),
                ));
            }
            if !asking && any_reverted {
                has_actions = true;
                let reapply_task = task.clone();
                let reapply_confirm = confirm.clone();
                let reapply_skey = skey.clone();
                actions = actions.child(action_btn(
                    format!("{key}-reapply"),
                    tr("重新应用"),
                    Box::new(move |s: &mut State| {
                        s.edits.remove(&reapply_confirm);
                        if s.changes
                            .preview
                            .as_ref()
                            .is_some_and(|p| p.key == reapply_skey)
                        {
                            s.changes.preview = None;
                        }
                        s.queue_reapply_turn(&reapply_task, Vec::new());
                    }),
                ));
            }
        }
        if has_actions {
            keys = Some(actions);
        }
        if let Some(preview) = active_preview {
            list = list.child(rollback_preview_card(s, k, &key, &task, preview, off));
        }
    }
    if include_result {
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
            for (index, item) in pulls.iter().enumerate() {
                if let Some(link) = item["url"].as_str() {
                    list = list.children(pull(k, &key, link));
                    if item["verified"] == true {
                        list = list.children(github_ci(
                            s,
                            k,
                            &format!("{key}-ci-{index}"),
                            &task,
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
    }
    (list, keys)
}

fn file_totals(files: &[Value]) -> (i64, i64) {
    let added = files.iter().filter_map(|f| f["added"].as_i64()).sum();
    let removed = files.iter().filter_map(|f| f["removed"].as_i64()).sum();
    (added, removed)
}

/// The sum of the run's lines added and removed.
pub(super) fn total(k: &Kit, m: &Value) -> El {
    let files = m["files"].as_array().map(Vec::as_slice).unwrap_or_default();
    if files.is_empty() {
        let mut total = row().gap(8.0);
        for (field, icon) in [
            ("delivered", &panels::icons::FILE_TEXT),
            ("pulls", &icons::GITHUB),
            ("checks", &icons::LIST_CHECKS),
        ] {
            let count = if field == "checks" {
                latest_checks(&m["result"]).count()
            } else {
                m["result"].list(field).len()
            };
            if count > 0 {
                total = total.child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(rune::icon(icon, 14.0).color(k.c.icon_base))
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
    let (added, removed) = file_totals(files);
    super::diff::counts(k, added, removed)
}

/// Fold retries by exact command only in the summary. Developer details keep every execution.
fn latest_checks(result: &Value) -> impl Iterator<Item = bool> + '_ {
    let mut seen = HashSet::new();
    result.list("checks").iter().rev().filter_map(move |check| {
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

/// Reference scan for the indexed task owner.
#[cfg(test)]
pub(super) fn host<'a>(s: &'a State, task: &Value) -> Option<&'a Value> {
    let task = task.as_nonempty_str()?;
    s.messages
        .iter()
        .filter(|m| {
            m["task_id"].as_str() == Some(task)
                && matches!(m["role"].as_str(), Some("assistant" | "plan"))
                && m["notice"] != true
        })
        .max_by_key(|m| m["activity"].is_object() || m["steps"].is_array())
}

pub(super) fn has_results(m: &Value) -> bool {
    !m.list("files").is_empty()
        || ["delivered", "pulls", "checks"]
            .iter()
            .any(|field| !m["result"].list(field).is_empty())
}

/// Include check-only and PR-only turns. Historical disclosures stay attached to their task
/// when a new result arrives. The newest turn starts open and folds once it becomes history.
pub(super) fn side_turns(s: &State) -> impl Iterator<Item = (&Value, String, bool)> {
    s.messages
        .iter()
        .rev()
        .filter(|m| m["role"] == "changes" && has_results(m))
        .enumerate()
        .map(|(idx, m)| {
            let latest = idx == 0;
            let key = match m.str_nonempty("task_id") {
                Some(task) => format!("chat-side-changes-head-{task}-{latest}"),
                None => format!("chat-side-changes-head-{idx}"),
            };
            (m, key, latest)
        })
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
        if parse_github_pr(url).is_none() {
            continue;
        }
        let open_url = url.to_owned();
        items.push(
            keeps_typing(row())
                .key(format!("{key}-view-pr-{idx}"))
                .role("button")
                .label(tr("查看 PR"))
                .focusable(true)
                .min_h(24.0)
                .py(3.0)
                .max_w_full()
                .min_w(0.0)
                .px(10.0)
                .gap(4.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .fill(k.c.text_base.alpha(0.06))
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::PILL)
                .child(rune::icon(&icons::GITHUB, 13.0).color(k.c.icon_base))
                .child(
                    text(tr("查看 PR"))
                        .min_w(0.0)
                        .shrink()
                        .wrap_anywhere()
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
            items.extend(
                release_lines(loaded)
                    .iter()
                    .map(|line| ci_line(k, line).role("status")),
            );
            continue;
        }
        match loaded["preview"]["status"].as_str() {
            Some("ready") => {
                if let Some(head_sha) = loaded.str_nonempty("head_sha")
                    && preview_url(&loaded["preview"]).is_some()
                {
                    let read = crate::model::GithubPreviewRead {
                        path: path.clone(),
                        view: s.chat_view,
                        head_sha: head_sha.to_owned(),
                    };
                    let mut btn = keeps_typing(row())
                        .key(format!("{key}-inline-preview-{idx}"))
                        .role("button")
                        .label(tr("打开预览"))
                        .focusable(s.ready)
                        .disabled(!s.ready)
                        .min_h(24.0)
                        .py(3.0)
                        .max_w_full()
                        .min_w(0.0)
                        .px(10.0)
                        .gap(4.0)
                        .center_y()
                        .radius(crate::theme::radius::PILL)
                        .fill(crate::theme::accent_wash(k, crate::theme::face_fill(k)))
                        .focus_halo(k, crate::theme::radius::PILL)
                        .child(rune::icon(&icons::GLOBE, 13.0).color(k.c.text_accent))
                        .child(
                            text(tr("打开预览"))
                                .min_w(0.0)
                                .shrink()
                                .wrap_anywhere()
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
                        .max_w_full()
                        .key(format!("{key}-inline-preview-{idx}")),
                );
            }
            Some("failed") => {
                items.push(
                    super::badge::badge(tr("预览失败"), super::badge::Tone::Danger, k)
                        .max_w_full()
                        .key(format!("{key}-inline-preview-{idx}")),
                );
            }
            Some("private_repository" | "unverified_link" | "unavailable") => {
                items.extend(preview_result(s, k, key, &path, loaded));
            }
            _ => {}
        }
    }
    items
}

/// Compact wrapping result strip inside a reply bubble: summary pill that opens the
/// side panel for full diffs, checks and undo, failed check alert, and inline verified
/// PR/preview links.
pub(super) fn bubble_strip(s: &State, m: &Value, k: &Kit) -> Option<El> {
    if !has_results(m) {
        return None;
    }
    let task = m["task_id"].as_str().unwrap_or_default().to_owned();
    let key = format!("bubble-changes-{task}");
    let raw_files = m.list("files");
    let file_count = m["file_count"].as_u64().unwrap_or(raw_files.len() as u64);
    let shown_normal = (!s.developer).then(|| shown(s, m)).flatten();
    let prefer_normal_files = !s.developer && shown_normal.is_none() && file_count > 0;
    let summary_label = if s.developer {
        title(m)
    } else if shown_normal.is_some() {
        tr("本轮结果")
    } else {
        genmubot_client_core::i18n::t("修改了 {0} 个文件", &[&file_count.to_string()])
    };
    let summary_total = if let Some(ref normal) = shown_normal {
        total(k, normal)
    } else {
        total(k, m)
    };
    let icon = if file_count > 0 && (s.developer || prefer_normal_files) {
        &icons::CODE
    } else {
        &icons::LIST_CHECKS
    };
    let open_task = task.clone();
    let open_pill = keeps_typing(row())
        .key(format!("{key}-open"))
        .role("button")
        .label(summary_label.clone())
        .focusable(true)
        .min_h(24.0)
        .py(3.0)
        .max_w_full()
        .min_w(0.0)
        .px(10.0)
        .gap(5.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .fill(k.c.text_base.alpha(0.06))
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::PILL)
        .child(rune::icon(icon, 13.0).color(k.c.icon_base).a11y_hidden())
        .child(
            text(summary_label)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere()
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_weak),
        )
        .child(summary_total)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            super::chat_side::open_turn_changes(s, &open_task, prefer_normal_files, tx);
        });
    // Not the full width: what the reply remembered shares its line.
    let mut strip = row()
        .key(key.clone())
        .max_w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(open_pill);
    if let Some(failed) = failed_checks(&m["result"]) {
        let fail_task = task.clone();
        strip = strip.child(
            keeps_typing(row())
                .key(format!("{key}-failure"))
                .role("button")
                .label(failed.clone())
                .focusable(true)
                .min_h(24.0)
                .py(3.0)
                .max_w_full()
                .min_w(0.0)
                .px(10.0)
                .gap(4.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .fill(k.c.danger.bg)
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::PILL)
                .child(
                    rune::icon(&icons::CIRCLE_ALERT, 13.0)
                        .color(k.c.danger.fg)
                        .a11y_hidden(),
                )
                .child(
                    text(failed)
                        .min_w(0.0)
                        .shrink()
                        .wrap_anywhere()
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.danger.fg),
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    super::chat_side::open_turn_changes(s, &fail_task, false, tx);
                }),
        );
    }
    strip = strip.children(inline_pulls(s, k, &key, &task, m));
    // Undoing and reapplying live with the code itself, in the Code tab.
    let (all_reverted, reverted_set) = reverted_info(m);
    if s.developer && !raw_files.is_empty() && (all_reverted || !reverted_set.is_empty()) {
        strip = strip.child(
            text(tr("已撤回"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    Some(strip)
}

/// A turn's changes as one key of the overview's quiet line. It opens the Code tab where
/// there is one; elsewhere (a phone, a room, normal mode) the details unfold under the turn.
pub(super) fn line(s: &State, m: &Value, k: &Kit) -> (El, Option<El>) {
    let task = m["task_id"].as_str().unwrap_or_default().to_owned();
    let key = format!("changes-{task}");
    let to_tab = super::chat_side::can_show_changes(s) && !super::island_dock::narrow(s);
    let opened = !to_tab && open(s, &key);
    let title = title(m);
    let failed = failed_checks(&m["result"]);
    let label = failed
        .as_ref()
        .map_or_else(|| title.clone(), |failed| format!("{title}, {failed}"));
    // The lines alone keep a turn's facts on one line in the narrow panel.
    let by_lines = to_tab
        && m.list("files")
            .iter()
            .any(|f| f["added"].as_i64() > Some(0) || f["removed"].as_i64() > Some(0));
    let summary = row()
        .min_w(0.0)
        .min_h(24.0)
        .gap(6.0)
        .center_y()
        .child(if by_lines {
            rune::icon(&icons::CODE, 13.0)
                .color(k.c.icon_base)
                .a11y_hidden()
        } else {
            text(title.clone())
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere()
        })
        .child(total(k, m))
        .child(disclosure_chevron(k, opened));
    let mut head = keeps_typing(row().flex_wrap().center_y())
        .key(key.clone())
        .role("button")
        .label(label)
        .help(title)
        .focusable(true)
        .min_w(0.0)
        .px(6.0)
        .gap(6.0)
        .radius(crate::theme::radius::XS)
        .hover(crate::theme::hover_fill(k))
        .focus_halo(k, crate::theme::radius::XS)
        .child(summary);
    if !to_tab {
        head = head.expanded(opened);
    }
    if let Some(failed) = failed {
        head = head.child(
            row()
                .key(format!("{key}-failure"))
                .min_w(0.0)
                .gap(3.0)
                .center_y()
                .child(rune::icon(&icons::CIRCLE_ALERT, 13.0).color(k.c.danger.fg))
                .child(
                    text(failed)
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.danger.fg)
                        .min_w(0.0)
                        .shrink()
                        .wrap_anywhere(),
                ),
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
    let current_check = m["result"]
        .list("pulls")
        .iter()
        .find(|item| item["verified"] == true)
        .and_then(|item| item["url"].as_str())
        .map(str::to_owned);
    let inline = (!opened).then(|| inline_pulls(s, k, &key, &task, m));
    head = head.on_press(move |s: &mut State, tx: &mut rune::Tx| {
        if to_tab {
            super::chat_side::open_changes_turn(s, &task, tx);
            return;
        }
        toggle(key.clone())(s);
        if !opened
            && let Some(path) = current_check
                .as_deref()
                .and_then(|url| ci_path(s, &task, url))
        {
            request_ci(s, &path);
        }
    });
    let header = row()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .min_w(0.0)
        .child(head)
        .children(inline.into_iter().flatten());
    let files = opened.then(|| list(s, m, k));
    (header, files)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod narrow_side_layout_tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn narrow_side_panel_check_and_diff_note_never_crush_command_or_overflow() {
        let mut s = State {
            ready: true,
            developer: true,
            ..State::default()
        };
        let note_key = "diff-note-side-changes-t2-src/money.rs-11";
        s.edits
            .insert(note_key.into(), rune::TextEdit::new("Bitte runden"));
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                // 180pt forces `command` + `evidence` to wrap on narrow/localized side panels.
                let chk = check(
                    &k,
                    "side-changes-t2-check-0".into(),
                    &json!({"command": "cargo test --workspace", "passed": false, "exit_code": 101}),
                );
                let diff = diff_interactive(
                    s,
                    &k,
                    "side-changes-t2-src/money.rs",
                    "t2",
                    "src/money.rs",
                    "@@ -10,3 +10,4 @@\n fn format_currency_with_very_long_signature(amount: i64, precision: usize) -> String {\n-    format!(\"{amount}\")\n+    format!(\"{amount:.2}\")\n }\n",
                );
                col()
                    .w_full()
                    .child(col().w(180.0).min_w(0.0).gap(8.0).child(chk).child(diff))
            },
            (280.0, 600.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let els = rt.elements();
        let cmd = els
            .iter()
            .find(|e| e.text.as_deref() == Some("cargo test --workspace"))
            .expect("command text rendered");
        assert!(
            cmd.rect[2] >= 90.0,
            "command width collapsed to {:?}",
            cmd.rect
        );
        let check_row = rt.presented("side-changes-t2-check-0").unwrap().0;
        for e in els
            .iter()
            .filter(|e| e.path.contains("side-changes-t2-check-0"))
        {
            assert!(
                e.rect[0] + e.rect[2] <= check_row[0] + check_row[2] + 0.5,
                "check child overflowed row: {:?} vs {:?}",
                e.rect,
                check_row
            );
        }
        let bar = rt.presented(&format!("{note_key}-bar")).unwrap().0;
        assert!(
            bar[2] <= 180.5,
            "diff note bar exceeded visible 180pt card width: {bar:?}"
        );
        for suffix in ["input", "send", "cancel"] {
            let item = rt.presented(&format!("{note_key}-{suffix}")).unwrap().0;
            assert!(
                item[0] + item[2] <= 180.5,
                "{note_key}-{suffix} overflowed card width: {item:?}"
            );
        }
    }
}
