//! One PR as a 3-tab review workbench card over the window: what a PR's row in the GitHub widget
//! opens, in place of a browser. Read afresh from `/project-updates/pull` each time it opens;
//! GitHub's own page stays one key away in the header.
use super::*;
use crate::view::badge::{Tone, badge};
use crate::view::timeline::approvals::label as muted;
use crate::view::{diff, reader};
use genmubot_client_core::i18n::t;
use std::collections::{HashMap, HashSet};

pub(crate) const CARD: &str = "pull-card";
pub(crate) const BOT_MENU: &str = "pull-handoff-bots";
const REVIEW_BODY_KEY: &str = "pull-review-body";
const INLINE_BODY_KEY: &str = "pull-inline-body";
const THREAD_REPLY_KEY: &str = "pull-thread-reply";
/// A pull request put away with what was written on it.
pub(super) type Draft = (Pull, Vec<(&'static str, rune::TextEdit)>);
const MAX_HANDOFF_QUOTE_BYTES: usize = 6000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PullTab {
    #[default]
    Discussion,
    Files,
    Checks,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MergeMethod {
    #[default]
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Squash => "Squash",
            Self::Merge => "Merge",
            Self::Rebase => "Rebase",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteKind {
    Comment,
    ThreadReply,
    InlineComment,
    Review,
    Merge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InlineTarget {
    path: String,
    line: u32,
    side: &'static str,
    excerpt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPreviewOpen {
    head_sha: String,
    wait_for_fresh: bool,
}

pub(crate) struct Pull {
    /// The widget it came from, `github` or `team-github`, whose connector reads it.
    pub(super) kind: &'static str,
    pub(super) repo: String,
    number: u64,
    private: bool,
    external_fallback: bool,
    return_panel: Option<String>,
    tab: PullTab,
    /// Number of `/pull/files` pages requested so far (0 until user opens the Files tab).
    files_pages: u32,
    /// File paths collapsed by the user on the Files tab.
    collapsed_files: HashSet<String>,
    /// Active inline-comment target when the user clicks a diff line.
    inline_target: Option<InlineTarget>,
    /// Active review thread reply target: `(thread_id, root_comment_id)`.
    replying_thread: Option<(String, u64)>,
    /// Inline confirmation state for merging this PR.
    confirm_merge: bool,
    merge_method: MergeMethod,
    /// Pending write dispatched from this card instance, if any.
    pending_write: Option<WriteKind>,
    /// Confirmation message from the latest successful write.
    write_status: Option<String>,
    /// Server refusal from the latest failed write.
    write_error: Option<String>,
    /// Automatic background polls sent while this PR's preview is `pending`.
    preview_polls: u8,
    /// When the next automatic preview poll is due while `pending`.
    preview_next_due: Option<std::time::Instant>,
    /// Click-time `head_sha` revalidation waiting on a fresh `/pull/preview` reply.
    pending_preview_open: Option<PendingPreviewOpen>,
    handing: Option<(&'static str, bool)>,
}

impl Pull {
    fn new(
        kind: &'static str,
        repo: String,
        number: u64,
        private: bool,
        external_fallback: bool,
    ) -> Self {
        Self {
            kind,
            repo,
            number,
            private,
            external_fallback,
            return_panel: None,
            tab: PullTab::Discussion,
            files_pages: 0,
            collapsed_files: HashSet::new(),
            inline_target: None,
            replying_thread: None,
            confirm_merge: false,
            merge_method: MergeMethod::Squash,
            pending_write: None,
            write_status: None,
            write_error: None,
            preview_polls: 0,
            preview_next_due: None,
            pending_preview_open: None,
            handing: None,
        }
    }

    pub(crate) fn reset_preview(&mut self) {
        self.pending_preview_open = None;
        self.preview_next_due = None;
        self.preview_polls = 0;
    }
}

/// A path that reads a PR's card detail. Kept distinct from `/pull/files?` and `/pull/preview?`
/// so a 404 on sub-routes never triggers the legacy `no_card` fallback in `connector_widget::fetch`.
pub(super) fn reads(path: &str) -> bool {
    super::route(path).1.starts_with("/project-updates/pull?")
}

/// A path that reads a PR's changed files / diffs.
pub(super) fn files_reads(path: &str) -> bool {
    super::route(path)
        .1
        .starts_with("/project-updates/pull/files?")
}

/// A path that reads a PR's live web preview status.
pub(super) fn preview_reads(path: &str) -> bool {
    super::route(path)
        .1
        .starts_with("/project-updates/pull/preview?")
}

/// A PR write route (review, comment, merge) answered via `connector_widget::answer`.
pub(super) fn writes(path: &str) -> bool {
    matches!(
        super::route(path).1,
        "/project-updates/pull/review"
            | "/project-updates/pull/comment"
            | "/project-updates/pull/merge"
    )
}

fn writing(s: &State) -> bool {
    s.connector_widgets.reading.iter().any(|path| writes(path))
}

fn is_read_only_team(s: &State, pull: &Pull) -> bool {
    super::team(pull.kind)
        && s.islands
            .iter()
            .find(|item| item["kind"] == "team-github")
            .is_some_and(super::read_only)
}

/// Whether the current user can perform GitHub write operations (comment, review, merge) on `pull`.
/// Requires developer mode; true for personal `github`, true for `team-github` admins, and strictly
/// false for non-admin (`read_only`) `team-github` members.
pub(crate) fn can_write(s: &State, pull: &Pull) -> bool {
    if !s.developer {
        return false;
    }
    if !super::team(pull.kind) {
        return true;
    }
    s.hooks.session().is_team_admin(s) && !is_read_only_team(s, pull)
}

fn page(pull: &Pull, private: bool) -> String {
    github_page(&format!("/{}/pull/{}", pull.repo, pull.number), private)
}

/// The open PR's page on GitHub.
pub(crate) fn link(s: &State) -> Option<String> {
    let pull = s.connector_widgets.pull.as_ref()?;
    Some(page(pull, pull.private))
}

/// A main server without the card route keeps the widget's legacy fallback. A clicked PR link
/// stays in the card and can report the failure there.
pub(super) fn missing(s: &mut State, asked: &str) {
    s.connector_widgets.no_card[super::route(asked).0] = true;
    let Some(pull) = s
        .connector_widgets
        .pull
        .as_ref()
        .filter(|pull| path(pull) == asked)
    else {
        return;
    };
    if !pull.external_fallback {
        s.panel_cache
            .insert(asked.to_owned(), json!({"error": tr("无法读取 PR。")}));
        return;
    }
    let url = page(pull, pull.private);
    if s.panel.as_deref() == Some(CARD) {
        close(s);
    } else {
        s.connector_widgets.pull = None;
    }
    s.dispatch(Action::OpenUrl(url));
}

pub(super) fn path(pull: &Pull) -> String {
    let repo: String = url::form_urlencoded::byte_serialize(pull.repo.as_bytes()).collect();
    super::at(
        pull.kind,
        &format!("/project-updates/pull?repo={repo}&number={}", pull.number),
    )
}

pub(super) fn files_path(kind: &str, repo: &str, number: u64, page: u32) -> String {
    let repo: String = url::form_urlencoded::byte_serialize(repo.as_bytes()).collect();
    super::at(
        kind,
        &format!("/project-updates/pull/files?repo={repo}&number={number}&page={page}"),
    )
}

pub(super) fn preview_path(kind: &str, repo: &str, number: u64) -> String {
    let repo: String = url::form_urlencoded::byte_serialize(repo.as_bytes()).collect();
    super::at(
        kind,
        &format!("/project-updates/pull/preview?repo={repo}&number={number}"),
    )
}

pub(super) fn write_path(kind: &str, action: &str) -> String {
    super::at(kind, &format!("/project-updates/pull/{action}"))
}

/// Every path the open PR card wants read (its detail, open-PR preview, plus any loaded pages of `/files`).
pub(super) fn reading(s: &State) -> Vec<String> {
    let Some(pull) = s.connector_widgets.pull.as_ref() else {
        return Vec::new();
    };
    let detail_path = path(pull);
    let mut paths = Vec::with_capacity(2 + pull.files_pages as usize);
    paths.push(detail_path.clone());
    if s.panel.as_deref() == Some(CARD) && s.panel_cache.get(&detail_path).is_some_and(is_open) {
        paths.push(preview_path(pull.kind, &pull.repo, pull.number));
    }
    for p in 1..=pull.files_pages {
        paths.push(files_path(pull.kind, &pull.repo, pull.number, p));
    }
    paths
}

/// A row was pressed. Its PR opens here when the row is the GitHub widget's own; a Bot's widget
/// cannot ask for this, and any other row answers false. So does every row on a main server
/// without the card: the row then opens its address on GitHub.
pub(crate) fn open(s: &mut State, id: &str, pull: &Value) -> bool {
    let item = s.islands.iter().find(|item| item["id"] == id);
    let own = item
        .and_then(super::kind)
        .filter(|kind| super::app(kind) == "github");
    let (Some(repo), Some(number)) = (pull["repo"].as_str(), pull["number"].as_u64()) else {
        return false;
    };
    let Some(kind) = own else {
        return false;
    };
    if item.is_some_and(super::read_only)
        && !s
            .panel_cache
            .get(super::TEAM_FEED)
            .is_some_and(|feed| super::team_project_visible(feed, repo))
    {
        // Swallow a stale widget row after its repository disappeared instead of following its URL.
        return true;
    }
    if s.connector_widgets.no_card[super::slot(kind)]
        || !crate::view::repositories::valid_repo(repo)
    {
        return false;
    }
    show(
        s,
        Pull::new(
            kind,
            repo.to_owned(),
            number,
            pull["private"] == true,
            !super::team(kind),
        ),
    );
    true
}

#[cfg(test)]
fn linked_pull(address: &str) -> Option<Pull> {
    linked_pull_for(address, "github")
}

fn linked_pull_for(address: &str, kind: &'static str) -> Option<Pull> {
    let url = url::Url::parse(address).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !matches!(url.host_str(), Some("github.com" | "www.github.com"))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    // A dragged private PR carries the widget's GitHub login URL and its relative return path.
    let return_to = url
        .query_pairs()
        .find_map(|(key, value)| (url.path() == "/login" && key == "return_to").then_some(value));
    let path = return_to.as_deref().unwrap_or(url.path());
    let (repo, number) = path
        .strip_prefix('/')?
        .trim_end_matches('/')
        .split_once("/pull/")?;
    if !crate::view::repositories::valid_repo(repo) || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = number.parse().ok().filter(|number| *number > 0)?;
    Some(Pull::new(
        kind,
        repo.to_owned(),
        number,
        return_to.is_some(),
        false,
    ))
}

pub(super) fn open_reference(
    s: &mut State,
    kind: &'static str,
    address: &str,
    shared: bool,
) -> bool {
    let Some(pull) = linked_pull_for(address, kind) else {
        return false;
    };
    if s.connector_widgets.no_card[super::slot(kind)]
        || (shared
            && !s
                .panel_cache
                .get(super::TEAM_FEED)
                .is_some_and(|feed| super::team_project_visible(feed, &pull.repo)))
    {
        return false;
    }
    show(s, pull);
    true
}

pub(crate) fn open_link(s: &mut State, url: &str) -> bool {
    open_link_with(s, url, "github")
}

pub(crate) fn open_link_with(s: &mut State, url: &str, kind: &'static str) -> bool {
    let Some(pull) = linked_pull_for(url, kind) else {
        return false;
    };
    show(s, pull);
    true
}

/// Takes the card away and keeps what was written on it. Returns the panel it was opened over.
fn put_away(s: &mut State) -> Option<String> {
    let words: Vec<_> = [REVIEW_BODY_KEY, INLINE_BODY_KEY, THREAD_REPLY_KEY]
        .into_iter()
        .filter_map(|key| Some((key, s.edits.remove(key)?)))
        .filter(|(_, words)| !words.text.trim().is_empty())
        .collect();
    let mut pull = s.connector_widgets.pull.take()?;
    let over = pull.return_panel.take();
    if !words.is_empty() {
        s.connector_widgets.pull_drafts.push((pull, words));
    }
    over
}

fn show(s: &mut State, mut pull: Pull) {
    let again = s.panel.as_deref() == Some(CARD);
    let over = put_away(s);
    let detail_path = path(&pull);
    let drafts = &mut s.connector_widgets.pull_drafts;
    if let Some(i) = drafts
        .iter()
        .position(|(kept, _)| path(kept) == detail_path)
    {
        // Back to the tab, line or thread the words belong to.
        let (kept, words) = drafts.remove(i);
        s.edits
            .extend(words.into_iter().map(|(key, words)| (key.into(), words)));
        pull = Pull {
            tab: kept.tab,
            files_pages: kept.files_pages,
            collapsed_files: kept.collapsed_files,
            inline_target: kept.inline_target,
            replying_thread: kept.replying_thread,
            pending_write: kept.pending_write,
            write_error: kept.write_error,
            ..pull
        };
    }
    pull.return_panel = if again { over } else { s.panel.take() };
    let preview = preview_path(pull.kind, &pull.repo, pull.number);
    let files_prefix = {
        let repo: String = url::form_urlencoded::byte_serialize(pull.repo.as_bytes()).collect();
        super::at(
            pull.kind,
            &format!(
                "/project-updates/pull/files?repo={repo}&number={}&",
                pull.number
            ),
        )
    };
    s.panel_cache
        .retain(|key, _| key != &detail_path && key != &preview && !key.starts_with(&files_prefix));
    s.connector_widgets.pull = Some(pull);
    crate::view::popout::show(s, CARD);
    super::read(s);
}

/// An account or permission change must not keep a copy of the active editor.
pub(super) fn forget(s: &mut State) {
    for key in [REVIEW_BODY_KEY, INLINE_BODY_KEY, THREAD_REPLY_KEY] {
        s.edits.remove(key);
    }
    let closed = s.connector_widgets.pull.take();
    if s.panel.as_deref() == Some(CARD) {
        s.panel = closed.and_then(|card| card.return_panel);
    }
}

pub(crate) fn close(s: &mut State) {
    s.panel = put_away(s);
}

fn close_to_chat(s: &mut State) {
    if s.popouts.has_panel() && !s.fixture {
        crate::desktop::return_to_window();
    }
    put_away(s);
    s.panel = None;
}

fn send_write(s: &mut State, write_kind: WriteKind, action: &str, body: Value) {
    if !s.ready || writing(s) {
        return;
    }
    let Some(pull) = s.connector_widgets.pull.as_ref() else {
        return;
    };
    if !can_write(s, pull) {
        return;
    }
    let path = write_path(pull.kind, action);
    // Only one is out at a time: an answer that never came is not this one's.
    for (kept, _) in &mut s.connector_widgets.pull_drafts {
        kept.pending_write = None;
    }
    if let Some(pull) = s.connector_widgets.pull.as_mut() {
        pull.pending_write = Some(write_kind);
        pull.write_error = None;
        pull.write_status = None;
    }
    s.connector_widgets.reading.insert(path.clone());
    s.dispatch(Action::ConnectorWrite(path, body));
}

/// Handles replies from `POST .../project-updates/pull/{review,comment,merge}`.
pub(super) fn wrote(s: &mut State, route_path: &str, reply: Result<Value, String>) {
    let (slot, _) = super::route(route_path);
    let kind = ["github", "team-github"][slot];
    let pending = s
        .connector_widgets
        .pull
        .as_mut()
        .filter(|pull| super::slot(pull.kind) == slot)
        .and_then(|pull| pull.pending_write.take());
    let Some(write_kind) = pending else {
        let drafts = &mut s.connector_widgets.pull_drafts;
        if let Some(i) = drafts
            .iter()
            .position(|(kept, _)| kept.pending_write.is_some() && super::slot(kept.kind) == slot)
        {
            // Its card was put away since: answered as if it were open, then put away again with
            // the words that are left.
            let (kept, words) = drafts.remove(i);
            let open = s.connector_widgets.pull.replace(kept);
            let edits = std::mem::take(&mut s.edits);
            s.edits
                .extend(words.into_iter().map(|(key, words)| (key.into(), words)));
            wrote(s, route_path, reply);
            put_away(s);
            s.connector_widgets.pull = open;
            s.edits = edits;
        } else if reply.as_ref().is_ok_and(|value| value["ok"] == true) {
            super::refresh_feed(s, kind);
        }
        return;
    };
    let value = match reply {
        Ok(value) => value,
        Err(error) => {
            if let Some(pull) = s.connector_widgets.pull.as_mut() {
                pull.write_error = Some(error);
                pull.write_status = None;
            }
            return;
        }
    };
    if value["ok"] != true {
        let error = value["error"]
            .as_str()
            .filter(|msg| !msg.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| tr("操作失败。"));
        if let Some(pull) = s.connector_widgets.pull.as_mut() {
            pull.write_error = Some(error);
            pull.write_status = None;
        }
        return;
    }
    match write_kind {
        WriteKind::Comment | WriteKind::Review => {
            s.edits.remove(REVIEW_BODY_KEY);
        }
        WriteKind::ThreadReply => {
            s.edits.remove(THREAD_REPLY_KEY);
            if let Some(pull) = s.connector_widgets.pull.as_mut() {
                pull.replying_thread = None;
            }
        }
        WriteKind::InlineComment => {
            s.edits.remove(INLINE_BODY_KEY);
            if let Some(pull) = s.connector_widgets.pull.as_mut() {
                pull.inline_target = None;
            }
        }
        WriteKind::Merge => {
            if let Some(pull) = s.connector_widgets.pull.as_mut() {
                pull.confirm_merge = false;
            }
        }
    }
    let status = match write_kind {
        WriteKind::Comment | WriteKind::ThreadReply | WriteKind::InlineComment => {
            tr("评论已发布。")
        }
        WriteKind::Review => tr("审阅已提交。"),
        WriteKind::Merge => tr("PR 已合并。"),
    };
    let paths = s.connector_widgets.pull.as_mut().map(|pull| {
        pull.write_error = None;
        pull.write_status = Some(status);
        pull.preview_polls = 0;
        pull.preview_next_due = None;
        pull.pending_preview_open = None;
        (path(pull), preview_path(pull.kind, &pull.repo, pull.number))
    });
    if let Some((detail_path, preview)) = paths {
        s.panel_cache.remove(&detail_path);
        s.panel_cache.remove(&preview);
    }
    super::refresh_feed(s, kind);
}

fn preview_is_open(preview_data: &Value) -> bool {
    preview_data["state"]
        .as_str()
        .is_none_or(|state| state.eq_ignore_ascii_case("OPEN"))
}

fn preview_is_pending(preview_data: &Value) -> bool {
    preview_data["preview"]["status"] == "pending" && preview_is_open(preview_data)
}

fn request_preview_open(s: &mut State, expected_sha: String) {
    if !s.ready || s.panel.as_deref() != Some(CARD) {
        return;
    }
    let Some(preview) = s.connector_widgets.pull.as_ref().and_then(|pull| {
        pull.pending_preview_open
            .is_none()
            .then(|| preview_path(pull.kind, &pull.repo, pull.number))
    }) else {
        return;
    };
    if s.panel_cache
        .get(&preview)
        .and_then(|value| value["head_sha"].as_str())
        != Some(expected_sha.as_str())
    {
        if let Some(pull) = s.connector_widgets.pull.as_mut() {
            pull.write_error = Some(tr("PR 有新的提交，预览已更新，请重新打开预览。"));
        }
        return;
    }
    let wait_for_fresh = s.connector_widgets.reading.contains(&preview);
    if let Some(pull) = s.connector_widgets.pull.as_mut() {
        pull.write_error = None;
        pull.pending_preview_open = Some(PendingPreviewOpen {
            head_sha: expected_sha,
            wait_for_fresh,
        });
    }
    if !wait_for_fresh {
        s.connector_widgets.reading.insert(preview.clone());
        s.dispatch(Action::ReadPanel(preview));
    }
}

/// Handles replies from `GET .../project-updates/pull/preview`.
pub(super) fn preview_answered(s: &mut State, route_path: String, reply: Result<Value, String>) {
    let matches_open = s
        .connector_widgets
        .pull
        .as_ref()
        .is_some_and(|pull| preview_path(pull.kind, &pull.repo, pull.number) == route_path);
    if matches_open
        && s.connector_widgets
            .pull
            .as_ref()
            .and_then(|pull| pull.pending_preview_open.as_ref())
            .is_some_and(|pending| pending.wait_for_fresh)
    {
        if let Some(pull) = s.connector_widgets.pull.as_mut()
            && let Some(pending) = pull.pending_preview_open.as_mut()
        {
            pending.wait_for_fresh = false;
        }
        if s.ready && s.panel.as_deref() == Some(CARD) {
            s.connector_widgets.reading.insert(route_path.clone());
            s.dispatch(Action::ReadPanel(route_path));
        } else if let Some(pull) = s.connector_widgets.pull.as_mut() {
            pull.pending_preview_open = None;
        }
        return;
    }
    let pending_open = if matches_open {
        s.connector_widgets
            .pull
            .as_mut()
            .and_then(|pull| pull.pending_preview_open.take())
    } else {
        None
    };
    match &reply {
        Ok(value) => {
            s.panel_cache.insert(route_path.clone(), value.clone());
        }
        Err(error) => {
            if pending_open.is_some() {
                s.error = Some(error.clone());
            }
            if pending_open.is_some()
                || !s
                    .panel_cache
                    .get(&route_path)
                    .is_some_and(|old| old["error"].is_null())
            {
                s.panel_cache
                    .insert(route_path.clone(), json!({"error": error}));
            }
        }
    }
    if matches_open && let Some(pull) = s.connector_widgets.pull.as_mut() {
        if let Ok(value) = &reply
            && preview_is_pending(value)
            && pull.preview_polls < crate::view::changes::MAX_PENDING_POLLS
        {
            pull.preview_next_due = Some(
                std::time::Instant::now()
                    + crate::view::changes::pending_backoff(pull.preview_polls),
            );
        } else {
            pull.preview_next_due = None;
        }
    }
    if let Some(pending) = pending_open
        && s.panel.as_deref() == Some(CARD)
        && s.ready
        && let Ok(value) = reply
    {
        let is_open = value["state"]
            .as_str()
            .is_some_and(|state| state.eq_ignore_ascii_case("OPEN"));
        let sha_matches = value["head_sha"].as_str() == Some(pending.head_sha.as_str());
        if !is_open {
            if let Some(pull) = s.connector_widgets.pull.as_mut() {
                pull.write_error = Some(tr("此 PR 已关闭或合并，预览不可用。"));
            }
        } else if !sha_matches {
            if let Some(pull) = s.connector_widgets.pull.as_mut() {
                pull.write_error = Some(tr("PR 有新的提交，预览已更新，请重新打开预览。"));
            }
        } else if let Some(url) = crate::view::changes::preview_url(&value["preview"]) {
            if let Some(pull) = s.connector_widgets.pull.as_mut() {
                pull.write_error = None;
            }
            s.dispatch(Action::OpenUrl(url));
        } else if let Some(pull) = s.connector_widgets.pull.as_mut() {
            pull.write_error = Some(tr("当前没有可用的预览链接。"));
        }
    }
}

/// Auto-fetches and gently polls `/pull/preview` while an open PR card is showing and `pending`.
pub(crate) fn poll_preview(s: &mut State, now: std::time::Instant, tx: &mut rune::Tx) {
    if !s.ready || s.fixture || s.panel.as_deref() != Some(CARD) {
        return;
    }
    let Some((kind, repo, number, detail_path)) = s
        .connector_widgets
        .pull
        .as_ref()
        .map(|pull| (pull.kind, pull.repo.clone(), pull.number, path(pull)))
    else {
        return;
    };
    if !s.panel_cache.get(&detail_path).is_some_and(is_open) {
        return;
    }
    let preview = preview_path(kind, &repo, number);
    if s.connector_widgets.reading.contains(&preview) {
        return;
    }
    if !s.panel_cache.contains_key(&preview) {
        s.connector_widgets.reading.insert(preview.clone());
        s.dispatch(Action::ReadPanel(preview));
        return;
    }
    let Some(cached) = s.panel_cache.get(&preview) else {
        return;
    };
    if !preview_is_pending(cached) {
        return;
    }
    let Some(pull) = s.connector_widgets.pull.as_mut() else {
        return;
    };
    if pull.preview_polls >= crate::view::changes::MAX_PENDING_POLLS {
        return;
    }
    let due = *pull
        .preview_next_due
        .get_or_insert_with(|| now + crate::view::changes::pending_backoff(pull.preview_polls));
    if now >= due {
        pull.preview_polls += 1;
        pull.preview_next_due = None;
        s.connector_widgets.reading.insert(preview.clone());
        s.dispatch(Action::ReadPanel(preview));
    } else {
        tx.wake_after(due - now);
    }
}

/// GitHub's hidden notes are not for reading.
fn shown(words: &str) -> String {
    let mut out = String::new();
    let mut rest = words;
    while let Some((before, after)) = rest.split_once("<!--") {
        out.push_str(before);
        rest = after.split_once("-->").map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    out.trim().to_owned()
}

fn sheet(k: &Kit) -> El {
    crate::theme::raise_on(k, col(), crate::theme::face_fill(k))
        .w_full()
        .px(12.0)
        .py(8.0)
        .radius(crate::theme::radius::MD)
}

fn section_heading(k: &Kit, label: &str) -> El {
    text(tr(label))
        .font(font(k, 12.0, 600.0))
        .color(k.c.text_muted)
        .pt(2.0)
}

fn at(value: &Value) -> String {
    value
        .as_str()
        .and_then(when)
        .map(|at| at.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// A person's GitHub face, round: the picture the server fetched, or their initial.
fn portrait(s: &State, k: &Kit, pull: &Value, login: &str, size: f32) -> El {
    let round = crate::theme::radius::PILL;
    let base = el()
        .size(size, size)
        .radius(round)
        .clip_rounded(round)
        .fill(crate::theme::mix_oklab(
            crate::theme::lifted_fill(k),
            k.c.bg_accent,
            0.14,
        ))
        .a11y_hidden();
    let key = format!("github-face:{login}");
    let mut images = s.artwork.borrow_mut();
    if !images.contains_key(&key)
        && let Some(cache) = &s.images
        && let Some(bytes) = pull["avatars"][login].as_str().and_then(picture)
    {
        crate::art::make_room(&mut images, &key);
        images.insert(key.clone(), cache.load(bytes));
    }
    match images.get(&key) {
        Some(image) => base.pixels_fit(image.pixels(), rune::SurfaceFit::Fill),
        None => base.center().child(
            text(login.chars().take(1).collect::<String>().to_uppercase())
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_accent),
        ),
    }
}

/// The bytes of a face, when they are a picture this app draws.
fn picture(encoded: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};
    matches!(image::guess_format(&bytes).ok()?, Png | Jpeg | WebP | Gif).then_some(bytes)
}

/// Who said it, with their face, and when.
fn byline(s: &State, k: &Kit, pull: &Value, login: &str, when: String) -> El {
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(portrait(s, k, pull, login, 24.0))
        .child(
            text(login.to_owned())
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
                .max_lines(1),
        )
        .child(muted(when, k))
}

fn failed_check_names(pull_data: &Value) -> Vec<String> {
    pull_data
        .list("checks")
        .iter()
        .filter(|check| check["status"] == "failed")
        .filter_map(|check| check["name"].as_str())
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

fn target_bot(s: &State, pull_data: &Value) -> Option<(String, Option<String>)> {
    let is_help = |id: &str| {
        s.bots
            .iter()
            .any(|b| b["id"] == id && b["special"] == "cat")
    };
    if let Some(tracker) = super::tracked_bot(pull_data)
        && let Some(bot_id) = tracker.str_nonempty("bot_id")
        && !is_help(bot_id)
    {
        let thread_id = tracker.str_nonempty("thread_id").map(str::to_owned);
        return Some((bot_id.to_owned(), thread_id));
    }
    if let Some(selected) = s
        .selected
        .as_deref()
        .filter(|id| !id.is_empty() && !is_help(id))
    {
        return Some((selected.to_owned(), s.thread.clone()));
    }
    s.work_bots()
        .find(|bot| bot["main"] == true)
        .or_else(|| s.work_bots().next())
        .and_then(|bot| bot["id"].as_str())
        .filter(|id| !id.is_empty())
        .map(|id| (id.to_owned(), None))
}

fn target_handoff_bot(
    s: &State,
    pull: &Pull,
    pull_data: &Value,
) -> Option<(String, Option<String>)> {
    if !is_read_only_team(s, pull) {
        return target_bot(s, pull_data);
    }
    let allowed = handoff_bots(s, pull);
    if allowed.is_empty() {
        return None;
    }
    if let Some(selected) = s.selected.as_deref()
        && allowed.iter().any(|(id, _)| *id == selected)
    {
        return Some((selected.to_owned(), s.thread.clone()));
    }
    s.work_bots()
        .find(|bot| bot["main"] == true && !bot["team"].is_object() && !bot["members"].is_array())
        .and_then(|bot| bot["id"].as_str())
        .filter(|id| !id.is_empty())
        .or_else(|| allowed.first().map(|(id, _)| *id))
        .map(|id| (id.to_owned(), None))
}

fn can_handoff(s: &State, pull: &Pull, pull_data: &Value) -> bool {
    target_handoff_bot(s, pull, pull_data).is_some()
}

fn build_pr_summary(pull: &Pull, pull_data: &Value, private: bool, failed: &[String]) -> String {
    let subject = pull_data["subject"].as_str().unwrap_or("");
    let url = page(pull, private);
    let head = pull_data["head"].as_str().unwrap_or("");
    let base = pull_data["base"].as_str().unwrap_or("");
    let mut lines = vec![format!("PR #{} {subject}", pull.number), url];
    if !head.is_empty() && !base.is_empty() {
        lines.push(format!("{head} → {base}"));
    }
    if !failed.is_empty() {
        lines.push(format!("{}: {}", tr("失败检查"), failed.join(", ")));
    }
    lines.join("\n")
}

fn handoff_to_bot(
    s: &mut State,
    bot_id: &str,
    thread_id: Option<&str>,
    quote_name: String,
    quote_text: String,
    prompt: String,
) {
    if !s.allow_chat_texts(&[&quote_text, &quote_name, &prompt]) {
        return;
    }
    close_to_chat(s);
    s.select_bot_and_thread(bot_id, thread_id);
    if s.selected.as_deref() != Some(bot_id) {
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

/// The Bots this card's PR can go to: the team's from the team widget (except read-only team
/// members, who hand off to their own personal Bots), the owner's own from theirs, so a private
/// repository never lands in a team chat; never a room.
fn handoff_bots<'a>(s: &'a State, pull: &Pull) -> Vec<(&'a str, &'a str)> {
    let team = super::team(pull.kind) && !is_read_only_team(s, pull);
    s.work_bots()
        .filter(|bot| bot["team"].is_object() == team && !bot["members"].is_array())
        .filter_map(|bot| {
            let id = bot.str_nonempty("id")?;
            let name = bot.str_nonempty("name");
            Some((id, name.unwrap_or(id)))
        })
        .collect()
}

fn handoff_button(
    s: &State,
    k: &Kit,
    pull: &Pull,
    (key, fix_checks): (&'static str, bool),
) -> Option<El> {
    if handoff_bots(s, pull).is_empty() {
        return None;
    }
    let label = if fix_checks {
        "交给 Bot 修失败检查"
    } else {
        "交给 Bot 处理"
    };
    let open =
        s.panel.as_deref() == Some(BOT_MENU) && pull.handing.is_some_and(|(at, _)| at == key);
    s.motion.mark_mounted_anchor(key);
    Some(
        super::super::panels::small_primary(k, key, label, !s.ready, move |s| {
            open_bot_menu(s, key, fix_checks)
        })
        .role("button")
        .expanded(open)
        .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
            s.motion.record_anchor(key, rect);
            tx.live_only();
        }),
    )
}

pub(crate) fn open_bot_menu(s: &mut State, key: &'static str, fix_checks: bool) {
    let Some(card) = s.connector_widgets.pull.as_mut() else {
        return;
    };
    card.handing = Some((key, fix_checks));
    s.menu_at = None;
    s.menu_over = s.panel.take().filter(|panel| panel == CARD);
    s.panel = Some(BOT_MENU.into());
}

/// The key the Bots menu hangs from.
pub(crate) fn bot_menu_anchor(s: &State) -> Option<String> {
    let (key, _) = s.connector_widgets.pull.as_ref()?.handing?;
    Some(key.to_owned())
}

/// The Bots a PR can be handed to; choosing one takes the PR to its chat.
pub(crate) fn bot_menu(s: &State) -> Option<super::super::menu::Menu> {
    let pull = s.connector_widgets.pull.as_ref()?;
    let (_, fix_checks) = pull.handing?;
    let pull_data = s.panel_cache.get(&path(pull))?;
    let private = pull_data["private"].as_bool().unwrap_or(pull.private);
    let failed = if fix_checks {
        failed_check_names(pull_data)
    } else {
        Vec::new()
    };
    let quote_name = format!("{} #{}", pull.repo, pull.number);
    let quote_text = build_pr_summary(pull, pull_data, private, &failed);
    let prompt = if fix_checks {
        tr("请排查并修复这个 PR 失败的检查项。")
    } else {
        tr("请检查并处理这个 PR。")
    };
    let (usual, usual_thread) = target_handoff_bot(s, pull, pull_data).unzip();
    let mut list = super::super::menu::Menu::new(240.0);
    for (id, name) in handoff_bots(s, pull) {
        let usual = usual.as_deref() == Some(id);
        // The usual Bot goes on in the chat it was in; another starts in its main chat.
        let thread = usual.then(|| usual_thread.clone().flatten()).flatten();
        let (bot, quote_name, quote_text, prompt) = (
            id.to_owned(),
            quote_name.clone(),
            quote_text.clone(),
            prompt.clone(),
        );
        list = list
            .item(
                format!("pull-handoff-to-{id}"),
                name,
                move |s: &mut State| {
                    close_bot_menu(s);
                    handoff_to_bot(
                        s,
                        &bot,
                        thread.as_deref(),
                        quote_name.clone(),
                        quote_text.clone(),
                        prompt.clone(),
                    );
                },
            )
            .checked(usual);
    }
    Some(list)
}

/// The Bots menu closes back to the card under it.
pub(crate) fn close_bot_menu(s: &mut State) {
    s.menu_at = None;
    s.panel = s.menu_over.take();
    if let Some(card) = s.connector_widgets.pull.as_mut() {
        card.handing = None;
    }
}

fn multiline_editor(
    k: &Kit,
    (edit_key, element_key): (&'static str, &'static str),
    (label, placeholder): (&str, &str),
    max_lines: usize,
    draft: &rune::TextEdit,
    disabled: bool,
) -> El {
    rune_kit::TextArea::new(draft)
        .label(tr(label))
        .placeholder(tr(placeholder))
        .width(None)
        .auto_grow(2, max_lines)
        .disabled(disabled)
        .on_edit(move |s: &mut State| s.edit_mut(edit_key))
        .on_key(move |s: &mut State, event, _| {
            if event.key != rune::Key::Enter || event.mods.cmd || event.mods.ctrl {
                return false;
            }
            s.edit_mut(edit_key).insert("\n");
            true
        })
        .build(k)
        .key(element_key)
        .w_full()
}

fn is_open(pull_data: &Value) -> bool {
    if let Some(state) = pull_data["state"].as_str() {
        return state.eq_ignore_ascii_case("OPEN");
    }
    pull_data["labels"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item["label"].as_str())
        .is_some_and(|label| matches!(mark(label), Mark::Open | Mark::Draft))
}

fn is_open_non_draft(pull_data: &Value) -> bool {
    pull_data["labels"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item["label"].as_str())
        .is_some_and(|label| mark(label) == Mark::Open)
}

/// Which Bot follows this PR, and the key to its chat. Handing the PR to a Bot is the key at the
/// end of the tab row ([`tabs_bar`]).
fn tracking_bar(k: &Kit, pull_data: &Value) -> Option<El> {
    let tracker = super::tracked_bot(pull_data)?;
    let mut bar = row()
        .key("pull-tracking-bar")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap();
    let bot_id = tracker["bot_id"].as_str().unwrap_or("").to_owned();
    let bot_name = tracker["bot_name"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Bot");
    let thread_id = tracker.str_nonempty("thread_id").map(str::to_owned);
    let active = tracker["following"] == true || tracker["working"] == true;
    let caption = if active {
        t("由 {0} 自动跟进中", &[bot_name])
    } else {
        t("由 {0} 负责", &[bot_name])
    };
    bar = bar.child(
        row()
            .grow(1.0)
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(rune::icon(&super::super::panels::icons::BOT, 14.0).color(k.c.text_accent))
            .child(
                text(caption)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .wrap_anywhere(),
            ),
    );
    if !bot_id.is_empty() {
        let jump = crate::theme::Button::new(tr("跳到对话"))
            .variant(rune_kit::ButtonVariant::Neutral)
            .control_size(rune_kit::ControlSize::Small)
            .on_press_tx(move |s, tx| {
                close_to_chat(s);
                s.select_bot_and_thread(&bot_id, thread_id.as_deref());
                conversation::type_next(s, tx);
            });
        bar = bar.child(row().child(jump.build(k).key("pull-jump-thread")));
    }
    Some(sheet(k).child(bar))
}

fn tabs_bar(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> El {
    let files_count = pull_data["files"].as_u64().unwrap_or(0);
    let checks_count = pull_data.list("checks").len();
    let files_label = if files_count > 0 {
        format!("{} ({files_count})", tr("改动文件"))
    } else {
        tr("改动文件")
    };
    let checks_label = if checks_count > 0 {
        format!("{} ({checks_count})", tr("检查"))
    } else {
        tr("检查")
    };
    const STRIP: &str = "pull-card-tabs";
    let win_w = crate::view::island_dock::window_width(s);
    let pane_w = s.popouts.width.get().unwrap_or_else(|| {
        crate::view::card_window::frame(s, CARD, [win_w, 760.0], crate::theme::zoom(s))
            .map_or(win_w, |[_, _, w, _]| w)
    });
    let iconic = pane_w < 300.0 + (s.font_size - 14.0).max(0.0) * 10.0;
    let mut strip = super::super::tabs::choices(k, STRIP, "PR 视图");
    for (tab, key, label, glyph) in [
        (
            PullTab::Discussion,
            "pull-tab-discussion",
            tr("讨论"),
            &icons::REPLY,
        ),
        (
            PullTab::Files,
            "pull-tab-files",
            files_label,
            &super::super::panels::icons::FILE_TEXT,
        ),
        (
            PullTab::Checks,
            "pull-tab-checks",
            checks_label,
            &super::super::panels::icons::SHIELD_CHECK,
        ),
    ] {
        strip = strip.child(super::super::tabs::named(
            s,
            k,
            STRIP,
            key,
            &label,
            glyph,
            iconic,
            pull.tab == tab,
            false,
            move |s: &mut State| {
                if let Some(card) = s.connector_widgets.pull.as_mut() {
                    card.tab = tab;
                    if tab == PullTab::Files && card.files_pages == 0 {
                        card.files_pages = 1;
                    }
                }
                if tab == PullTab::Files {
                    super::read(s);
                }
            },
        ));
    }
    let fix_checks = pull.tab == PullTab::Checks && !failed_check_names(pull_data).is_empty();
    row()
        .w_full()
        .pl(20.0)
        .pr(16.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .child(strip.shrink())
        .child(el().grow(1.0))
        .children(handoff_button(s, k, pull, ("pull-handoff-bot", fix_checks)))
}

fn review_state_badge(k: &Kit, state: &str) -> El {
    let (label, tone) = match state {
        "APPROVED" => (tr("已批准"), Tone::Success),
        "CHANGES_REQUESTED" => (tr("要求修改"), Tone::Danger),
        "COMMENTED" => (tr("评论"), Tone::Plain),
        "DISMISSED" => (tr("已忽略"), Tone::Plain),
        other => (other.to_owned(), Tone::Plain),
    };
    badge(label, tone, k)
}

fn thread_card(
    s: &State,
    k: &Kit,
    pull: &Pull,
    pull_data: &Value,
    thread: &Value,
    show_path: bool,
) -> El {
    let mut card = sheet(k).gap(6.0);
    let path = thread["path"].as_str().unwrap_or("");
    let line = thread["line"].as_u64();
    let resolved = thread["resolved"] == true;
    let outdated = thread["outdated"] == true;
    let root_id = thread["comments"]
        .as_array()
        .and_then(|c| c.first())
        .and_then(|c| c["id"].as_u64());
    let thread_id = thread
        .str_nonempty("id")
        .map(str::to_owned)
        .or_else(|| root_id.map(|id| id.to_string()));
    let mut head = row().w_full().gap(6.0).center_y().flex_wrap();
    if show_path && !path.is_empty() {
        let loc = match line {
            Some(n) => format!("{path}:{n}"),
            None => path.to_owned(),
        };
        head = head.child(
            text(loc)
                .font(super::super::code_block::mono(k))
                .color(k.c.text_base)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        );
    }
    head = head.child(if resolved {
        badge(tr("已解决"), Tone::Success, k)
    } else {
        badge(tr("待解决"), Tone::Warning, k)
    });
    if outdated {
        head = head.child(badge(tr("已过时"), Tone::Plain, k));
    }
    let writable_root = can_write(s, pull).then(|| thread_id.zip(root_id)).flatten();
    if let Some((tid, rid)) = &writable_root {
        let tid_toggle = tid.clone();
        let rid_val = *rid;
        head = head.child(super::super::panels::small_action(
            k,
            &format!("pull-thread-reply-toggle-{rid_val}"),
            "回复",
            !s.ready || writing(s),
            move |s| {
                let Some(card) = s.connector_widgets.pull.as_mut() else {
                    return;
                };
                let same = card
                    .replying_thread
                    .as_ref()
                    .is_some_and(|(t, id)| t == &tid_toggle && *id == rid_val);
                card.replying_thread = (!same).then(|| (tid_toggle.clone(), rid_val));
            },
        ));
    }
    card = card.child(head);
    for comment in thread.list("comments") {
        let body = shown(comment["body"].as_str().unwrap_or(""));
        if body.is_empty() {
            continue;
        }
        let author = comment["author"].as_str().unwrap_or("");
        card = card.child(
            col()
                .w_full()
                .gap(4.0)
                .pt(4.0)
                .child(byline(s, k, pull_data, author, at(&comment["at"])))
                .child(super::super::markdown::render(s, &body, false, 13.0, k)),
        );
    }
    if let Some((tid, rid)) = writable_root
        && pull
            .replying_thread
            .as_ref()
            .is_some_and(|(t, id)| t == &tid && *id == rid)
    {
        let blocked = !s.ready || writing(s);
        let draft = s.edit(THREAD_REPLY_KEY);
        let has_text = !draft.text.trim().is_empty();
        let repo = pull.repo.clone();
        let number = pull.number;
        let editor = multiline_editor(
            k,
            (THREAD_REPLY_KEY, "pull-thread-reply-input"),
            ("回复讨论", "写下回复内容…"),
            4,
            &draft,
            writing(s),
        );
        let buttons = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(super::super::panels::small_primary(
                k,
                "pull-thread-reply-send",
                "发送回复",
                blocked || !has_text,
                move |s| {
                    let body = s.edit(THREAD_REPLY_KEY).text.trim().to_owned();
                    if body.is_empty() {
                        return;
                    }
                    send_write(
                        s,
                        WriteKind::ThreadReply,
                        "comment",
                        json!({
                            "repo": repo,
                            "number": number,
                            "body": body,
                            "in_reply_to": rid,
                        }),
                    );
                },
            ))
            .child(super::super::panels::quiet_action(
                k,
                "pull-thread-reply-cancel",
                "取消",
                false,
                |s| {
                    s.edits.remove(THREAD_REPLY_KEY);
                    if let Some(card) = s.connector_widgets.pull.as_mut() {
                        card.replying_thread = None;
                    }
                },
            ));
        card = card.child(
            col()
                .key("pull-thread-reply-box")
                .w_full()
                .gap(8.0)
                .pt(6.0)
                .child(crate::theme::hairline(k))
                .child(editor)
                .child(buttons),
        );
    }
    card
}

fn actions_bar(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> El {
    let blocked = !s.ready || writing(s);
    let draft = s.edit(REVIEW_BODY_KEY);
    let has_text = !draft.text.trim().is_empty();
    let repo = pull.repo.clone();
    let number = pull.number;
    let head_sha = pull_data.str_nonempty("head_sha").map(str::to_owned);
    let can_merge = is_open_non_draft(pull_data) && head_sha.is_some();

    let editor = multiline_editor(
        k,
        (REVIEW_BODY_KEY, "pull-review-input"),
        ("审阅意见", "写下评论或审阅意见…"),
        6,
        &draft,
        writing(s),
    );

    let comment_repo = repo.clone();
    let approve_repo = repo.clone();
    let approve_sha = head_sha.clone();
    let changes_repo = repo.clone();
    let changes_sha = head_sha.clone();

    let mut buttons = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(super::super::panels::small_action(
            k,
            "pull-action-comment",
            "留言",
            blocked || !has_text,
            move |s| {
                let body = s.edit(REVIEW_BODY_KEY).text.trim().to_owned();
                if body.is_empty() {
                    return;
                }
                send_write(
                    s,
                    WriteKind::Comment,
                    "comment",
                    json!({ "repo": comment_repo, "number": number, "body": body }),
                );
            },
        ))
        .child(super::super::panels::small_primary(
            k,
            "pull-action-approve",
            "批准",
            blocked,
            move |s| {
                let body = s.edit(REVIEW_BODY_KEY).text.trim().to_owned();
                let mut payload = json!({
                    "repo": approve_repo,
                    "number": number,
                    "event": "APPROVE",
                });
                if !body.is_empty() {
                    payload["body"] = json!(body);
                }
                if let Some(sha) = &approve_sha {
                    payload["commit_id"] = json!(sha);
                }
                send_write(s, WriteKind::Review, "review", payload);
            },
        ))
        .child({
            let btn = crate::theme::Button::new(tr("要求修改"))
                .control_size(rune_kit::ControlSize::Small)
                .variant(rune_kit::ButtonVariant::Danger)
                .disabled(blocked || !has_text)
                .on_press(move |s: &mut State| {
                    let body = s.edit(REVIEW_BODY_KEY).text.trim().to_owned();
                    if body.is_empty() {
                        return;
                    }
                    let mut payload = json!({
                        "repo": changes_repo,
                        "number": number,
                        "event": "REQUEST_CHANGES",
                        "body": body,
                    });
                    if let Some(sha) = &changes_sha {
                        payload["commit_id"] = json!(sha);
                    }
                    send_write(s, WriteKind::Review, "review", payload);
                })
                .build(k)
                .key("pull-action-request-changes");
            if !has_text {
                btn.help(tr("请先填写修改意见"))
            } else {
                btn
            }
        });

    if can_merge && !pull.confirm_merge {
        buttons = buttons.child(super::super::panels::small_action(
            k,
            "pull-action-merge",
            "合并 PR",
            blocked,
            |s| {
                if let Some(card) = s.connector_widgets.pull.as_mut() {
                    card.confirm_merge = true;
                }
            },
        ));
    }

    let mut box_el = sheet(k)
        .key("pull-actions-bar")
        .gap(10.0)
        .child(editor)
        .child(buttons);

    if can_merge && pull.confirm_merge {
        let mut methods = super::super::tabs::choices(k, "pull-merge-methods", "合并方式");
        for method in [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase] {
            methods = methods.child(super::super::tabs::choice_on(
                k,
                "pull-merge-methods",
                &format!("pull-merge-method-{}", method.as_str()),
                method.label(),
                pull.merge_method == method,
                blocked,
                move |s: &mut State| {
                    if let Some(card) = s.connector_widgets.pull.as_mut() {
                        card.merge_method = method;
                    }
                },
            ));
        }
        let merge_repo = repo;
        let merge_sha = head_sha.unwrap_or_default();
        let method = pull.merge_method;
        box_el = box_el.child(
            col()
                .key("pull-merge-confirm-box")
                .w_full()
                .gap(8.0)
                .pt(6.0)
                .child(crate::theme::hairline(k))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .flex_wrap()
                        .child(muted(tr("合并方式"), k))
                        .child(methods),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(super::super::panels::small_primary(
                            k,
                            "pull-action-merge-confirm",
                            "确认合并",
                            blocked,
                            move |s| {
                                send_write(
                                    s,
                                    WriteKind::Merge,
                                    "merge",
                                    json!({
                                        "repo": merge_repo,
                                        "number": number,
                                        "head_sha": merge_sha,
                                        "method": method.as_str(),
                                    }),
                                );
                            },
                        ))
                        .child(super::super::panels::quiet_action(
                            k,
                            "pull-action-merge-cancel",
                            "取消",
                            blocked,
                            |s| {
                                if let Some(card) = s.connector_widgets.pull.as_mut() {
                                    card.confirm_merge = false;
                                }
                            },
                        )),
                ),
        );
    }

    if writing(s) {
        box_el = box_el.child(muted(tr("正在提交…"), k));
    }

    col()
        .w_full()
        .gap(6.0)
        .child(section_heading(k, "审阅与操作"))
        .child(box_el)
}

fn discussion_tab(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> El {
    let said = |key: &str| pull_data[key].as_str().unwrap_or("").to_owned();
    let count = |key: &str| pull_data[key].as_u64().unwrap_or(0).to_string();
    let mut labels = row().w_full().gaps(6.0, 6.0).flex_wrap();
    for label in pull_data.list("labels") {
        let label = label["label"].as_str().unwrap_or("");
        let tone = match mark(label) {
            Mark::Unreported => continue,
            Mark::Open => Tone::Success,
            Mark::Wrong => Tone::Danger,
            _ => Tone::Plain,
        };
        labels = labels.child(badge(t_server(label), tone, k));
    }
    let branch = match (said("head"), said("base")) {
        (head, base) if !head.is_empty() && !base.is_empty() => format!("{head} → {base}"),
        _ => String::new(),
    };
    let change = format!(
        "{}\u{2003}+{} −{}",
        t("{0} 个文件", &[&count("files")]),
        count("additions"),
        count("deletions")
    );
    let mut rows = Vec::new();
    let author = said("author");
    if !author.is_empty() {
        let who = row()
            .gap(6.0)
            .center_y()
            .child(portrait(s, k, pull_data, &author, 20.0))
            .child(reader::value(k, author).min_w(0.0).grow(1.0));
        rows.push(reader::fact(k, "作者", who));
    }
    for (name, value) in [
        ("分支", branch),
        ("改动", change),
        ("更新时间", at(&pull_data["updated_at"])),
    ] {
        if !value.trim().is_empty() {
            rows.push(reader::fact(k, name, reader::value(k, value)));
        }
    }
    let mut page = col()
        .key("pull-card-body")
        .w_full()
        .gap(12.0)
        .child(labels)
        .child(super::super::grouped(k, rows).key("pull-facts"));
    let body = shown(&said("body"));
    if !body.is_empty() {
        page = page.child(sheet(k).child(super::super::markdown::render(s, &body, false, 13.0, k)));
    }

    let reviews = pull_data.list("reviews");
    if !reviews.is_empty() {
        page = page.child(section_heading(k, "审阅记录"));
        for review in reviews {
            let author = review["author"].as_str().unwrap_or("");
            let state = review["state"].as_str().unwrap_or("");
            let body = shown(review["body"].as_str().unwrap_or(""));
            let mut card = sheet(k).gap(8.0).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        byline(s, k, pull_data, author, at(&review["at"]))
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(review_state_badge(k, state)),
            );
            if !body.is_empty() {
                card = card.child(super::super::markdown::render(s, &body, false, 13.0, k));
            }
            page = page.child(card);
        }
    }

    let threads = pull_data["review_threads"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !threads.is_empty() {
        page = page.child(section_heading(k, "行内讨论"));
        for thread in threads {
            page = page.child(thread_card(s, k, pull, pull_data, thread, true));
        }
    }

    for comment in pull_data.list("comments") {
        let told = shown(comment["body"].as_str().unwrap_or(""));
        if told.is_empty() {
            continue;
        }
        let who = comment["author"].as_str().unwrap_or("");
        page = page.child(
            sheet(k)
                .gap(8.0)
                .child(byline(s, k, pull_data, who, at(&comment["at"])))
                .child(super::super::markdown::render(s, &told, false, 13.0, k)),
        );
    }
    if pull_data["more_comments"] == true {
        page = page.child(muted(tr("更早的评论在 GitHub 上。"), k));
    }

    if can_write(s, pull) {
        page = page.child(actions_bar(s, k, pull, pull_data));
    }

    page
}

fn inline_editor(s: &State, k: &Kit, pull: &Pull, pull_data: &Value, target: &InlineTarget) -> El {
    let blocked = !s.ready || writing(s);
    let draft = s.edit(INLINE_BODY_KEY);
    let has_text = !draft.text.trim().is_empty();
    let head_sha = pull_data.str_nonempty("head_sha").map(str::to_owned);
    let writable = can_write(s, pull) && head_sha.is_some();
    let handoff = can_handoff(s, pull, pull_data);

    let placeholder = if writable {
        "写下对这一行的批注或评论…"
    } else {
        "写下想让 Bot 处理的说明（可选）…"
    };
    let editor = multiline_editor(
        k,
        (INLINE_BODY_KEY, "pull-inline-input"),
        ("行内批注", placeholder),
        5,
        &draft,
        writing(s),
    );

    let mut actions = row().w_full().gap(8.0).center_y().flex_wrap();
    if handoff && let Some((bot_id, thread_id)) = target_handoff_bot(s, pull, pull_data) {
        let quote_name = format!("{} #{}", pull.repo, pull.number);
        let quote_text = format!(
            "{}#{} {}:{}\n\n```diff\n{}\n```",
            pull.repo, pull.number, target.path, target.line, target.excerpt
        );
        actions = actions.child(super::super::panels::small_primary(
            k,
            "pull-inline-send-bot",
            "批注发给 Bot",
            !s.ready,
            move |s| {
                // The note goes to the chat with the lines.
                let note = s.edits.remove(INLINE_BODY_KEY);
                let prompt = match &note {
                    Some(note) if !note.text.trim().is_empty() => note.text.trim().to_owned(),
                    _ => tr("请查看这段改动并给出建议或修改。"),
                };
                handoff_to_bot(
                    s,
                    &bot_id,
                    thread_id.as_deref(),
                    quote_name.clone(),
                    quote_text.clone(),
                    prompt,
                );
                // Too long for the chat: the card is still open with it.
                if let Some(note) = note.filter(|_| s.connector_widgets.pull.is_some()) {
                    s.edits.insert(INLINE_BODY_KEY.into(), note);
                }
            },
        ));
    }
    if writable && let Some(sha) = head_sha {
        let repo = pull.repo.clone();
        let number = pull.number;
        let path = target.path.clone();
        let line = target.line;
        let side = target.side;
        actions = actions.child(super::super::panels::small_action(
            k,
            "pull-inline-submit",
            "提交行内评论",
            blocked || !has_text,
            move |s| {
                let body = s.edit(INLINE_BODY_KEY).text.trim().to_owned();
                if body.is_empty() {
                    return;
                }
                send_write(
                    s,
                    WriteKind::InlineComment,
                    "comment",
                    json!({
                        "repo": repo,
                        "number": number,
                        "body": body,
                        "commit_id": sha,
                        "path": path,
                        "line": line,
                        "side": side,
                    }),
                );
            },
        ));
    }
    actions = actions.child(super::super::panels::quiet_action(
        k,
        "pull-inline-cancel",
        "取消",
        false,
        |s| {
            s.edits.remove(INLINE_BODY_KEY);
            if let Some(card) = s.connector_widgets.pull.as_mut() {
                card.inline_target = None;
            }
        },
    ));

    let side_label = match target.side {
        "LEFT" => tr("旧版"),
        "RIGHT" => tr("新版"),
        other => other.to_owned(),
    };
    crate::theme::raise_on(k, col(), crate::theme::lifted_fill(k))
        .key("pull-inline-editor")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .radius(crate::theme::radius::MD)
        .border(1.0, k.c.border_base)
        .child(
            text(format!("{}:{} ({side_label})", target.path, target.line))
                .font(super::super::code_block::mono(k))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
        .child(editor)
        .child(actions)
}

fn file_status_badge(k: &Kit, status: &str) -> El {
    let (label, tone) = match status {
        "added" => (tr("新增"), Tone::Success),
        "removed" => (tr("已删除"), Tone::Danger),
        "renamed" => (tr("重命名"), Tone::Iris),
        "copied" => (tr("复制"), Tone::Iris),
        _ => (tr("修改"), Tone::Plain),
    };
    badge(label, tone, k)
}

fn diff_block(
    s: &State,
    k: &Kit,
    pull: &Pull,
    pull_data: &Value,
    file_path: &str,
    patch: &str,
    file_threads: &[&Value],
) -> El {
    let mut threads_by_target: HashMap<(&'static str, u32), Vec<usize>> = HashMap::new();
    for (ti, thread) in file_threads.iter().enumerate() {
        if let Some(n) = thread["line"].as_u64().and_then(|n| u32::try_from(n).ok()) {
            let side = if thread["side"].as_str() == Some("LEFT") {
                "LEFT"
            } else {
                "RIGHT"
            };
            threads_by_target.entry((side, n)).or_default().push(ti);
        }
    }
    let head_sha = pull_data.str_nonempty("head_sha");
    let can_comment = (can_write(s, pull) && head_sha.is_some()) || can_handoff(s, pull, pull_data);
    let mut matched_threads: HashSet<usize> = HashSet::new();
    let mut rows = diff::render_body(k, patch, true, |parsed, idx, line, mut shown_row| {
        let active = can_comment
            && line.comment_target.is_some_and(|(ln, side)| {
                pull.inline_target
                    .as_ref()
                    .is_some_and(|t| t.path == file_path && t.line == ln && t.side == side)
            });
        if active {
            shown_row = shown_row.fill(k.c.bg_accent.alpha(0.14));
        }
        if can_comment && let Some((ln, side)) = line.comment_target {
            let target_path = file_path.to_owned();
            let lines_arc = std::sync::Arc::clone(&parsed.lines);
            shown_row = shown_row
                .key(format!("pull-diff-{file_path}-{side}-{ln}-{idx}"))
                .role("button")
                .label(t("在第 {0} 行添加批注", &[&ln.to_string()]))
                .cursor(rune::Cursor::Pointer)
                .hover(crate::theme::hover_fill(k))
                .on_press(move |s: &mut State| {
                    let Some(card) = s.connector_widgets.pull.as_mut() else {
                        return;
                    };
                    let same = card
                        .inline_target
                        .as_ref()
                        .is_some_and(|t| t.path == target_path && t.line == ln && t.side == side);
                    card.inline_target = (!same).then(|| InlineTarget {
                        path: target_path.clone(),
                        line: ln,
                        side,
                        excerpt: diff::excerpt(&lines_arc, idx, 3, 2, false),
                    });
                });
        }
        let mut after = Vec::new();
        // Render matching inline review threads right beneath this diff line.
        if !threads_by_target.is_empty() {
            let left_hits = line
                .old_num
                .and_then(|n| threads_by_target.get(&("LEFT", n)));
            let right_hits = line
                .new_num
                .and_then(|n| threads_by_target.get(&("RIGHT", n)));
            match (left_hits, right_hits) {
                (Some(left), Some(right)) => {
                    let mut combined = Vec::with_capacity(left.len() + right.len());
                    combined.extend_from_slice(left);
                    combined.extend_from_slice(right);
                    combined.sort_unstable();
                    for ti in combined {
                        if matched_threads.insert(ti) {
                            after.push(col().w_full().px(10.0).py(6.0).child(thread_card(
                                s,
                                k,
                                pull,
                                pull_data,
                                file_threads[ti],
                                false,
                            )));
                        }
                    }
                }
                (Some(hits), None) | (None, Some(hits)) => {
                    for &ti in hits {
                        if matched_threads.insert(ti) {
                            after.push(col().w_full().px(10.0).py(6.0).child(thread_card(
                                s,
                                k,
                                pull,
                                pull_data,
                                file_threads[ti],
                                false,
                            )));
                        }
                    }
                }
                (None, None) => {}
            }
        }
        // Render inline annotation editor right under the clicked line.
        if active && let Some(target) = pull.inline_target.as_ref() {
            after.push(
                col()
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .child(inline_editor(s, k, pull, pull_data, target)),
            );
        }
        (shown_row, after)
    });

    // Any threads for this file that didn't match a visible line (e.g. outdated) still appear below.
    for (ti, thread) in file_threads.iter().enumerate() {
        if !matched_threads.contains(&ti) {
            rows = rows.child(
                col()
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .child(thread_card(s, k, pull, pull_data, thread, true)),
            );
        }
    }

    diff::wrap_card(k, rows, true)
}

fn files_tab(s: &State, k: &Kit, pull: &Pull, pull_data: &Value, private: bool) -> El {
    let pages = pull.files_pages.max(1);
    let first_path = files_path(pull.kind, &pull.repo, pull.number, 1);
    let first = match s.panel_cache.get(&first_path) {
        None => {
            return col()
                .key("pull-files-body")
                .w_full()
                .gap(10.0)
                .child(if s.ready {
                    super::super::loading(k).key("connector-reading")
                } else {
                    notice::caution(k, tr("后台尚未连接。"))
                });
        }
        Some(value) => match value["error"].as_str() {
            Some(error) => {
                let retry_path = first_path.clone();
                let kind = pull.kind;
                let mut actions = row().w_full().gap(6.0).center_y().flex_wrap().child(
                    super::super::panels::small_action(
                        k,
                        "pull-files-retry",
                        "重试",
                        !s.ready,
                        move |s| {
                            s.panel_cache.remove(&retry_path);
                            if s.ready && s.connector_widgets.reading.insert(retry_path.clone()) {
                                s.dispatch(Action::ReadPanel(retry_path.clone()));
                            }
                        },
                    ),
                );
                if let Some(action) = super::reconnect_button(s, k, value, kind) {
                    actions = actions.child(action);
                }
                return col()
                    .key("pull-files-body")
                    .w_full()
                    .gap(10.0)
                    .child(notice::danger(k, error))
                    .child(actions);
            }
            None => value,
        },
    };

    let mut all_files: Vec<&Value> = Vec::new();
    let mut has_more = false;
    let mut truncated = false;
    let mut next_loading = false;
    let mut page_error: Option<String> = None;
    let mut failed_page: Option<u32> = None;

    for p in 1..=pages {
        let p_path = files_path(pull.kind, &pull.repo, pull.number, p);
        let value = if p == 1 {
            Some(first)
        } else {
            s.panel_cache.get(&p_path)
        };
        let Some(value) = value else {
            next_loading = true;
            break;
        };
        if let Some(error) = value["error"].as_str() {
            page_error = Some(error.to_owned());
            failed_page = Some(p);
            break;
        }
        if let Some(items) = value["files"].as_array() {
            all_files.extend(items.iter());
        }
        has_more = value["has_more"] == true;
        if value["truncated"] == true {
            truncated = true;
        }
    }

    let threads = pull_data["review_threads"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();

    let mut body = col().key("pull-files-body").w_full().gap(10.0);

    if all_files.is_empty() {
        return body.child(muted(tr("没有改动文件。"), k));
    }

    for (idx, file) in all_files.iter().enumerate() {
        let file_path = file["path"].as_str().unwrap_or("");
        let prev_path = file.str_nonempty("previous_path");
        let status = file["status"].as_str().unwrap_or("modified");
        let additions = file["additions"].as_u64().unwrap_or(0);
        let deletions = file["deletions"].as_u64().unwrap_or(0);
        let binary = file["binary"] == true;
        let patch = file.str_nonempty("patch");
        let expanded = !pull.collapsed_files.contains(file_path);

        let file_threads: Vec<&Value> = threads
            .iter()
            .filter(|thread| thread["path"].as_str() == Some(file_path))
            .collect();

        let display_path = match prev_path {
            Some(prev) => format!("{prev} → {file_path}"),
            None => file_path.to_owned(),
        };
        let toggle_path = file_path.to_owned();

        let mut head = row()
            .key(format!("pull-file-head-{idx}"))
            .w_full()
            .min_h(32.0)
            .px(8.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .role("button")
            .label(display_path.clone())
            .expanded(expanded)
            .focusable(true)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::MD)
            .child(disclosure_chevron(k, expanded))
            .child(
                text(display_path)
                    .font(super::super::code_block::mono(k))
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(file_status_badge(k, status))
            .child(diff::counts(k, additions as i64, deletions as i64))
            .on_press(move |s: &mut State| {
                if let Some(card) = s.connector_widgets.pull.as_mut()
                    && !card.collapsed_files.remove(&toggle_path)
                {
                    card.collapsed_files.insert(toggle_path.clone());
                }
            });

        if !file_threads.is_empty() {
            head = head.child(badge(
                t("{0} 条讨论", &[&file_threads.len().to_string()]),
                Tone::Iris,
                k,
            ));
        }

        let mut item = col().w_full().min_w(0.0).gap(4.0).child(head);
        if expanded {
            if binary {
                item = item.child(sheet(k).child(muted(tr("二进制文件，无法显示差异。"), k)));
            } else if let Some(patch) = patch {
                item = item.child(diff_block(
                    s,
                    k,
                    pull,
                    pull_data,
                    file_path,
                    patch,
                    &file_threads,
                ));
            } else {
                item = item.child(
                    sheet(k).child(muted(tr("此文件差异过大或暂无补丁，请在 GitHub 查看。"), k)),
                );
            }
        }
        body = body.child(item);
    }

    if let Some(error) = page_error {
        let mut block = col().w_full().gap(6.0).child(notice::danger(k, &error));
        if let Some(page_num) = failed_page {
            let retry_path = files_path(pull.kind, &pull.repo, pull.number, page_num);
            block = block.child(row().w_full().child(super::super::panels::small_action(
                k,
                "pull-files-retry-page",
                "重试",
                !s.ready,
                move |s| {
                    s.panel_cache.remove(&retry_path);
                    if s.ready && s.connector_widgets.reading.insert(retry_path.clone()) {
                        s.dispatch(Action::ReadPanel(retry_path.clone()));
                    }
                },
            )));
        }
        body = body.child(block);
    }

    if next_loading {
        body = body.child(super::super::loading(k));
    } else if has_more {
        body = body.child(row().w_full().child(super::super::panels::small_action(
            k,
            "pull-files-more",
            "加载更多文件",
            !s.ready,
            |s| {
                if let Some(card) = s.connector_widgets.pull.as_mut() {
                    card.files_pages = card.files_pages.saturating_add(1).min(100);
                }
                super::read(s);
            },
        )));
    }

    if truncated {
        let files_url = github_page(
            &format!("/{}/pull/{}/files", pull.repo, pull.number),
            private,
        );
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(muted(tr("部分文件差异已截断。"), k))
                .child(
                    super::super::link_capsule(
                        k,
                        "pull-files-github-full",
                        &tr("在 GitHub 查看完整改动"),
                        k.c.text_accent,
                        None,
                    )
                    .role("link")
                    .on_press(move |s: &mut State| {
                        s.dispatch(Action::OpenUrl(files_url.clone()));
                    }),
                ),
        );
    }

    body
}

fn checks_tab(_s: &State, k: &Kit, _pull: &Pull, pull_data: &Value) -> El {
    let checks = pull_data["checks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let failed = failed_check_names(pull_data);
    let mut body = col().key("pull-checks-body").w_full().gap(10.0);

    if !failed.is_empty() {
        body = body.child(
            sheet(k).child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(rune::icon(&icons::CIRCLE_ALERT, 15.0).color(k.c.danger.fg))
                    .child(
                        text(t("{0} 项检查未通过", &[&failed.len().to_string()]))
                            .font(font(k, 13.0, 500.0))
                            .color(k.c.danger.fg)
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            ),
        );
    }

    if checks.is_empty() {
        return body.child(sheet(k).child(muted(tr("暂无检查记录。"), k)));
    }

    let warning_color = crate::theme::status(k.dark, crate::theme::Kind::Warning).ink;
    let mut list = sheet(k).gap(2.0);
    for (idx, check) in checks.iter().enumerate() {
        if idx > 0 {
            list = list.child(crate::theme::hairline(k));
        }
        let name = check["name"].as_str().unwrap_or("Check");
        let status = check["status"].as_str().unwrap_or("unavailable");
        let url = check["url"]
            .as_str()
            .filter(|u| u.starts_with("https://"))
            .map(str::to_owned);
        let (glyph, color, status_label, tone) = match status {
            "passed" => (&icons::CHECK, k.c.success.fg, tr("通过"), Tone::Success),
            "failed" => (
                &icons::CIRCLE_ALERT,
                k.c.danger.fg,
                tr("失败"),
                Tone::Danger,
            ),
            "running" => (&icons::REPEAT, warning_color, tr("运行中"), Tone::Warning),
            "skipped" => (&icons::MINUS, k.c.text_muted, tr("跳过"), Tone::Plain),
            _ => (
                &icons::CIRCLE_ALERT,
                k.c.text_muted,
                tr("不可用"),
                Tone::Plain,
            ),
        };
        let mut line = row()
            .key(format!("pull-check-{idx}"))
            .w_full()
            .min_h(32.0)
            .px(4.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .radius(crate::theme::radius::MD)
            .child(rune::icon(glyph, 14.0).color(color))
            .child(
                text(name.to_owned())
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(badge(status_label, tone, k));

        if let Some(url) = url {
            line = line
                .role("link")
                .label(name.to_owned())
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::MD)
                .child(rune::icon(&icons::HYPERLINK, 13.0).color(k.c.text_accent))
                .on_press(move |s: &mut State| s.dispatch(Action::OpenUrl(url.clone())));
        }
        list = list.child(line);
    }

    body.child(list)
}

fn header_preview(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> Option<El> {
    if !is_open(pull_data) {
        return None;
    }
    let preview = preview_path(pull.kind, &pull.repo, pull.number);
    let data = s
        .panel_cache
        .get(&preview)
        .filter(|value| value.is_object() && value.get("error").is_none())?;
    if !preview_is_open(data) {
        return None;
    }
    match data["preview"]["status"].as_str()? {
        "ready" => {
            let head_sha = data.str_nonempty("head_sha")?.to_owned();
            crate::view::changes::preview_url(&data["preview"])?;
            Some(super::super::panels::small_primary(
                k,
                "pull-card-preview-open",
                "打开预览",
                !s.ready || pull.pending_preview_open.is_some(),
                move |s| request_preview_open(s, head_sha.clone()),
            ))
        }
        "pending" => {
            Some(badge(tr("预览构建中"), Tone::Warning, k).key("pull-card-preview-status"))
        }
        "failed" => Some(badge(tr("预览失败"), Tone::Danger, k).key("pull-card-preview-status")),
        _ => None,
    }
}

pub(crate) fn card(s: &State, k: &Kit) -> El {
    let Some(pull) = s.connector_widgets.pull.as_ref() else {
        return col();
    };
    let detail_path = path(pull);
    let read = if s.ready {
        reply(s, k, &detail_path, pull.kind)
    } else if let Some(cached) = s
        .panel_cache
        .get(&detail_path)
        .filter(|value| value["error"].is_null())
    {
        Ok(cached)
    } else {
        Err(Box::new(notice::danger(k, tr("后台尚未连接。"))))
    };
    let private = read
        .as_ref()
        .ok()
        .and_then(|value| value["private"].as_bool())
        .unwrap_or(pull.private);
    let page_url = page(pull, private);
    let title = match &read {
        Ok(value) => format!(
            "#{} {}",
            pull.number,
            value["subject"].as_str().unwrap_or("")
        ),
        Err(_) => format!("{} #{}", pull.repo, pull.number),
    };
    let preview_action = read
        .as_ref()
        .ok()
        .and_then(|value| header_preview(s, k, pull, value));
    // The subject is not repeated in the body, so a long one gets a second line; the padding
    // only shows then, a one-line title keeps the bar's 48.
    let header = super::super::reader::bar("pull-card-header")
        .py(8.0)
        .child(super::super::reader::title(s, k, "pull-card-title", title).max_lines(2))
        .children(preview_action)
        .child(icon_button(
            "pull-card-github",
            tr("在 GitHub 打开"),
            &icons::GITHUB,
            28.0,
            k,
            move |s| s.dispatch(Action::OpenUrl(page_url.clone())),
        ))
        .child(icon_button(
            "pull-card-close",
            tr("关闭面板"),
            &icons::X,
            28.0,
            k,
            close,
        ));

    let tabs = read.as_ref().ok().map(|value| tabs_bar(s, k, pull, value));

    let body = match read {
        Ok(value) => {
            let mut content = col().w_full().gap(12.0).instant_changes();
            if !s.ready {
                content = content.child(notice::caution(k, tr("后台尚未连接，当前显示缓存内容。")));
            }
            if let Some(banner) = tracking_bar(k, value) {
                content = content.child(banner);
            }
            if let Some(error) = pull.write_error.as_deref() {
                content = content.child(notice::danger(k, error));
            } else if let Some(status) = pull.write_status.as_deref() {
                content = content.child(sheet(k).child(super::super::badge::state(
                    status,
                    Tone::Success,
                    k,
                )));
            }
            let tab_view = match pull.tab {
                PullTab::Discussion => discussion_tab(s, k, pull, value),
                PullTab::Files => files_tab(s, k, pull, value, private),
                PullTab::Checks => checks_tab(s, k, pull, value),
            };
            content.child(tab_view)
        }
        Err(status) => *status,
    };

    super::super::reader::card_shell(
        k,
        "pull-card",
        match tabs {
            Some(tabs) => col().w_full().child(header).child(tabs),
            None => super::super::reader::head(k, header),
        },
        body,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_drafts_follow_their_repository_scope_and_number() {
        let mut s = State::default();
        let open = |s: &mut State, kind, number| {
            show(s, Pull::new(kind, "org/app".into(), number, false, true))
        };
        open(&mut s, "github", 7);
        s.edits
            .insert(REVIEW_BODY_KEY.into(), rune::TextEdit::new("pending"));
        close(&mut s);
        open(&mut s, "team-github", 7);
        assert!(s.edit(REVIEW_BODY_KEY).text.is_empty());
        open(&mut s, "github", 8);
        assert!(s.edit(REVIEW_BODY_KEY).text.is_empty());
        open(&mut s, "github", 7);
        assert_eq!(s.edit(REVIEW_BODY_KEY).text, "pending");
        s.connector_widgets.pull.as_mut().unwrap().pending_write = Some(WriteKind::Review);
        open(&mut s, "github", 8);
        s.edits
            .insert(REVIEW_BODY_KEY.into(), rune::TextEdit::new("different PR"));
        wrote(
            &mut s,
            &write_path("github", "review"),
            Ok(json!({"ok":true})),
        );
        assert_eq!(s.edit(REVIEW_BODY_KEY).text, "different PR");
        open(&mut s, "github", 7);
        assert!(s.edit(REVIEW_BODY_KEY).text.is_empty());
    }

    #[test]
    fn a_pr_goes_to_a_bot_of_its_own_widget_never_a_room() {
        let s = State {
            selected: Some("help".into()),
            bots: vec![
                json!({"id": "help", "special": "cat"}),
                json!({"id": "own", "name": "Own"}),
                json!({"id": "room", "name": "Room", "members": []}),
                json!({"id": "staff", "name": "Staff", "team": {"role": "admin"}}),
                json!({"id": "nameless"}),
            ],
            ..State::default()
        };
        let mine = Pull::new("github", "a/b".into(), 1, false, true);
        let team = Pull::new("team-github", "a/b".into(), 1, false, false);
        assert_eq!(
            handoff_bots(&s, &mine),
            [("own", "Own"), ("nameless", "nameless")]
        );
        assert_eq!(handoff_bots(&s, &team), [("staff", "Staff")]);
        assert_eq!(target_bot(&s, &Value::Null), Some(("own".into(), None)));
    }

    #[test]
    fn github_pull_links_resolve_to_one_repository_and_number() {
        for (address, private) in [
            ("https://github.com/Org/my-repo/pull/17", false),
            (
                "https://www.github.com/Org/my-repo/pull/17/?tab=conversation#discussion_r123",
                false,
            ),
            (
                "https://github.com/login?return_to=%2FOrg%2Fmy-repo%2Fpull%2F17",
                true,
            ),
        ] {
            let pull = linked_pull(address).unwrap();
            assert_eq!(pull.repo, "Org/my-repo");
            assert_eq!(pull.number, 17);
            assert_eq!(pull.private, private);
        }

        for address in [
            "https://github.com.example.invalid/org/repo/pull/17",
            "https://user@github.com/org/repo/pull/17",
            "https://github.com:8443/org/repo/pull/17",
            "https://github.com/org/repo/issues/17",
            "https://github.com/org/repo/pull/17/files",
            "https://github.com/org/repo/pull/0",
            "https://github.com/org/repo/pull/+17",
            "https://github.com/login?return_to=https%3A%2F%2Fexample.invalid%2Forg%2Frepo%2Fpull%2F17",
        ] {
            assert!(linked_pull(address).is_none(), "{address}");
        }
    }

    #[test]
    fn hidden_notes_are_left_out_of_what_is_read() {
        assert_eq!(shown("<!-- a -->\n正文<!-- b\nc -->。 "), "正文。");
        assert_eq!(shown("没写完 <!-- 的"), "没写完");
    }

    #[test]
    fn a_face_is_drawn_only_from_bytes_that_are_a_picture() {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        assert!(picture(png).is_some());
        // Words, a page and something that is not base64 at all.
        for not in ["aGVsbG8=", "PGh0bWw+PC9odG1sPg==", "不是图片"] {
            assert!(picture(not).is_none(), "{not}");
        }
    }

    #[test]
    fn can_write_allows_personal_but_blocks_team_member_read_only() {
        let personal_pull = Pull::new("github", "org/app".into(), 7, false, true);
        let team_pull = Pull::new("team-github", "org/app".into(), 7, false, false);

        // Ordinary mode blocks write actions even on personal PRs and team admin accounts.
        let ordinary_admin = State {
            developer: false,
            boot: json!({"team": {"admin": true}}),
            islands: vec![json!({"id": "tgh", "kind": "team-github", "read_only": false})],
            ..State::default()
        };
        assert!(!can_write(&ordinary_admin, &personal_pull));
        assert!(!can_write(&ordinary_admin, &team_pull));

        // Personal GitHub PR is writable in developer mode.
        let mut member_state = State {
            developer: true,
            boot: json!({"team": {"admin": false}}),
            islands: vec![json!({"id": "tgh", "kind": "team-github", "read_only": true})],
            ..State::default()
        };
        assert!(can_write(&member_state, &personal_pull));
        // Non-admin team-github member (read_only) is strictly blocked.
        assert!(!can_write(&member_state, &team_pull));

        // Even without read_only flag on the island, non-admin cannot write to team-github.
        member_state.islands = vec![json!({"id": "tgh", "kind": "team-github"})];
        assert!(!can_write(&member_state, &team_pull));

        // Whether a team admin may write to team-github is the team build's to say and test.

        // open_link_with uses the specified connector kind so team PR links read via team-github.
        let mut team_state = State {
            ready: true,
            boot: json!({"team": {"admin": false}}),
            ..State::default()
        };
        assert!(open_link_with(
            &mut team_state,
            "https://github.com/org/app/pull/7",
            "team-github",
        ));
        let opened = team_state.connector_widgets.pull.as_ref().unwrap();
        assert_eq!(opened.kind, "team-github");
        assert_eq!(
            path(opened),
            "/team/project-updates/pull?repo=org%2Fapp&number=7"
        );
    }

    #[test]
    fn pull_files_and_write_paths_handle_personal_and_team_scopes() {
        assert_eq!(
            files_path("github", "org/my-repo", 42, 1),
            "/project-updates/pull/files?repo=org%2Fmy-repo&number=42&page=1"
        );
        assert_eq!(
            files_path("team-github", "org/my-repo", 42, 2),
            "/team/project-updates/pull/files?repo=org%2Fmy-repo&number=42&page=2"
        );
        assert_eq!(
            write_path("github", "review"),
            "/project-updates/pull/review"
        );
        assert_eq!(
            write_path("team-github", "review"),
            "/team/project-updates/pull/review"
        );
        assert_eq!(
            write_path("github", "comment"),
            "/project-updates/pull/comment"
        );
        assert_eq!(
            write_path("team-github", "comment"),
            "/team/project-updates/pull/comment"
        );
        assert_eq!(write_path("github", "merge"), "/project-updates/pull/merge");
        assert_eq!(
            write_path("team-github", "merge"),
            "/team/project-updates/pull/merge"
        );
        for action in ["review", "comment", "merge"] {
            assert!(writes(&write_path("github", action)));
            assert!(writes(&write_path("team-github", action)));
        }
        assert!(!writes("/project-updates/pull?repo=org%2Fapp&number=1"));
        assert!(!writes(
            "/project-updates/pull/files?repo=org%2Fapp&number=1&page=1"
        ));
    }

    #[test]
    fn a_new_pull_write_after_reconnect_preserves_the_unconfirmed_draft() {
        let mut s = State {
            ready: true,
            developer: true,
            ..State::default()
        };
        let open = |s: &mut State, number| {
            show(
                s,
                Pull::new("github", "org/app".into(), number, false, true),
            )
        };
        let comment = |s: &mut State, text: &str| {
            s.edits
                .insert(REVIEW_BODY_KEY.into(), rune::TextEdit::new(text));
            send_write(s, WriteKind::Comment, "comment", json!({"body": text}));
        };
        open(&mut s, 7);
        comment(&mut s, "unconfirmed");
        open(&mut s, 8);
        // SessionReset abandons the first write before its reply arrives.
        assert!(writing(&s));
        s.connector_widgets.reading.clear();
        comment(&mut s, "confirmed");
        open(&mut s, 9);
        super::super::answer(
            &mut s,
            write_path("github", "comment"),
            Ok(json!({"ok":true})),
        );
        open(&mut s, 7);
        assert_eq!(s.edit(REVIEW_BODY_KEY).text, "unconfirmed");
        open(&mut s, 8);
        assert!(s.edit(REVIEW_BODY_KEY).text.is_empty());
    }

    #[test]
    fn write_reply_clears_draft_and_invalidates_open_pull_cache() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        let mut pull = Pull::new("github", "org/app".into(), 9, false, true);
        pull.pending_write = Some(WriteKind::Comment);
        let detail_path = path(&pull);
        s.panel_cache
            .insert(detail_path.clone(), json!({"number": 9}));
        s.edits
            .insert(REVIEW_BODY_KEY.into(), rune::TextEdit::new("LGTM"));
        let w_path = write_path("github", "comment");
        s.connector_widgets.reading.insert(w_path.clone());
        s.connector_widgets.pull = Some(pull);

        super::super::answer(&mut s, w_path, Ok(json!({"ok": true, "id": 123})));

        assert!(!s.edits.contains_key(REVIEW_BODY_KEY));
        assert!(!s.panel_cache.contains_key(&detail_path));
        assert!(s.connector_widgets.reading.contains(&detail_path));
        let card = s.connector_widgets.pull.as_ref().unwrap();
        assert!(card.pending_write.is_none());
        assert!(card.write_error.is_none());
        assert!(card.write_status.is_some());
    }

    #[test]
    fn diff_parser_tracks_dual_line_numbers_and_hunk_sides() {
        let patch = "@@ -10,3 +20,4 @@\n ctx\n-old\n+new1\n+new2\n";
        let (lines, clipped) = diff::parse(patch);
        assert!(!clipped);
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0].comment_target, None);
        assert_eq!(
            (lines[1].old_num, lines[1].new_num, lines[1].comment_target),
            (Some(10), Some(20), Some((20, "RIGHT")))
        );
        assert_eq!(
            (lines[2].old_num, lines[2].new_num, lines[2].comment_target),
            (Some(11), None, Some((11, "LEFT")))
        );
        assert_eq!(
            (lines[3].old_num, lines[3].new_num, lines[3].comment_target),
            (None, Some(21), Some((21, "RIGHT")))
        );
        assert_eq!(
            (lines[4].old_num, lines[4].new_num, lines[4].comment_target),
            (None, Some(22), Some((22, "RIGHT")))
        );
    }

    #[test]
    fn preview_routes_stay_distinct_from_pull_detail_route() {
        let personal = preview_path("github", "org/web", 12);
        let team = preview_path("team-github", "org/web", 12);
        assert_eq!(
            personal,
            "/project-updates/pull/preview?repo=org%2Fweb&number=12"
        );
        assert_eq!(
            team,
            "/team/project-updates/pull/preview?repo=org%2Fweb&number=12"
        );
        for p in [&personal, &team] {
            assert!(preview_reads(p), "{p}");
            assert!(super::super::reads(p), "{p}");
            assert!(!reads(p), "preview route must not trip no_card: {p}");
        }
    }

    #[test]
    fn pull_card_shows_preview_pill_and_revalidates_for_open_pr_and_hides_for_closed_or_merged() {
        use rune::{Env, Runtime};
        use std::time::{Duration, Instant};

        const LINK: &str = "https://preview.example.com/pr-12/";
        let mut s = State {
            ready: true,
            ..State::default()
        };
        assert!(open_link_with(
            &mut s,
            "https://github.com/org/web/pull/12",
            "team-github"
        ));
        let detail = path(s.connector_widgets.pull.as_ref().unwrap());
        let preview = preview_path("team-github", "org/web", 12);
        s.actions.clear();

        // Answering with an OPEN PR automatically triggers the team preview fetch.
        super::super::answer(
            &mut s,
            detail.clone(),
            Ok(json!({
                "number": 12,
                "subject": "Preview UI",
                "state": "OPEN",
                "head_sha": "sha-open",
                "labels": [{"label": "开放中"}],
            })),
        );
        assert!(s.connector_widgets.reading.contains(&preview));
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == &preview))
        );
        s.actions.clear();

        super::super::answer(
            &mut s,
            preview.clone(),
            Ok(json!({
                "repo": "org/web",
                "number": 12,
                "state": "OPEN",
                "head_sha": "sha-open",
                "preview": {"status": "pending"},
            })),
        );
        let mut rt = Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (720.0, 520.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("pull-card-preview-status").is_some());
        assert!(rt.find("pull-card-preview-open").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|el| { el.text.as_deref() == Some(tr("预览构建中").as_str()) })
        );

        // Gentle poll triggers after 8s while pending.
        rt.update(|s, tx| {
            let later = Instant::now() + Duration::from_secs(9);
            poll_preview(s, later, tx);
        });
        assert!(rt.state.connector_widgets.reading.contains(&preview));
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == &preview))
        );
        rt.update(|s, _| s.actions.clear());

        rt.update(|s, _| {
            super::super::answer(
                s,
                preview.clone(),
                Ok(json!({
                    "repo": "org/web",
                    "number": 12,
                    "state": "OPEN",
                    "head_sha": "sha-open",
                    "preview": {"status": "failed"},
                })),
            );
        });
        rt.frame(0.0);
        assert!(rt.find("pull-card-preview-status").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|el| { el.text.as_deref() == Some(tr("预览失败").as_str()) })
        );

        rt.update(|s, _| {
            s.panel_cache.insert(
                preview.clone(),
                json!({
                    "repo": "org/web",
                    "number": 12,
                    "state": "OPEN",
                    "head_sha": "sha-open",
                    "preview": {"status": "ready", "url": LINK},
                }),
            );
            s.actions.clear();
        });
        rt.settle_all();
        rt.frame(0.0);
        let (bx, by) = rt.find("pull-card-preview-open").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::ReadPanel(p)] if p == &preview),
            "expected ReadPanel({preview}), got {} actions, reading={:?}, pending_open={:?}",
            rt.state.actions.len(),
            rt.state.connector_widgets.reading,
            rt.state
                .connector_widgets
                .pull
                .as_ref()
                .and_then(|p| p.pending_preview_open.as_ref())
        );
        rt.update(|s, _| s.actions.clear());

        // Refuses to open if head_sha changed on revalidation.
        rt.update(|s, _| {
            super::super::answer(
                s,
                preview.clone(),
                Ok(json!({
                    "repo": "org/web",
                    "number": 12,
                    "state": "OPEN",
                    "head_sha": "sha-changed",
                    "preview": {"status": "ready", "url": LINK},
                })),
            );
        });
        assert!(rt.state.actions.is_empty());

        // Refuses to open if PR closed during revalidation.
        rt.frame(0.0);
        let (bx, by) = rt.find("pull-card-preview-open").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        rt.update(|s, _| {
            s.actions.clear();
            super::super::answer(
                s,
                preview.clone(),
                Ok(json!({
                    "repo": "org/web",
                    "number": 12,
                    "state": "CLOSED",
                    "head_sha": "sha-changed",
                    "preview": {"status": "ready", "url": LINK},
                })),
            );
        });
        assert!(rt.state.actions.is_empty());
        rt.frame(0.0);
        assert!(rt.find("pull-card-preview-open").is_none());

        // Opens when state is OPEN and head_sha matches.
        rt.update(|s, _| {
            s.panel_cache.insert(
                preview.clone(),
                json!({
                    "repo": "org/web",
                    "number": 12,
                    "state": "OPEN",
                    "head_sha": "sha-final",
                    "preview": {"status": "ready", "url": LINK},
                }),
            );
            s.actions.clear();
        });
        rt.frame(0.0);
        let (bx, by) = rt.find("pull-card-preview-open").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        rt.update(|s, _| {
            s.actions.clear();
            super::super::answer(
                s,
                preview.clone(),
                Ok(json!({
                    "repo": "org/web",
                    "number": 12,
                    "state": "OPEN",
                    "head_sha": "sha-final",
                    "preview": {"status": "ready", "url": LINK},
                })),
            );
        });
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::OpenUrl(url)] if url == LINK
        ));

        // Closed or merged PR hides preview completely and does not fetch /pull/preview.
        for (state_label, label) in [("CLOSED", "已关闭"), ("MERGED", "已合并")] {
            rt.update(|s, _| {
                s.panel_cache.insert(
                    detail.clone(),
                    json!({
                        "number": 12,
                        "subject": "Preview UI",
                        "state": state_label,
                        "labels": [{"label": label}],
                    }),
                );
                s.panel_cache.insert(
                    preview.clone(),
                    json!({
                        "repo": "org/web",
                        "number": 12,
                        "state": "OPEN",
                        "head_sha": "sha-final",
                        "preview": {"status": "ready", "url": LINK},
                    }),
                );
            });
            rt.frame(0.0);
            assert!(rt.find("pull-card-preview-open").is_none(), "{state_label}");
            assert!(
                rt.find("pull-card-preview-status").is_none(),
                "{state_label}"
            );
            assert!(
                !reading(&rt.state).contains(&preview),
                "closed/merged PR must not schedule preview reads: {state_label}"
            );
        }
    }

    #[test]
    fn read_only_team_member_can_handoff_to_personal_bots_while_write_stays_blocked() {
        let s = State {
            developer: true,
            ready: true,
            boot: json!({"team": {"admin": false}}),
            islands: vec![json!({"id": "tgh", "kind": "team-github", "read_only": true})],
            bots: vec![
                json!({"id": "own", "name": "Own", "main": true}),
                json!({"id": "room", "name": "Room", "members": []}),
                json!({"id": "staff", "name": "Staff", "team": {"role": "member"}}),
            ],
            selected: Some("staff".into()),
            ..State::default()
        };
        let team_pull = Pull::new("team-github", "co/app".into(), 5, false, false);
        let pull_data = json!({"number": 5, "subject": "Shared PR"});
        assert!(!can_write(&s, &team_pull));
        assert!(can_handoff(&s, &team_pull, &pull_data));
        assert_eq!(handoff_bots(&s, &team_pull), [("own", "Own")]);
        assert_eq!(
            target_handoff_bot(&s, &team_pull, &pull_data),
            Some(("own".into(), None))
        );
    }

    #[test]
    fn inline_thread_reply_posts_in_reply_to_and_clears_on_success() {
        let mut s = State {
            developer: true,
            ready: true,
            ..State::default()
        };
        let pull = Pull::new("github", "org/app".into(), 11, false, true);
        let detail = path(&pull);
        s.panel_cache.insert(
            detail.clone(),
            json!({
                "number": 11,
                "subject": "Thread test",
                "state": "OPEN",
                "labels": [{"label": "开放中"}],
                "review_threads": [{
                    "id": "th-1",
                    "path": "src/lib.rs",
                    "line": 42,
                    "resolved": false,
                    "comments": [{"id": 9001, "author": "alice", "body": "Please rename"}]
                }]
            }),
        );
        s.connector_widgets.pull = Some(pull);
        s.panel = Some(CARD.into());

        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (720.0, 900.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (tx, ty) = rt.find("pull-thread-reply-toggle-9001").unwrap();
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        assert!(rt.find("pull-thread-reply-box").is_some());

        rt.update(|s, _| {
            s.edits.insert(
                THREAD_REPLY_KEY.into(),
                rune::TextEdit::new("Done, renamed!"),
            );
        });
        rt.settle_all();
        rt.frame(0.0);
        let (sx, sy) = rt.find("pull-thread-reply-send").unwrap();
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);

        let w_path = write_path("github", "comment");
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ConnectorWrite(p, body))
                if p == &w_path
                    && body["body"] == "Done, renamed!"
                    && body["in_reply_to"] == 9001
        ));

        rt.update(|s, _| {
            super::super::answer(s, w_path, Ok(json!({"ok": true, "id": 9002})));
        });
        assert!(!rt.state.edits.contains_key(THREAD_REPLY_KEY));
        assert!(
            rt.state
                .connector_widgets
                .pull
                .as_ref()
                .unwrap()
                .replying_thread
                .is_none()
        );
    }

    #[test]
    fn files_tab_retry_reloads_only_files_path_without_wiping_project_updates_cache() {
        let mut s = State {
            developer: true,
            ready: true,
            ..State::default()
        };
        let mut pull = Pull::new("github", "org/app".into(), 11, false, true);
        pull.tab = PullTab::Files;
        pull.files_pages = 1;
        let feed_path = "/project-updates?repos=org%2Fapp".to_owned();
        let detail = path(&pull);
        let first_files = files_path("github", "org/app", 11, 1);
        s.panel_cache
            .insert(feed_path.clone(), json!({"projects": []}));
        s.panel_cache.insert(
            detail.clone(),
            json!({
                "number": 11,
                "subject": "Retry test",
                "state": "OPEN",
                "labels": [{"label": "开放中"}]
            }),
        );
        s.panel_cache.insert(
            first_files.clone(),
            json!({"error": "Upstream timeout", "status": 502}),
        );
        s.connector_widgets.pull = Some(pull);
        s.panel = Some(CARD.into());

        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (720.0, 720.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (rx, ry) = rt
            .find("pull-files-retry")
            .expect("pull-files-retry button");
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);

        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == &first_files))
        );
        assert!(rt.state.panel_cache.contains_key(&feed_path));
        assert!(rt.state.panel_cache.contains_key(&detail));
        assert!(!rt.state.panel_cache.contains_key(&first_files));
    }

    #[test]
    fn a_note_goes_along_to_another_line_and_comes_back_with_its_card() {
        let number = 12;
        let mut pull = Pull::new("github", "org/app".into(), number, false, true);
        pull.tab = PullTab::Files;
        pull.files_pages = 1;
        let detail = path(&pull);
        let files = files_path("github", "org/app", number, 1);
        let answers = [
            (
                detail,
                json!({"number": number, "state": "OPEN", "head_sha": "abc", "review_threads": [
                    {"id": "a", "path": "a.rs", "line": 1, "comments": [{"id": 1, "body": "One"}]},
                    {"id": "b", "path": "a.rs", "line": 2, "comments": [{"id": 2, "body": "Two"}]},
                ]}),
            ),
            (
                files,
                json!({"files": [{"path": "a.rs", "status": "modified",
                    "patch": "@@ -1,1 +1,2 @@\n-old\n+new\n+more"}]}),
            ),
        ];
        let mut s = State {
            developer: true,
            ready: true,
            ..State::default()
        };
        s.panel_cache.extend(answers.clone());
        s.connector_widgets.pull = Some(pull);
        s.panel = Some(CARD.into());
        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (720.0, 1200.0),
            rune::Env::new(false, 1.0),
        );
        let press = |rt: &mut rune::Runtime<State>, key: &str| {
            rt.settle_all();
            rt.frame(0.0);
            let found = rt.elements().into_iter().find_map(|e| {
                let [x, y, w, h] = e.rect;
                e.key
                    .is_some_and(|k| k.starts_with(key))
                    .then_some((x + w / 2.0, y + h / 2.0))
            });
            let (x, y) = found.unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
        };
        for (first, second, words) in [
            (
                "pull-diff-a.rs-RIGHT-1-",
                "pull-diff-a.rs-RIGHT-2-",
                INLINE_BODY_KEY,
            ),
            (
                "pull-thread-reply-toggle-1",
                "pull-thread-reply-toggle-2",
                THREAD_REPLY_KEY,
            ),
        ] {
            press(&mut rt, first);
            rt.state
                .edits
                .insert(words.into(), rune::TextEdit::new("Why?"));
            press(&mut rt, second);
            assert_eq!(rt.state.edits[words].text, "Why?", "{words}");
        }
        let place = |s: &State| {
            let pull = s.connector_widgets.pull.as_ref().unwrap();
            let line = pull.inline_target.as_ref().map(|target| target.line);
            let thread = pull.replying_thread.as_ref().map(|(_, id)| *id);
            (pull.tab == PullTab::Files, line, thread)
        };
        assert_eq!(place(&rt.state), (true, Some(2), Some(2)));
        rt.update(|s, _| {
            close(s);
            assert!(!s.edits.contains_key(INLINE_BODY_KEY));
            show(
                s,
                Pull::new("github", "org/app".into(), number, false, true),
            );
            assert_eq!(s.edits[INLINE_BODY_KEY].text, "Why?");
            assert_eq!(s.edits[THREAD_REPLY_KEY].text, "Why?");
        });
        assert_eq!(place(&rt.state), (true, Some(2), Some(2)));
        // One of the two is sent and answered after the card went away: only the other is left.
        rt.update(|s, _| {
            send_write(s, WriteKind::ThreadReply, "comment", json!({}));
            close(s);
            super::super::answer(s, write_path("github", "comment"), Ok(json!({"ok": true})));
            show(
                s,
                Pull::new("github", "org/app".into(), number, false, true),
            );
            assert_eq!(s.edits[INLINE_BODY_KEY].text, "Why?");
            assert!(!s.edits.contains_key(THREAD_REPLY_KEY));
        });
        assert_eq!(place(&rt.state), (true, Some(2), None));
    }

    #[test]
    fn pull_files_github_full_link_has_capsule_role_focus_and_press() {
        let mut s = State {
            developer: true,
            ready: true,
            ..State::default()
        };
        let mut pull = Pull::new("github", "org/app".into(), 12, false, true);
        pull.tab = PullTab::Files;
        pull.files_pages = 1;
        let detail = path(&pull);
        let first_files = files_path("github", "org/app", 12, 1);
        s.panel_cache.insert(
            detail,
            json!({
                "number": 12,
                "subject": "Truncated diff test",
                "state": "OPEN",
                "labels": [{"label": "开放中"}]
            }),
        );
        s.panel_cache.insert(
            first_files,
            json!({
                "files": [
                    {
                        "path": "src/main.rs",
                        "status": "modified",
                        "additions": 2,
                        "deletions": 1,
                        "patch": "@@ -1,1 +1,2 @@\n-old\n+new\n+more"
                    }
                ],
                "truncated": true,
                "hasMore": false
            }),
        );
        s.connector_widgets.pull = Some(pull);
        s.panel = Some(CARD.into());

        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (720.0, 720.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let link = rt
            .elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("pull-files-github-full"))
            .expect("pull-files-github-full link");
        assert_eq!(link.role, "link");
        assert!(link.focusable);
        assert!((link.rect[3] - 24.0).abs() < 0.5, "expected 24pt capsule");

        let (lx, ly) = rt.find("pull-files-github-full").unwrap();
        rt.pointer_down(lx, ly);
        rt.pointer_up(lx, ly);
        rt.frame(0.0);
        assert!(rt.state.actions.iter().any(|action| matches!(
            action,
            Action::OpenUrl(url) if url.ends_with("/org/app/pull/12/files")
        )));
    }

    #[test]
    fn checks_tab_omits_duplicate_fix_bot_and_inline_editor_localizes_side_labels() {
        // Failed checks banner renders without duplicate pull-checks-fix-bot (both with and without a configured Bot).
        for bots in [
            Vec::new(),
            vec![json!({"id": "b1", "name": "Dev Bot", "main": true})],
        ] {
            let mut s = State {
                developer: true,
                ready: true,
                bots,
                ..State::default()
            };
            let mut pull = Pull::new("github", "org/app".into(), 12, false, true);
            pull.tab = PullTab::Checks;
            let detail = path(&pull);
            s.panel_cache.insert(
                detail,
                json!({
                    "number": 12,
                    "subject": "Checks test",
                    "state": "OPEN",
                    "checks": [
                        {"name": "ci/build", "status": "failed"},
                        {"name": "ci/lint", "status": "passed"}
                    ]
                }),
            );
            s.connector_widgets.pull = Some(pull);
            s.panel = Some(CARD.into());

            let mut rt = rune::Runtime::new(
                s,
                |s, _| card(s, &crate::theme::kit(false)),
                (720.0, 720.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("1 项检查未通过"))
            );
            assert!(rt.find("pull-checks-fix-bot").is_none());
        }

        let render_side = |side: &'static str| {
            let mut s = State {
                ready: true,
                ..State::default()
            };
            let mut pull = Pull::new("github", "org/app".into(), 12, false, true);
            pull.inline_target = Some(InlineTarget {
                path: "src/lib.rs".into(),
                line: 10,
                side,
                excerpt: "let x = 1;".into(),
            });
            s.panel_cache.insert(
                path(&pull),
                json!({"number": 12, "head_sha": "abc123", "state": "OPEN"}),
            );
            s.connector_widgets.pull = Some(pull);
            let mut rt = rune::Runtime::new(
                s,
                |s, _| {
                    let pull = s.connector_widgets.pull.as_ref().unwrap();
                    let target = pull.inline_target.as_ref().unwrap();
                    inline_editor(
                        s,
                        &crate::theme::kit(false),
                        pull,
                        &s.panel_cache[&path(pull)],
                        target,
                    )
                },
                (520.0, 260.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt
        };
        assert!(
            render_side("LEFT")
                .elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("src/lib.rs:10 (旧版)"))
        );
        assert!(
            render_side("RIGHT")
                .elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("src/lib.rs:10 (新版)"))
        );
    }
}
