//! One PR as a 3-tab review workbench card over the window: what a PR's row in the GitHub widget
//! opens, in place of a browser. Every opening reads the PR again, since its keys approve and merge
//! the commit on screen; GitHub's own page stays one key away in the header.
use super::card;
use super::*;
use crate::theme::{self, radius};
use crate::view::badge::{Tone, badge};
use crate::view::panels::{icons as picons, quiet_action, small_action, small_primary};
use crate::view::readable::readable_memo;
use crate::view::tabs::{choices, named};
use crate::view::timeline::approvals::label as muted;
use crate::view::{changes, code_block, diff, link_capsule, loading, markdown, menu::Menu, reader};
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

const MERGE_METHODS: [(&str, &str); 3] = [
    ("squash", "Squash"),
    ("merge", "Merge"),
    ("rebase", "Rebase"),
];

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

#[derive(Default)]
pub(crate) struct Pull {
    pub(super) kind: &'static str,
    pub(super) repo: String,
    number: u64,
    private: bool,
    external_fallback: bool,
    return_panel: Option<String>,
    tab: PullTab,
    files_pages: u32,
    collapsed_files: HashSet<String>,
    inline_target: Option<InlineTarget>,
    replying_thread: Option<(String, u64)>,
    confirm_merge: bool,
    merge_method: usize,
    pending_write: Option<WriteKind>,
    write_status: Option<String>,
    write_error: Option<String>,
    /// The head commits that the parts read so far end at, the latest answer's last, to tell when
    /// new commits arrive.
    heads: Vec<String>,
    preview_polls: u8,
    preview_next_due: Option<std::time::Instant>,
    /// `(head_sha, wait_for_fresh)` for click-time preview revalidation.
    pending_preview_open: Option<(String, bool)>,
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
            ..Self::default()
        }
    }

    pub(crate) fn reset_preview(&mut self) {
        self.pending_preview_open = None;
        self.preview_polls = 0;
        self.preview_next_due = None;
    }
}

fn with_pull(s: &mut State, f: impl FnOnce(&mut Pull)) {
    if let Some(p) = s.connector_widgets.pull.as_mut() {
        f(p);
    }
}

#[cfg(test)]
pub(crate) fn show_tab_for_test(s: &mut State, tab: PullTab) {
    with_pull(s, |c| {
        c.tab = tab;
        if tab == PullTab::Files && c.files_pages == 0 {
            c.files_pages = 1;
        }
    });
}

#[cfg(test)]
pub(crate) fn active_paths_for_test(s: &State) -> Option<(String, String)> {
    let p = s.connector_widgets.pull.as_ref()?;
    Some((path(p), files_path(p.kind, &p.repo, p.number, 1)))
}

pub(super) fn reads(path: &str) -> bool {
    super::route(path).1.starts_with("/project-updates/pull?")
}
pub(super) fn files_reads(path: &str) -> bool {
    super::route(path)
        .1
        .starts_with("/project-updates/pull/files?")
}
pub(super) fn preview_reads(path: &str) -> bool {
    super::route(path)
        .1
        .starts_with("/project-updates/pull/preview?")
}
pub(super) fn writes(path: &str) -> bool {
    matches!(
        super::route(path).1,
        "/project-updates/pull/review"
            | "/project-updates/pull/comment"
            | "/project-updates/pull/merge"
    )
}
fn writing(s: &State) -> bool {
    card::writing(s, writes)
}

fn is_read_only_team(s: &State, pull: &Pull) -> bool {
    super::team(pull.kind)
        && s.islands
            .iter()
            .find(|item| item["kind"] == "team-github")
            .is_some_and(super::read_only)
}

pub(crate) fn can_write(s: &State, pull: &Pull) -> bool {
    s.developer
        && (!super::team(pull.kind)
            || (s.hooks.session().is_team_admin(s) && !is_read_only_team(s, pull)))
}

fn page(pull: &Pull, private: bool) -> String {
    github_page(&format!("/{}/pull/{}", pull.repo, pull.number), private)
}

pub(crate) fn link(s: &State) -> Option<String> {
    s.connector_widgets
        .pull
        .as_ref()
        .map(|p| page(p, p.private))
}

pub(super) fn missing(s: &mut State, asked: &str) {
    s.connector_widgets.no_card[super::route(asked).0] = true;
    let Some(pull) = s
        .connector_widgets
        .pull
        .as_ref()
        .filter(|p| path(p) == asked)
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

fn pull_route(kind: &str, sub: &str, repo: &str, number: u64, tail: &str) -> String {
    let repo: String = url::form_urlencoded::byte_serialize(repo.as_bytes()).collect();
    super::at(
        kind,
        &format!("/project-updates/pull{sub}?repo={repo}&number={number}{tail}"),
    )
}

pub(super) fn path(pull: &Pull) -> String {
    pull_route(pull.kind, "", &pull.repo, pull.number, "")
}

pub(super) fn files_path(kind: &str, repo: &str, number: u64, page: u32) -> String {
    pull_route(kind, "/files", repo, number, &format!("&page={page}"))
}

pub(super) fn preview_path(kind: &str, repo: &str, number: u64) -> String {
    pull_route(kind, "/preview", repo, number, "")
}

pub(super) fn write_path(kind: &str, action: &str) -> String {
    super::at(kind, &format!("/project-updates/pull/{action}"))
}

/// The commit the changes on screen end at. They are read apart from the rest of the card, and a
/// push can come in between. An older server does not say it.
fn shown_head(s: &State, pull: &Pull, pull_data: &Value) -> Option<String> {
    (1..=pull.files_pages)
        .find_map(|page| {
            s.panel_cache
                .get(&files_path(pull.kind, &pull.repo, pull.number, page))?
                .str_nonempty("head_sha")
        })
        .or_else(|| pull_data.str_nonempty("head_sha"))
        .map(str::to_owned)
}

/// A part of the open PR came: the card itself or a page of its changes. Each is read on its own,
/// so a push can come between any two, and whichever part shows it first says so and ends a merge
/// that waits to be confirmed. True when others were dropped and are to be asked for again.
pub(super) fn head_read(s: &mut State, asked: &str, part: &Value) -> bool {
    // An older server does not say which commit the changes end at.
    let Some(head) = part.str_nonempty("head_sha") else {
        return false;
    };
    if !reading(s).iter().any(|path| path == asked) {
        return false;
    }
    let Some(pull) = s.connector_widgets.pull.as_mut() else {
        return false;
    };
    let same = pull.heads.last().is_none_or(|last| last == head);
    let known = pull.heads.iter().position(|seen| seen == head);
    if let Some(at) = known {
        pull.heads.remove(at);
    }
    pull.heads.push(head.to_owned());
    if same {
        return false;
    }
    pull.write_error = Some(tr("PR 有新的提交，请重新查看改动。"));
    pull.confirm_merge = false;
    // GitHub's answers can lag behind one another. The card goes once for each commit, with its
    // checks of another; else it and the changes would drop each other over and over.
    drop_parts(s, known.is_none());
    true
}

/// Drops the changes of the open PR, and with `card_too` the rest of it, those still on their way
/// too: a page of changes from before a push may not stand beside one from after it.
fn drop_parts(s: &mut State, card_too: bool) {
    let Some(pull) = s.connector_widgets.pull.as_mut() else {
        return;
    };
    pull.reset_preview();
    let detail = path(pull);
    let preview = preview_path(pull.kind, &pull.repo, pull.number);
    let files = pull_route(pull.kind, "/files", &pull.repo, pull.number, "&");
    super::discard_paths(s, |path| {
        (card_too && path == detail) || path == preview || path.starts_with(&files)
    });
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
    let item = s.islands.iter().find(|i| i["id"] == id);
    let Some(kind) = item
        .and_then(super::kind)
        .filter(|k| super::app(k) == "github")
    else {
        return false;
    };
    let (Some(repo), Some(number)) = (pull["repo"].as_str(), pull["number"].as_u64()) else {
        return false;
    };
    if item.is_some_and(super::read_only)
        && !s
            .panel_cache
            .get(super::TEAM_FEED)
            .is_some_and(|f| super::team_project_visible(f, repo))
    {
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
    if let Some((kept, words)) = card::take_draft(&mut s.connector_widgets.pull_drafts, |(k, _)| {
        path(k) == detail_path
    }) {
        // Back to the tab, line or thread the words belong to.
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
            heads: kept.heads,
            ..pull
        };
    }
    pull.return_panel = if again { over } else { s.panel.take() };
    s.connector_widgets.pull = Some(pull);
    let outdated = s.connector_widgets.discarded.contains(&detail_path);
    drop_parts(s, true);
    if !outdated {
        // The card itself may be on its way already. Its changes are read after it.
        s.connector_widgets.discarded.remove(&detail_path);
    }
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

fn send_write(s: &mut State, write_kind: WriteKind, action: &str, mut body: Value) {
    let Some(pull) = s
        .connector_widgets
        .pull
        .as_ref()
        .filter(|p| s.ready && !writing(s) && can_write(s, p))
    else {
        return;
    };
    body["repo"] = json!(pull.repo);
    body["number"] = json!(pull.number);
    let path = write_path(pull.kind, action);
    for (kept, _) in &mut s.connector_widgets.pull_drafts {
        kept.pending_write = None;
    }
    if let Some(pull) = s.connector_widgets.pull.as_mut() {
        pull.pending_write = Some(write_kind);
        pull.write_error = None;
        pull.write_status = None;
    }
    card::send_write(s, path, body);
}

fn submit_edit(
    s: &mut State,
    edit_key: &'static str,
    write_kind: WriteKind,
    action: &str,
    require_body: bool,
    mut payload: Value,
) {
    let body = s.edit(edit_key).text.trim().to_owned();
    if require_body && body.is_empty() {
        super::super::field::ask_for(s, edit_key, |s| s.edit_mut(edit_key));
        return;
    }
    if !body.is_empty() {
        payload["body"] = json!(body);
    }
    send_write(s, write_kind, action, payload);
}

fn refusal(reply: Result<Value, String>) -> Option<String> {
    match reply {
        Ok(v) if v["ok"] == true => None,
        Ok(v) => Some(card::non_empty_or(v["error"].as_str(), "操作失败。")),
        Err(e) => Some(e),
    }
}

pub(super) fn wrote(s: &mut State, route_path: &str, reply: Result<Value, String>) {
    let (slot, _) = super::route(route_path);
    let kind = ["github", "team-github"][slot];
    let pending = s
        .connector_widgets
        .pull
        .as_mut()
        .filter(|p| super::slot(p.kind) == slot)
        .and_then(|p| p.pending_write.take());
    let Some(write_kind) = pending else {
        let drafts = &mut s.connector_widgets.pull_drafts;
        if let Some(i) = drafts
            .iter()
            .position(|(k, _)| k.pending_write.is_some() && super::slot(k.kind) == slot)
        {
            let (kept, words) = drafts.remove(i);
            let open = s.connector_widgets.pull.replace(kept);
            let edits = std::mem::take(&mut s.edits);
            s.edits
                .extend(words.into_iter().map(|(k, w)| (k.into(), w)));
            wrote(s, route_path, reply);
            put_away(s);
            s.connector_widgets.pull = open;
            s.edits = edits;
        } else if let Some(error) = refusal(reply) {
            // The card is gone, and with it the place to say so.
            s.error = Some(error);
        } else {
            super::refresh_feed(s, kind);
        }
        return;
    };
    if let Some(error) = refusal(reply) {
        if let Some(pull) = s.connector_widgets.pull.as_mut() {
            pull.write_error = Some(error);
            pull.write_status = None;
            // New commits are a reason to refuse. The parts on screen stay until they are found.
            let detail = path(pull);
            super::reload(s, detail);
        }
        return;
    }
    let (edit_key, status) = match write_kind {
        WriteKind::Comment => (Some(REVIEW_BODY_KEY), "评论已发布。"),
        WriteKind::Review => (Some(REVIEW_BODY_KEY), "审阅已提交。"),
        WriteKind::ThreadReply => (Some(THREAD_REPLY_KEY), "评论已发布。"),
        WriteKind::InlineComment => (Some(INLINE_BODY_KEY), "评论已发布。"),
        WriteKind::Merge => (None, "PR 已合并。"),
    };
    if let Some(key) = edit_key {
        s.edits.remove(key);
    }
    if let Some(pull) = s.connector_widgets.pull.as_mut() {
        match write_kind {
            WriteKind::ThreadReply => pull.replying_thread = None,
            WriteKind::InlineComment => pull.inline_target = None,
            WriteKind::Merge => pull.confirm_merge = false,
            _ => {}
        }
        pull.write_error = None;
        pull.write_status = Some(tr(status));
    }
    drop_parts(s, true);
    super::refresh_feed(s, kind);
}

fn dispatch_read(s: &mut State, path: String) {
    if s.ready && s.connector_widgets.reading.insert(path.clone()) {
        s.dispatch(Action::ReadPanel(path));
    }
}

fn request_preview_open(s: &mut State, expected_sha: String) {
    if !s.ready || s.panel.as_deref() != Some(CARD) {
        return;
    }
    let Some(preview) = s.connector_widgets.pull.as_ref().and_then(|p| {
        p.pending_preview_open
            .is_none()
            .then(|| preview_path(p.kind, &p.repo, p.number))
    }) else {
        return;
    };
    if s.panel_cache
        .get(&preview)
        .and_then(|v| v["head_sha"].as_str())
        != Some(expected_sha.as_str())
    {
        return with_pull(s, |p| {
            p.write_error = Some(tr("PR 有新的提交，预览已更新，请重新打开预览。"))
        });
    }
    let wait_for_fresh = s.connector_widgets.reading.contains(&preview);
    with_pull(s, |p| {
        p.write_error = None;
        p.pending_preview_open = Some((expected_sha, wait_for_fresh));
    });
    if !wait_for_fresh {
        dispatch_read(s, preview);
    }
}

pub(super) fn preview_answered(s: &mut State, route_path: String, reply: Result<Value, String>) {
    let matches_open = s
        .connector_widgets
        .pull
        .as_ref()
        .is_some_and(|p| preview_path(p.kind, &p.repo, p.number) == route_path);
    if matches_open
        && let Some(p) = s.connector_widgets.pull.as_mut()
        && let Some((_, wait)) = p.pending_preview_open.as_mut()
        && *wait
    {
        *wait = false;
        if s.ready && s.panel.as_deref() == Some(CARD) {
            dispatch_read(s, route_path);
        } else {
            p.pending_preview_open = None;
        }
        return;
    }
    let pending_open = matches_open
        .then(|| {
            s.connector_widgets
                .pull
                .as_mut()
                .and_then(|p| p.pending_preview_open.take())
        })
        .flatten();
    match &reply {
        Ok(v) => {
            s.panel_cache.insert(route_path.clone(), v.clone());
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
    if matches_open {
        with_pull(s, |p| {
            p.preview_next_due = (reply.as_ref().is_ok_and(changes::preview_is_pending)
                && p.preview_polls < changes::MAX_PENDING_POLLS)
                .then(|| std::time::Instant::now() + changes::pending_backoff(p.preview_polls));
        });
    }
    if let Some((expected_sha, _)) = pending_open
        && s.panel.as_deref() == Some(CARD)
        && s.ready
        && let Ok(v) = reply
    {
        let msg = if !changes::preview_is_open(&v) {
            Some(tr("此 PR 已关闭或合并，预览不可用。"))
        } else if v["head_sha"].as_str() != Some(expected_sha.as_str()) {
            Some(tr("PR 有新的提交，预览已更新，请重新打开预览。"))
        } else if let Some(url) = changes::preview_url(&v["preview"]) {
            s.dispatch(Action::OpenUrl(url));
            None
        } else {
            Some(tr("当前没有可用的预览链接。"))
        };
        with_pull(s, |p| p.write_error = msg);
    }
}

pub(crate) fn poll_preview(s: &mut State, now: std::time::Instant, tx: &mut rune::Tx) {
    if !s.ready || s.fixture || s.panel.as_deref() != Some(CARD) {
        return;
    }
    let Some((detail, preview)) = s
        .connector_widgets
        .pull
        .as_ref()
        .map(|p| (path(p), preview_path(p.kind, &p.repo, p.number)))
    else {
        return;
    };
    if !s.panel_cache.get(&detail).is_some_and(is_open)
        || s.connector_widgets.reading.contains(&preview)
    {
        return;
    }
    let Some(cached) = s.panel_cache.get(&preview) else {
        return dispatch_read(s, preview);
    };
    if changes::preview_is_pending(cached) {
        let step = s.connector_widgets.pull.as_mut().and_then(|p| {
            changes::step_preview_poll(&mut p.preview_polls, &mut p.preview_next_due, now)
        });
        match step {
            Some(None) => dispatch_read(s, preview),
            Some(Some(wait)) => tx.wake_after(wait),
            None => {}
        }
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

const SHOWN_CACHE_CAP: usize = 128;

thread_local! {
    static SHOWN_CACHE: std::cell::RefCell<crate::view::StrCache<std::sync::Arc<str>>> =
        std::cell::RefCell::new(crate::view::BoundedCache::with_cap(SHOWN_CACHE_CAP));
}

pub(in crate::view) fn clear_cache() {
    SHOWN_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn shown_cached(words: &str) -> std::sync::Arc<str> {
    SHOWN_CACHE.with(|cache| {
        cache
            .borrow_mut()
            .get_or_insert_str(words, |_| 0, |_| shown(words).into())
    })
}

fn cache_rev(s: &State, key: &str) -> u64 {
    if s.panel_cache.contains_key(key) {
        s.panel_cache.revision(key)
    } else {
        0
    }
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
    let base = el()
        .size(size, size)
        .radius(radius::PILL)
        .clip_rounded(radius::PILL)
        .fill(theme::mix_oklab(theme::lifted_fill(k), k.c.bg_accent, 0.14))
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
        None => base.center().child(card::label(
            k,
            login.chars().take(1).collect::<String>().to_uppercase(),
            12.0,
            500.0,
            k.c.text_accent,
        )),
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
    card::h(8.0)
        .child(portrait(s, k, pull, login, 24.0))
        .child(card::label(k, login, 13.0, 600.0, k.c.text_base).max_lines(1))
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

fn target_handoff_bot(
    s: &State,
    pull: &Pull,
    pull_data: &Value,
) -> Option<(String, Option<String>)> {
    if is_read_only_team(s, pull) {
        return super::preferred_bot(s, "github");
    }
    if let Some(t) = super::tracked_bot(pull_data)
        && let Some((id, _)) = handoff_bots(s, pull)
            .into_iter()
            .find(|(id, _)| t["bot_id"] == *id)
    {
        return Some((
            id.to_owned(),
            t.str_nonempty("thread_id").map(str::to_owned),
        ));
    }
    super::preferred_bot(s, pull.kind)
}

fn handoff_bots<'a>(s: &'a State, pull: &Pull) -> Vec<(&'a str, &'a str)> {
    let team_scope = super::team(pull.kind) && !is_read_only_team(s, pull);
    s.work_bots()
        .filter(|b| b["team"].is_object() == team_scope && !b["members"].is_array())
        .filter_map(|b| {
            Some((
                b.str_nonempty("id")?,
                b.str_nonempty("name")
                    .unwrap_or_else(|| b["id"].as_str().unwrap_or("")),
            ))
        })
        .collect()
}

fn build_pr_summary(pull: &Pull, pull_data: &Value, private: bool, failed: &[String]) -> String {
    let mut lines = vec![
        format!(
            "PR #{} {}",
            pull.number,
            pull_data["subject"].as_str().unwrap_or("")
        ),
        page(pull, private),
    ];
    if let (Some(h), Some(b)) = (
        pull_data.str_nonempty("head"),
        pull_data.str_nonempty("base"),
    ) {
        lines.push(format!("{h} → {b}"));
    }
    if !failed.is_empty() {
        lines.push(format!("{}: {}", tr("失败检查"), failed.join(", ")));
    }
    lines.join("\n")
}

fn header_handoff(s: &State, k: &Kit, pull: &Pull) -> Option<El> {
    if handoff_bots(s, pull).is_empty() {
        return None;
    }
    const KEY: &str = "pull-handoff-bot";
    let open =
        s.panel.as_deref() == Some(BOT_MENU) && pull.handing.is_some_and(|(at, _)| at == KEY);
    s.motion.mark_mounted_anchor(KEY);
    let look = if open {
        crate::view::icon_key::Look::secondary()
    } else {
        crate::view::icon_key::Look::default()
    }
    .disabled(!s.ready);
    Some(
        crate::view::icon_key::icon_key(
            KEY,
            tr("交给 Bot 处理"),
            &picons::BOT,
            28.0,
            k,
            look,
            |s| open_bot_menu(s, KEY, false),
        )
        .expanded(open)
        .on_drawn_layout_tx(|s: &mut State, rect, tx| {
            s.motion.record_anchor(KEY, rect);
            tx.live_only();
        }),
    )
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
        theme::Button::new(tr(label))
            .compact()
            .variant(rune_kit::ButtonVariant::Neutral)
            .disabled(!s.ready)
            .on_press(move |s| open_bot_menu(s, key, fix_checks))
            .build_wrapped(k)
            .key(key)
            .role("button")
            .expanded(open)
            .on_drawn_layout_tx(move |s: &mut State, rect, tx| {
                s.motion.record_anchor(key, rect);
                tx.live_only();
            }),
    )
}

pub(crate) fn open_bot_menu(s: &mut State, key: &'static str, fix_checks: bool) {
    let Some(c) = s.connector_widgets.pull.as_mut() else {
        return;
    };
    c.handing = Some((key, fix_checks));
    s.menu_at = None;
    s.menu_over = s.panel.take().filter(|p| p == CARD);
    s.panel = Some(BOT_MENU.into());
}

pub(crate) fn bot_menu_anchor(s: &State) -> Option<String> {
    Some(s.connector_widgets.pull.as_ref()?.handing?.0.to_owned())
}

pub(crate) fn bot_menu(s: &State) -> Option<Menu> {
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
    let prompt = tr(if fix_checks {
        "请排查并修复这个 PR 失败的检查项。"
    } else {
        "请检查并处理这个 PR。"
    });
    let (usual, usual_thread) = target_handoff_bot(s, pull, pull_data).unzip();
    let mut list = Menu::new(240.0);
    for (id, name) in handoff_bots(s, pull) {
        let is_usual = usual.as_deref() == Some(id);
        let thread = is_usual.then(|| usual_thread.clone().flatten()).flatten();
        let (bot, qn, qt, pr) = (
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
                    card::handoff_note(
                        s,
                        (&bot, thread.as_deref()),
                        (qn.clone(), &qt, MAX_HANDOFF_QUOTE_BYTES),
                        &pr,
                        close_to_chat,
                    );
                },
            )
            .checked(is_usual);
    }
    Some(list)
}

pub(crate) fn close_bot_menu(s: &mut State) {
    s.menu_at = None;
    s.panel = s.menu_over.take();
    with_pull(s, |c| c.handing = None);
}

fn first_label_mark(pull_data: &Value) -> Option<Mark> {
    pull_data
        .list("labels")
        .first()
        .and_then(|i| i["label"].as_str())
        .map(mark)
}

fn is_open(pull_data: &Value) -> bool {
    pull_data["state"].as_str().map_or_else(
        || matches!(first_label_mark(pull_data), Some(Mark::Open | Mark::Draft)),
        |s| s.eq_ignore_ascii_case("OPEN"),
    )
}

fn tracking_bar(k: &Kit, pull_data: &Value) -> Option<El> {
    let tracker = super::tracked_bot(pull_data)?;
    let bot_id = tracker["bot_id"].as_str().unwrap_or("").to_owned();
    let bot_name = tracker.str_nonempty("bot_name").unwrap_or("Bot");
    let thread_id = tracker.str_nonempty("thread_id").map(str::to_owned);
    let caption = if tracker["following"] == true || tracker["working"] == true {
        t("由 {0} 自动跟进中", &[bot_name])
    } else {
        t("由 {0} 负责", &[bot_name])
    };
    let bar = card::wrap_row(8.0)
        .key("pull-tracking-bar")
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(rune::icon(&picons::BOT, 14.0).color(k.c.icon_base))
                .child(card::label(k, caption, 12.0, 500.0, k.c.text_base).wrap_anywhere()),
        )
        .children((!bot_id.is_empty()).then(|| {
            row().child(
                theme::Button::new(tr("跳到对话"))
                    .compact()
                    .variant(rune_kit::ButtonVariant::Neutral)
                    .on_press_tx(move |s, tx| {
                        close_to_chat(s);
                        s.select_bot_and_thread(&bot_id, thread_id.as_deref());
                        conversation::type_next(s, tx);
                    })
                    .build(k)
                    .key("pull-jump-thread"),
            )
        }));
    Some(card::sheet(k).child(bar))
}

fn tabs_bar(s: &State, k: &Kit, pull: &Pull, _pull_data: &Value) -> El {
    const STRIP: &str = "pull-card-tabs";
    let win_w = crate::view::island_dock::window_width(s);
    let pane_w = s.popouts.width.get().unwrap_or_else(|| {
        crate::view::card_window::frame(s, CARD, [win_w, 760.0], theme::zoom(s))
            .map_or(win_w, |[_, _, w, _]| w)
    });
    let iconic = pane_w < 520.0;
    let mut strip = choices(k, STRIP, "PR 视图");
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
            tr("改动文件"),
            &picons::FILE_TEXT,
        ),
        (
            PullTab::Checks,
            "pull-tab-checks",
            tr("检查"),
            &picons::SHIELD_CHECK,
        ),
    ] {
        strip = strip.child(named(
            s,
            k,
            STRIP,
            key,
            &label,
            glyph,
            iconic,
            pull.tab == tab,
            false,
            move |s| {
                with_pull(s, |c| {
                    c.tab = tab;
                    if tab == PullTab::Files && c.files_pages == 0 {
                        c.files_pages = 1;
                    }
                });
                if tab == PullTab::Files {
                    super::read(s);
                }
            },
        ));
    }
    let (pl, pr) = if pane_w > 0.0 && pane_w < 480.0 {
        (12.0, 12.0)
    } else {
        (20.0, 16.0)
    };
    row()
        .w_full()
        .justify_end()
        .center_y()
        .pl(pl)
        .pr(pr)
        .py(6.0)
        .child(strip.shrink())
}

fn review_state_mark(k: &Kit, state: &str) -> Option<El> {
    match state {
        "CHANGES_REQUESTED" => Some(badge(tr("要求修改"), Tone::Danger, k)),
        "APPROVED" => Some(muted(tr("已批准"), k)),
        "DISMISSED" => Some(muted(tr("已忽略"), k)),
        "COMMENTED" | "" => None,
        other => Some(muted(other.to_owned(), k)),
    }
}

fn thread_id_and_root(thread: &Value) -> Option<(String, u64)> {
    let root_id = thread
        .list("comments")
        .first()
        .and_then(|c| c["id"].as_u64())?;
    let thread_id = thread
        .str_nonempty("id")
        .map(str::to_owned)
        .unwrap_or_else(|| root_id.to_string());
    Some((thread_id, root_id))
}

fn composer(
    s: &State,
    k: &Kit,
    (edit_key, el_key): (&'static str, &'static str),
    (label, placeholder): (&str, &str),
    max_lines: usize,
    disabled: bool,
    actions: impl IntoIterator<Item = El>,
) -> (El, El) {
    let draft = s.edit(edit_key);
    let area = rune_kit::TextArea::new(&draft)
        .label(tr(label))
        .placeholder(tr(placeholder))
        .width(None)
        .auto_grow(2, max_lines)
        .plain()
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
        .w_full();
    let state = super::super::field::state(s, edit_key, &draft).disabled(disabled);
    let editor = theme::well_state(k, area, state)
        .radius(radius::XS)
        .px(8.0)
        .key(el_key)
        .w_full();
    (editor, card::wrap_row(8.0).children(actions))
}

fn send_review(s: &mut State, event: &str, require_body: bool, sha: Option<&str>) {
    let mut payload = json!({"event": event});
    if let Some(sha) = sha {
        payload["commit_id"] = json!(sha);
    }
    submit_edit(
        s,
        REVIEW_BODY_KEY,
        WriteKind::Review,
        "review",
        require_body,
        payload,
    );
}

fn thread_body(
    s: &State,
    k: &Kit,
    pull: &Pull,
    pull_data: &Value,
    thread: &Value,
    show_path: bool,
) -> El {
    let path = thread["path"].as_str().unwrap_or("");
    let loc = (show_path && !path.is_empty()).then(|| match thread["line"].as_u64() {
        Some(n) => format!("{path}:{n}"),
        None => path.to_owned(),
    });
    let writable_root = can_write(s, pull)
        .then(|| thread_id_and_root(thread))
        .flatten();
    let status_badge = if thread["outdated"] == true {
        Some(badge(tr("已过时"), Tone::Plain, k))
    } else if thread["resolved"] != true {
        Some(badge(tr("待解决"), Tone::Warning, k))
    } else {
        None
    };
    let head = card::wrap_row(6.0)
        .children(loc.map(|l| card::wrap_text(l, code_block::mono(k), k.c.text_base)))
        .children(status_badge)
        .children(writable_root.as_ref().map(|(tid, rid)| {
            let (tid_toggle, rid_val) = (tid.clone(), *rid);
            crate::view::icon_button_off_corner(
                format!("pull-thread-reply-toggle-{rid_val}"),
                tr("回复"),
                &icons::REPLY,
                24.0,
                radius::XS,
                k,
                !s.ready || writing(s),
                move |s| {
                    with_pull(s, |c| {
                        let target = (tid_toggle.clone(), rid_val);
                        c.replying_thread =
                            (c.replying_thread.as_ref() != Some(&target)).then_some(target);
                    });
                },
            )
        }));
    let mut c = card::v(6.0).child(head);
    for comment in thread.list("comments") {
        let body = shown_cached(comment["body"].as_str().unwrap_or(""));
        if !body.is_empty() {
            c = c.child(
                card::v(4.0)
                    .pt(4.0)
                    .child(byline(
                        s,
                        k,
                        pull_data,
                        comment["author"].as_str().unwrap_or(""),
                        at(&comment["at"]),
                    ))
                    .child(markdown::render(s, &body, false, 13.0, k)),
            );
        }
    }
    if let Some((tid, rid)) = writable_root
        && pull.replying_thread.as_ref() == Some(&(tid, rid))
    {
        let blocked = !s.ready || writing(s);
        let (editor, buttons) = composer(
            s,
            k,
            (THREAD_REPLY_KEY, "pull-thread-reply-input"),
            ("回复讨论", "写下回复内容…"),
            4,
            writing(s),
            [
                quiet_action(k, "pull-thread-reply-cancel", "取消", false, |s| {
                    s.edits.remove(THREAD_REPLY_KEY);
                    with_pull(s, |c| c.replying_thread = None);
                }),
                small_primary(
                    k,
                    "pull-thread-reply-send",
                    "发送回复",
                    blocked,
                    move |s| {
                        submit_edit(
                            s,
                            THREAD_REPLY_KEY,
                            WriteKind::ThreadReply,
                            "comment",
                            true,
                            json!({"in_reply_to": rid}),
                        );
                    },
                ),
            ],
        );
        c = c.child(
            card::v(8.0)
                .key("pull-thread-reply-box")
                .pt(6.0)
                .child(theme::hairline(k))
                .child(editor)
                .child(buttons),
        );
    }
    c
}

fn thread_card(
    s: &State,
    k: &Kit,
    pull: &Pull,
    pull_data: &Value,
    thread: &Value,
    show_path: bool,
) -> El {
    card::sheet(k)
        .radius(radius::XS)
        .child(thread_body(s, k, pull, pull_data, thread, show_path))
}

fn actions_bar(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> El {
    let blocked = !s.ready || writing(s);
    let draft = s.edit(REVIEW_BODY_KEY);
    let has_text = !draft.text.trim().is_empty();
    let head_sha = shown_head(s, pull, pull_data);
    let can_merge = first_label_mark(pull_data) == Some(Mark::Open) && head_sha.is_some();
    let (s1, s2) = (head_sha.clone(), head_sha.clone());
    let mut req_changes = theme::Button::new(tr("要求修改"))
        .control_size(rune_kit::ControlSize::Small)
        .danger_ghost()
        .disabled(blocked)
        .on_press(move |s| send_review(s, "REQUEST_CHANGES", true, s2.as_deref()))
        .build(k)
        .key("pull-action-request-changes");
    if !has_text {
        req_changes = req_changes.help(tr("请先填写修改意见"));
    }
    let mut action_els = vec![
        small_action(k, "pull-action-comment", "留言", blocked, |s| {
            submit_edit(
                s,
                REVIEW_BODY_KEY,
                WriteKind::Comment,
                "comment",
                true,
                json!({}),
            );
        }),
        if (can_merge && pull.confirm_merge)
            || pull.replying_thread.is_some()
            || pull.inline_target.is_some()
        {
            small_action(k, "pull-action-approve", "批准", blocked, move |s| {
                send_review(s, "APPROVE", false, s1.as_deref())
            })
        } else {
            small_primary(k, "pull-action-approve", "批准", blocked, move |s| {
                send_review(s, "APPROVE", false, s1.as_deref())
            })
        },
        req_changes,
    ];
    if can_merge && !pull.confirm_merge {
        action_els.push(small_action(
            k,
            "pull-action-merge",
            "合并 PR",
            blocked,
            |s| with_pull(s, |c| c.confirm_merge = true),
        ));
    }
    let (editor, buttons) = composer(
        s,
        k,
        (REVIEW_BODY_KEY, "pull-review-input"),
        ("审阅意见", "写下评论或审阅意见…"),
        6,
        writing(s),
        action_els,
    );
    let mut box_el = card::sheet(k)
        .key("pull-actions-bar")
        .gap(10.0)
        .child(card::heading(k, tr("审阅与操作")))
        .child(editor)
        .child(buttons);
    if can_merge && pull.confirm_merge {
        let (merge_sha, method) = (
            head_sha.unwrap_or_default(),
            MERGE_METHODS[pull.merge_method].0,
        );
        let methods = card::choice_strip(
            k,
            "pull-merge-methods",
            "合并方式",
            None,
            MERGE_METHODS
                .into_iter()
                .enumerate()
                .map(|(idx, (slug, label))| {
                    (
                        format!("pull-merge-method-{slug}"),
                        label.to_owned(),
                        pull.merge_method == idx,
                        blocked,
                        move |s: &mut State| with_pull(s, |c| c.merge_method = idx),
                    )
                }),
        );
        box_el = box_el.child(
            card::v(8.0)
                .key("pull-merge-confirm-box")
                .pt(6.0)
                .child(theme::hairline(k))
                .child(
                    card::wrap_row(8.0)
                        .child(muted(tr("合并方式"), k))
                        .child(methods),
                )
                .child(
                    card::wrap_row(8.0)
                        .child(quiet_action(
                            k,
                            "pull-action-merge-cancel",
                            "取消",
                            blocked,
                            |s| with_pull(s, |c| c.confirm_merge = false),
                        ))
                        .child(small_primary(
                            k,
                            "pull-action-merge-confirm",
                            "确认合并",
                            blocked,
                            move |s| {
                                send_write(
                                    s,
                                    WriteKind::Merge,
                                    "merge",
                                    json!({"head_sha": merge_sha, "method": method}),
                                );
                            },
                        )),
                ),
        );
    }
    if writing(s) {
        box_el = box_el.child(muted(tr("正在提交…"), k));
    }
    box_el
}

fn author_block(
    s: &State,
    k: &Kit,
    pull_data: &Value,
    entry: &Value,
    trailing: Option<El>,
) -> Option<El> {
    let body = shown_cached(entry["body"].as_str().unwrap_or(""));
    if trailing.is_none() && body.is_empty() {
        return None;
    }
    let line = byline(
        s,
        k,
        pull_data,
        entry["author"].as_str().unwrap_or(""),
        at(&entry["at"]),
    );
    let head = match trailing {
        Some(badge_el) => card::h(8.0)
            .child(line.grow(1.0).min_w(0.0))
            .child(badge_el),
        None => line,
    };
    let mut c = card::v(8.0).child(head);
    if !body.is_empty() {
        c = c.child(markdown::render(s, &body, false, 13.0, k));
    }
    Some(c)
}

fn author_sheet(
    s: &State,
    k: &Kit,
    pull_data: &Value,
    entry: &Value,
    trailing: Option<El>,
) -> Option<El> {
    author_block(s, k, pull_data, entry, trailing).map(|c| card::sheet(k).child(c))
}

fn discussion_tab(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> El {
    let base_ver = (
        cache_rev(s, &path(pull)),
        s.images.is_some(),
        card::memo_env(s, k),
    );
    let top = readable_memo("pull-discussion-top", base_ver, || {
        let said = |key: &str| pull_data[key].as_str().unwrap_or("").to_owned();
        let count = |key: &str| pull_data[key].as_u64().unwrap_or(0).to_string();
        let status_pill = pull_data
            .list("labels")
            .iter()
            .filter_map(|l| {
                let label = l["label"].as_str().unwrap_or("");
                match mark(label) {
                    Mark::Wrong => Some((0u8, label, Tone::Danger)),
                    Mark::Merged | Mark::Closed | Mark::Draft => Some((1u8, label, Tone::Plain)),
                    _ => None,
                }
            })
            .min_by_key(|(prio, _, _)| *prio)
            .map(|(_, label, tone)| badge(t_server(label), tone, k));
        let branch = match (said("head"), said("base")) {
            (h, b) if !h.is_empty() && !b.is_empty() => format!("{h} → {b}"),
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
            rows.push(reader::fact(
                k,
                "作者",
                row()
                    .gap(6.0)
                    .center_y()
                    .child(portrait(s, k, pull_data, &author, 20.0))
                    .child(reader::value(k, author).min_w(0.0).grow(1.0)),
            ));
        }
        for (name, val) in [
            ("分支", branch),
            ("改动", change),
            ("更新时间", at(&pull_data["updated_at"])),
        ] {
            if !val.trim().is_empty() {
                rows.push(reader::fact(k, name, reader::value(k, val)));
            }
        }
        let mut section = card::v(12.0)
            .children(status_pill.map(|pill| row().w_full().child(pill)))
            .child(super::super::grouped(k, rows).key("pull-facts"));
        let body = shown_cached(pull_data["body"].as_str().unwrap_or(""));
        if !body.is_empty() {
            section =
                section.child(card::sheet(k).child(markdown::render(s, &body, false, 13.0, k)));
        }
        let review_rows: Vec<El> = pull_data
            .list("reviews")
            .iter()
            .filter_map(|r| {
                author_block(
                    s,
                    k,
                    pull_data,
                    r,
                    review_state_mark(k, r["state"].as_str().unwrap_or("")),
                )
            })
            .collect();
        if !review_rows.is_empty() {
            section = section.child(card::hairlined(
                k,
                card::sheet(k)
                    .gap(8.0)
                    .child(card::heading(k, tr("审阅记录"))),
                review_rows,
            ));
        }
        section
    });
    let mut page = card::v(12.0).key("pull-card-body").child(top);
    let can_reply = can_write(s, pull);
    let reply_off = can_reply && (!s.ready || writing(s));
    let threads = pull_data.list("review_threads");
    if !threads.is_empty() {
        let items = threads.iter().enumerate().map(|(ti, thread)| {
            let replying = can_reply
                && pull.replying_thread.is_some()
                && thread_id_and_root(thread) == pull.replying_thread;
            if replying {
                thread_body(s, k, pull, pull_data, thread, true)
            } else {
                readable_memo(
                    format!("pull-discussion-thread-{ti}"),
                    (base_ver, ti, can_reply, reply_off),
                    || thread_body(s, k, pull, pull_data, thread, true),
                )
            }
        });
        page = page.child(card::hairlined(
            k,
            card::sheet(k)
                .gap(8.0)
                .child(card::heading(k, tr("行内讨论"))),
            items,
        ));
    }
    let comments = pull_data.list("comments");
    if !comments.is_empty() || pull_data["more_comments"] == true {
        page = page.child(readable_memo("pull-discussion-comments", base_ver, || {
            card::v(12.0)
                .children(
                    comments
                        .iter()
                        .filter_map(|c| author_sheet(s, k, pull_data, c, None)),
                )
                .children((pull_data["more_comments"] == true).then(|| {
                    let url = self::page(pull, pull.private);
                    theme::card(k).child(super::super::panels::open_row(
                        k,
                        "pull-more-comments",
                        "更早的评论在 GitHub 上。",
                        false,
                        move |s: &mut State| s.dispatch(Action::OpenUrl(url.clone())),
                    ))
                }))
        }));
    }
    if can_reply {
        page = page.child(actions_bar(s, k, pull, pull_data));
    }
    page
}

fn inline_editor(s: &State, k: &Kit, pull: &Pull, pull_data: &Value, target: &InlineTarget) -> El {
    let blocked = !s.ready || writing(s);
    let head_sha = shown_head(s, pull, pull_data);
    let writable = can_write(s, pull) && head_sha.is_some();
    let placeholder = if writable {
        "写下对这一行的批注或评论…"
    } else {
        "写下想让 Bot 处理的说明（可选）…"
    };
    let mut action_els = vec![quiet_action(
        k,
        "pull-inline-cancel",
        "取消",
        false,
        |s| {
            s.edits.remove(INLINE_BODY_KEY);
            with_pull(s, |c| c.inline_target = None);
        },
    )];
    let has_bot_handoff = target_handoff_bot(s, pull, pull_data).is_some();
    if writable && let Some(sha) = head_sha {
        let (path, line, side) = (target.path.clone(), target.line, target.side);
        let on_submit = move |s: &mut State| {
            submit_edit(
                s,
                INLINE_BODY_KEY,
                WriteKind::InlineComment,
                "comment",
                true,
                json!({"commit_id": sha, "path": path, "line": line, "side": side}),
            );
        };
        action_els.push(if has_bot_handoff {
            small_action(k, "pull-inline-submit", "提交行内评论", blocked, on_submit)
        } else {
            small_primary(k, "pull-inline-submit", "提交行内评论", blocked, on_submit)
        });
    }
    if let Some((bot_id, thread_id)) = target_handoff_bot(s, pull, pull_data) {
        let quote_name = format!("{} #{}", pull.repo, pull.number);
        let quote_text = format!(
            "{}#{} {}:{}\n\n```diff\n{}\n```",
            pull.repo, pull.number, target.path, target.line, target.excerpt
        );
        let name = handoff_bots(s, pull)
            .into_iter()
            .find_map(|(id, name)| (id == bot_id).then_some(name))
            .unwrap_or_default();
        action_els.push(
            theme::Button::new(t("交给 {0}", &[name]))
                .control_size(rune_kit::ControlSize::Small)
                .variant(rune_kit::ButtonVariant::Submit)
                .disabled(!s.ready)
                .on_press(move |s| {
                    let note = s.edits.remove(INLINE_BODY_KEY);
                    let prompt = note
                        .as_ref()
                        .map(|n| n.text.trim())
                        .filter(|t| !t.is_empty())
                        .map_or_else(|| tr("请查看这段改动并给出建议或修改。"), str::to_owned);
                    card::handoff_note(
                        s,
                        (&bot_id, thread_id.as_deref()),
                        (quote_name.clone(), &quote_text, MAX_HANDOFF_QUOTE_BYTES),
                        &prompt,
                        close_to_chat,
                    );
                    if let Some(note) = note.filter(|_| s.connector_widgets.pull.is_some()) {
                        s.edits.insert(INLINE_BODY_KEY.into(), note);
                    }
                })
                .build_wrapped(k)
                .key("pull-inline-send-bot"),
        );
    }
    let (editor, actions) = composer(
        s,
        k,
        (INLINE_BODY_KEY, "pull-inline-input"),
        ("行内批注", placeholder),
        5,
        writing(s),
        action_els,
    );
    let side_label = match target.side {
        "LEFT" => tr("旧版"),
        "RIGHT" => tr("新版"),
        other => other.to_owned(),
    };
    theme::raise_on(k, card::v(8.0), theme::lifted_fill(k))
        .key("pull-inline-editor")
        .px(10.0)
        .py(8.0)
        .radius(radius::XS)
        .border(1.0, k.c.border_base)
        .child(
            text(format!("{}:{} ({side_label})", target.path, target.line))
                .font(code_block::mono(k))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
        .child(editor)
        .child(actions)
}

fn file_status_badge(k: &Kit, status: &str) -> Option<El> {
    let (label, tone) = match status {
        "added" => ("新增", Tone::Success),
        "removed" => ("已删除", Tone::Danger),
        "renamed" => ("重命名", Tone::Iris),
        "copied" => ("复制", Tone::Iris),
        _ => return None,
    };
    Some(badge(tr(label), tone, k))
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
    for (ti, th) in file_threads.iter().enumerate() {
        if let Some(n) = th["line"].as_u64().and_then(|n| u32::try_from(n).ok()) {
            let side = if th["side"].as_str() == Some("LEFT") {
                "LEFT"
            } else {
                "RIGHT"
            };
            threads_by_target.entry((side, n)).or_default().push(ti);
        }
    }
    let can_comment = (can_write(s, pull) && pull_data.str_nonempty("head_sha").is_some())
        || target_handoff_bot(s, pull, pull_data).is_some();
    let inset = |child: El| col().w_full().px(10.0).py(6.0).child(child);
    let mut matched = HashSet::new();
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
            let (target_path, lines_arc) =
                (file_path.to_owned(), std::sync::Arc::clone(&parsed.lines));
            let annotate = t("在第 {0} 行添加批注", &[&ln.to_string()]);
            shown_row = crate::view::list_row::boxed(k, shown_row)
                .key(format!("pull-diff-{file_path}-{side}-{ln}-{idx}"))
                .role("button")
                .label(format!("{file_path}, {annotate}, {}", line.raw))
                .expanded(active)
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |s: &mut State| {
                    let Some(c) = s.connector_widgets.pull.as_mut() else {
                        return;
                    };
                    let same = c
                        .inline_target
                        .as_ref()
                        .is_some_and(|t| t.path == target_path && t.line == ln && t.side == side);
                    c.inline_target = (!same).then(|| InlineTarget {
                        path: target_path.clone(),
                        line: ln,
                        side,
                        excerpt: diff::excerpt(&lines_arc, idx, 3, 2, false),
                    });
                });
        }
        let mut after = Vec::new();
        if !threads_by_target.is_empty() {
            let mut hits: Vec<usize> = [("LEFT", line.old_num), ("RIGHT", line.new_num)]
                .into_iter()
                .filter_map(|(side, n)| threads_by_target.get(&(side, n?)))
                .flatten()
                .copied()
                .collect();
            if hits.len() > 1 {
                hits.sort_unstable();
            }
            for ti in hits {
                if matched.insert(ti) {
                    after.push(inset(thread_card(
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
        if active && let Some(target) = pull.inline_target.as_ref() {
            after.push(inset(inline_editor(s, k, pull, pull_data, target)));
        }
        (shown_row, after)
    });
    for (ti, th) in file_threads.iter().enumerate() {
        if !matched.contains(&ti) {
            rows = rows.child(inset(thread_card(s, k, pull, pull_data, th, true)));
        }
    }
    diff::wrap_card(k, rows, true)
}

fn files_tab(s: &State, k: &Kit, pull: &Pull, pull_data: &Value, private: bool) -> El {
    let files_err = |retry_path: String, retry_key, err: &str, val: Option<&Value>| {
        let retry = panels::line_action(k, retry_key, "重试", !s.ready, move |s| {
            s.panel_cache.remove(&retry_path);
            dispatch_read(s, retry_path.clone());
        });
        super::error_retry(
            k,
            err,
            retry,
            val.and_then(|v| super::reconnect_button(s, k, v, pull.kind)),
        )
    };
    let mut body = card::v(10.0).key("pull-files-body");
    let (mut all_files, mut has_more, mut truncated, mut next_loading, mut page_error) =
        (Vec::new(), false, false, false, None);
    for p in 1..=pull.files_pages.max(1) {
        let p_path = files_path(pull.kind, &pull.repo, pull.number, p);
        let Some(v) = s.panel_cache.get(&p_path) else {
            if p == 1 {
                return body.child(if s.ready {
                    loading(k).key("connector-reading")
                } else {
                    notice::caution(k, tr("后台尚未连接。"))
                });
            }
            next_loading = true;
            break;
        };
        if let Some(error) = v["error"].as_str() {
            if p == 1 {
                return body.child(files_err(p_path, "pull-files-retry", error, Some(v)));
            }
            page_error = Some((p, error.to_owned()));
            break;
        }
        let rev = cache_rev(s, &p_path);
        all_files.extend(v.list("files").iter().map(|item| (rev, item)));
        has_more = v["has_more"] == true;
        truncated |= v["truncated"] == true;
    }
    if all_files.is_empty() {
        return body.child(card::sheet(k).child(muted(tr("没有改动文件。"), k)));
    }
    let mut threads_by_file: HashMap<&str, Vec<&Value>> = HashMap::new();
    for th in pull_data.list("review_threads") {
        if let Some(fp) = th["path"].as_str() {
            threads_by_file.entry(fp).or_default().push(th);
        }
    }
    let detail_rev = cache_rev(s, &path(pull));
    let can_reply = can_write(s, pull);
    let can_comment = (can_reply && pull_data.str_nonempty("head_sha").is_some())
        || target_handoff_bot(s, pull, pull_data).is_some();
    let env = (s.images.is_some(), card::memo_env(s, k));
    for (idx, (page_rev, file)) in all_files.iter().enumerate() {
        let file_path = file["path"].as_str().unwrap_or("");
        let display_path = match file.str_nonempty("previous_path") {
            Some(prev) => format!("{prev} → {file_path}"),
            None => file_path.to_owned(),
        };
        let expanded = !pull.collapsed_files.contains(file_path);
        let file_threads = threads_by_file
            .get(file_path)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let toggle_path = file_path.to_owned();
        let thread_meta = (!file_threads.is_empty()).then(|| {
            row()
                .gap(3.0)
                .center_y()
                .child(
                    rune::icon(&icons::REPLY, 13.0)
                        .color(k.c.text_muted)
                        .a11y_hidden(),
                )
                .child(
                    text(file_threads.len().to_string())
                        .font(theme::tnum(font(k, 12.0, 500.0)))
                        .color(k.c.text_muted),
                )
        });
        let meta = row()
            .gap(6.0)
            .center_y()
            .children(file_status_badge(
                k,
                file["status"].as_str().unwrap_or("modified"),
            ))
            .child(diff::counts(
                k,
                file["additions"].as_u64().unwrap_or(0) as i64,
                file["deletions"].as_u64().unwrap_or(0) as i64,
            ))
            .children(thread_meta);
        let head = card::interactive(
            row()
                .w_full()
                .gaps(4.0, 8.0)
                .flex_wrap()
                .center_y()
                .justify_between()
                .key(format!("pull-file-head-{idx}"))
                .min_h(32.0)
                .px(8.0)
                .py(4.0),
            k,
            "button",
            display_path.clone(),
            true,
            radius::MD,
        )
        .expanded(expanded)
        .child(
            row()
                .grow(1.0)
                .flex_basis(140.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(disclosure_chevron(k, expanded))
                .child(card::wrap_text(
                    display_path,
                    code_block::mono(k),
                    k.c.text_base,
                )),
        )
        .child(meta)
        .on_press(move |s: &mut State| {
            with_pull(s, |c| {
                if !c.collapsed_files.remove(&toggle_path) {
                    c.collapsed_files.insert(toggle_path.clone());
                }
            });
        });
        let detail = expanded.then(|| {
            if file["binary"] == true {
                card::sheet(k).child(muted(tr("二进制文件，无法显示差异。"), k))
            } else if let Some(patch) = file.str_nonempty("patch") {
                let active = pull
                    .inline_target
                    .as_ref()
                    .is_some_and(|t| t.path == file_path)
                    || (can_reply
                        && pull.replying_thread.is_some()
                        && file_threads
                            .iter()
                            .any(|th| thread_id_and_root(th) == pull.replying_thread));
                if active {
                    diff_block(s, k, pull, pull_data, file_path, patch, file_threads)
                } else {
                    let reply_off =
                        can_reply && !file_threads.is_empty() && (!s.ready || writing(s));
                    readable_memo(
                        format!("pull-file-diff-{idx}"),
                        (
                            *page_rev,
                            detail_rev,
                            idx,
                            can_comment,
                            can_reply,
                            reply_off,
                            env,
                        ),
                        || diff_block(s, k, pull, pull_data, file_path, patch, file_threads),
                    )
                }
            } else {
                card::sheet(k).child(muted(tr("此文件差异过大或暂无补丁，请在 GitHub 查看。"), k))
            }
        });
        body = body.child(card::v(4.0).min_w(0.0).child(head).children(detail));
    }
    if let Some((page_num, error)) = page_error {
        body = body.child(files_err(
            files_path(pull.kind, &pull.repo, pull.number, page_num),
            "pull-files-retry-page",
            &error,
            None,
        ));
    } else if next_loading {
        body = body.child(loading(k));
    } else if has_more {
        body = body.child(row().w_full().child(small_action(
            k,
            "pull-files-more",
            "加载更多文件",
            !s.ready,
            |s| {
                with_pull(s, |c| {
                    c.files_pages = c.files_pages.saturating_add(1).min(100)
                });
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
            card::sheet(k).child(
                card::wrap_row(8.0)
                    .child(muted(tr("部分文件差异已截断。"), k))
                    .child(
                        link_capsule(
                            k,
                            "pull-files-github-full",
                            &tr("在 GitHub 查看完整改动"),
                            k.c.text_accent,
                            None,
                        )
                        .role("link")
                        .on_press(move |s: &mut State| {
                            s.dispatch(Action::OpenUrl(files_url.clone()))
                        }),
                    ),
            ),
        );
    }
    body
}

fn checks_tab(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> El {
    let checks = pull_data.list("checks");
    let failed = failed_check_names(pull_data);
    let mut body = card::v(10.0).key("pull-checks-body");
    if !failed.is_empty() {
        body = body.child(
            card::sheet(k).child(
                card::wrap_row(8.0)
                    .justify_between()
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .grow(1.0)
                            .flex_basis(160.0)
                            .min_w(0.0)
                            .child(rune::icon(&icons::CIRCLE_ALERT, 15.0).color(k.c.danger.fg))
                            .child(card::wrap_text(
                                t("{0} 项检查未通过", &[&failed.len().to_string()]),
                                font(k, 13.0, 500.0),
                                k.c.danger.fg,
                            )),
                    )
                    .children(handoff_button(s, k, pull, ("pull-handoff-checks", true))),
            ),
        );
    }
    if checks.is_empty() {
        return body.child(card::sheet(k).child(muted(tr("暂无检查记录。"), k)));
    }
    let warn = theme::status(k.dark, theme::Kind::Warning).ink;
    let items = checks.iter().enumerate().map(|(idx, check)| {
        let name = check["name"].as_str().unwrap_or("Check");
        let (glyph, color, exception) = match check["status"].as_str().unwrap_or("unavailable") {
            "passed" => (&icons::CHECK, k.c.success.fg, None),
            "failed" => (
                &icons::CIRCLE_ALERT,
                k.c.danger.fg,
                Some(badge(tr("失败"), Tone::Danger, k)),
            ),
            "running" => (&icons::REPEAT, warn, Some(muted(tr("运行中"), k))),
            "skipped" => (&icons::MINUS, k.c.text_muted, None),
            _ => (
                &icons::CIRCLE_ALERT,
                k.c.text_muted,
                Some(muted(tr("不可用"), k)),
            ),
        };
        let line = card::h(8.0)
            .key(format!("pull-check-{idx}"))
            .min_h(32.0)
            .px(4.0)
            .py(4.0)
            .radius(radius::XS)
            .child(rune::icon(glyph, 14.0).color(color))
            .child(card::wrap_text(name, font(k, 13.0, 500.0), k.c.text_base))
            .children(exception);
        match card::https_url(check, "url").map(str::to_owned) {
            Some(url) => card::interactive(line, k, "link", name.to_owned(), true, radius::XS)
                .child(rune::icon(&icons::HYPERLINK, 13.0).color(k.c.icon_base))
                .on_press(move |s: &mut State| s.dispatch(Action::OpenUrl(url.clone()))),
            None => line,
        }
    });
    body.child(card::hairlined(k, card::sheet(k).gap(2.0), items))
}

fn header_preview(s: &State, k: &Kit, pull: &Pull, pull_data: &Value) -> Option<El> {
    if !is_open(pull_data) {
        return None;
    }
    let data = s
        .panel_cache
        .get(&preview_path(pull.kind, &pull.repo, pull.number))
        .filter(|v| v.is_object() && v.get("error").is_none() && changes::preview_is_open(v))?;
    match data["preview"]["status"].as_str()? {
        "ready" => {
            let head_sha = data.str_nonempty("head_sha")?.to_owned();
            changes::preview_url(&data["preview"])?;
            Some(icon_button_off(
                "pull-card-preview-open",
                tr("打开预览"),
                &picons::EYE,
                28.0,
                k,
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
        .filter(|v| v["error"].is_null())
    {
        Ok(cached)
    } else {
        Err(Box::new(notice::danger(k, tr("后台尚未连接。"))))
    };
    let private = read
        .as_ref()
        .ok()
        .and_then(|v| v["private"].as_bool())
        .unwrap_or(pull.private);
    let title = match &read {
        Ok(v) => format!("#{} {}", pull.number, v["subject"].as_str().unwrap_or("")),
        Err(_) => format!("{} #{}", pull.repo, pull.number),
    };
    let actions = read
        .as_ref()
        .ok()
        .and_then(|v| header_preview(s, k, pull, v))
        .into_iter()
        .chain(read.as_ref().ok().and_then(|_| header_handoff(s, k, pull)))
        .chain(std::iter::once(card::open_url_btn(
            k,
            "pull-card-github",
            "在 GitHub 打开",
            &icons::GITHUB,
            page(pull, private),
        )));
    let tabs = read.as_ref().ok().map(|v| tabs_bar(s, k, pull, v));
    let body = match read {
        Ok(v) => card::v(12.0)
            .instant_changes()
            .children(
                (!s.ready).then(|| notice::caution(k, tr("后台尚未连接，当前显示缓存内容。"))),
            )
            .children(tracking_bar(k, v))
            .children(
                pull.write_error
                    .as_deref()
                    .map(|e| notice::danger(k, e))
                    .or_else(|| {
                        pull.write_status.as_deref().map(|m| {
                            card::sheet(k).child(super::super::badge::state(m, Tone::Success, k))
                        })
                    }),
            )
            .child(match pull.tab {
                PullTab::Discussion => discussion_tab(s, k, pull, v),
                PullTab::Files => files_tab(s, k, pull, v, private),
                PullTab::Checks => checks_tab(s, k, pull, v),
            }),
        Err(status) => *status,
    };
    card::shell(
        s,
        k,
        ("pull-card", title, true),
        actions,
        (false, close),
        tabs,
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_bot(s: &State, pull_data: &Value) -> Option<(String, Option<String>)> {
        target_handoff_bot(
            s,
            &Pull::new("github", String::new(), 1, false, false),
            pull_data,
        )
    }

    fn can_handoff(s: &State, pull: &Pull, pull_data: &Value) -> bool {
        target_handoff_bot(s, pull, pull_data).is_some()
    }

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
        let mut s = State {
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

        // Neither the open chat nor the Bot working on the PR takes it out of the widget's scope.
        s.thread = Some("open".into());
        let to =
            |bot: &str, thread: Option<&str>| Some((bot.to_owned(), thread.map(str::to_owned)));
        for (selected, goes) in [
            ("room", to("own", None)),
            ("staff", to("own", None)),
            ("gone", to("own", None)),
            ("nameless", to("nameless", Some("open"))),
        ] {
            s.selected = Some(selected.into());
            assert_eq!(target_bot(&s, &Value::Null), goes, "{selected}");
        }
        s.selected = Some("own".into());
        for (tracker, goes) in [
            ("room", to("own", Some("open"))),
            ("staff", to("own", Some("open"))),
            ("nameless", to("nameless", Some("t1"))),
        ] {
            let tracked = json!({"tracked_by": [{"bot_id": tracker, "thread_id": "t1"}]});
            assert_eq!(target_bot(&s, &tracked), goes, "{tracker}");
        }
        assert_eq!(
            target_handoff_bot(&s, &team, &Value::Null),
            to("staff", None)
        );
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
    fn pull_tabs_fit() {
        for width in [480.0, 519.0, 520.0, 720.0] {
            let s = State::default();
            s.popouts.width.set(Some(width));
            let mut rt = rune::Runtime::new(
                s,
                |s, _| tabs_bar(s, &crate::theme::kit(false), &Pull::default(), &Value::Null),
                (width, 80.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let [x, _, w, _] = rt.presented("pull-card-tabs").unwrap().0;
            assert!((width - x - w - 16.0).abs() < 1.0, "{width}");
            let collapsed = crate::view::tabs::closed_strip_width(3);
            assert_eq!(w > collapsed + 1.0, width >= 520.0);
        }
    }

    #[test]
    fn pull_diff_keys() {
        let mut s = State {
            developer: true,
            ready: true,
            ..State::default()
        };
        s.connector_widgets.pull = Some(Pull::new("github", "org/app".into(), 11, false, true));
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                diff_block(
                    s,
                    &crate::theme::kit(false),
                    s.connector_widgets.pull.as_ref().unwrap(),
                    &json!({"head_sha": "abc"}),
                    "lib.rs",
                    "@@ -0,0 +1 @@\n+new",
                    &[],
                )
            },
            (480.0, 320.0),
            rune::Env::new(false, 1.0),
        );
        rt.set_full_keyboard_access(true);
        rt.window_focus(true);
        rt.frame(0.0);
        let line = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("pull-diff-lib.rs-RIGHT-1-1"))
            .unwrap();
        assert!(line.focusable);
        assert_eq!(line.expanded, Some(false));
        let name = line.label.unwrap();
        assert!(name.contains("lib.rs") && name.contains("+new"));
        rt.key(rune::KeyEvent::from(rune::Key::Tab));
        rt.frame(0.0);
        rt.key(rune::KeyEvent::from(rune::Key::Text(" ".into())));
        rt.frame(0.0);
        assert!(rt.find("pull-inline-editor").is_some());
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

        rt.update(|s, _| {
            let page = json!({"files": [{"path": "a.rs"}], "has_more": true});
            super::super::answer(s, first_files, Ok(page));
        });
        crate::view::market::tests::tap(&mut rt, "pull-files-more");
        let second = files_path("github", "org/app", 11, 2);
        rt.update(|s, _| {
            super::super::answer(s, second.clone(), Err("Timeout".into()));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("pull-file-head-0").is_some());
        assert!(rt.find("pull-files-more").is_none());
        crate::view::market::tests::tap(&mut rt, "pull-files-retry-page");
        assert!(rt.state.connector_widgets.reading.contains(&second));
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

        let long = "W".repeat(30);
        let render_side = |side: &'static str| {
            let mut s = State {
                ready: true,
                bots: vec![json!({"id": "b1", "name": long})],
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
                (300.0, 400.0),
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
        // The note leaves at once, so its key names the Bot it goes to, in full.
        let shown = render_side("RIGHT").elements();
        let key = shown
            .iter()
            .find(|e| e.text.as_deref() == Some(&t("交给 {0}", &[&long])))
            .unwrap();
        assert!(!key.text_cut && key.rect[0] + key.rect[2] <= 300.0);
    }

    #[test]
    fn opening_a_pr_again_drops_every_part_of_its_last_opening() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        let pull = || Pull::new("github", "org/app".into(), 42, false, true);
        let detail = path(&pull());
        let preview = preview_path("github", "org/app", 42);
        let files = files_path("github", "org/app", 42, 2);
        let other = files_path("github", "org/app", 421, 1);
        for key in [&detail, &preview, &files, &other] {
            s.panel_cache
                .insert(key.clone(), json!({"state": "OPEN", "head_sha": "old"}));
        }

        show(&mut s, pull());
        // An old diff beside a newer head would be approved or merged as that head.
        for key in [&detail, &preview, &files] {
            assert!(!s.panel_cache.contains_key(key), "{key}");
        }
        assert!(s.panel_cache.contains_key(&other));
        assert!(s.connector_widgets.reading.contains(&detail));
    }

    #[test]
    fn new_commits_found_after_a_write_replace_the_old_changes_and_are_said() {
        let mut s = State {
            developer: true,
            ready: true,
            ..State::default()
        };
        show(
            &mut s,
            Pull::new("github", "org/app".into(), 42, false, true),
        );
        with_pull(&mut s, |pull| pull.files_pages = 2);
        super::super::read(&mut s);
        let detail = path(s.connector_widgets.pull.as_ref().unwrap());
        let [first, second] = [1, 2].map(|page| files_path("github", "org/app", 42, page));
        let at = |head: &str| {
            Ok(json!({"number": 42, "state": "OPEN", "head_sha": head,
                "labels": [{"label": "开放中"}]}))
        };
        let page = || Ok(json!({"files": []}));
        super::super::answer(&mut s, detail.clone(), at("old"));
        super::super::answer(&mut s, first.clone(), page());
        with_pull(&mut s, |pull| pull.confirm_merge = true);

        // The second page is still on its way when a comment goes out.
        let comment = |s: &mut State| {
            send_write(s, WriteKind::Comment, "comment", json!({"body": "Why?"}));
            super::super::answer(s, write_path("github", "comment"), Ok(json!({"ok": true})));
        };
        comment(&mut s);
        assert!(!s.panel_cache.contains_key(&first), "an old page stays");
        super::super::answer(&mut s, second.clone(), page());
        assert!(!s.panel_cache.contains_key(&second), "an old page arrives");
        for part in [&detail, &first, &second] {
            assert!(s.connector_widgets.reading.contains(part), "{part}");
        }

        super::super::answer(&mut s, detail.clone(), at("new"));
        let card = s.connector_widgets.pull.as_ref().unwrap();
        assert!(!card.confirm_merge);
        assert_eq!(
            card.write_error,
            Some(tr("PR 有新的提交，请重新查看改动。"))
        );
        // The same head again is no news.
        comment(&mut s);
        super::super::answer(&mut s, detail, at("new"));
        assert!(
            s.connector_widgets
                .pull
                .as_ref()
                .unwrap()
                .write_error
                .is_none()
        );
    }

    #[test]
    fn new_commits_are_said_by_whichever_part_of_the_pr_shows_them_first() {
        let news = Some(tr("PR 有新的提交，请重新查看改动。"));
        for changes_first in [true, false] {
            let mut s = State {
                developer: true,
                ready: true,
                ..State::default()
            };
            let mut pull = Pull::new("github", "org/app".into(), 42, false, true);
            pull.files_pages = 1;
            let detail = path(&pull);
            let [first, second] = [1, 2].map(|page| files_path("github", "org/app", 42, page));
            show(&mut s, pull);
            // Each part asked for is answered, until none is.
            let settle = |s: &mut State, card_at: &str, changes_at: &str| {
                let mut order = [&detail, &first, &second];
                if changes_first {
                    order.rotate_left(1);
                }
                for _ in 0..8 {
                    for part in order {
                        let head = if *part == detail { card_at } else { changes_at };
                        let reply = json!({"number": 42, "state": "OPEN", "head_sha": head,
                            "labels": [{"label": "开放中"}], "files": []});
                        super::super::answer(s, part.clone(), Ok(reply));
                    }
                }
                let pull = s.connector_widgets.pull.as_ref().unwrap();
                for part in reading(s).iter().filter(|path| !preview_reads(path)) {
                    assert!(s.panel_cache.contains_key(part), "{part} is not back");
                    let again = s.connector_widgets.reading.contains(part);
                    assert!(!again, "{part} is asked for without end");
                }
                let shown = shown_head(s, pull, &s.panel_cache[&detail]);
                assert_eq!(shown.as_deref(), Some(changes_at));
                (pull.write_error.clone(), pull.confirm_merge)
            };
            assert_eq!(settle(&mut s, "a", "a"), (None, false));

            // A push comes while a merge waits to be confirmed and a comment goes out.
            let comment = |s: &mut State| {
                with_pull(s, |pull| pull.confirm_merge = true);
                send_write(s, WriteKind::Comment, "comment", json!({"body": "Why?"}));
                super::super::answer(s, write_path("github", "comment"), Ok(json!({"ok": true})));
            };
            comment(&mut s);
            assert_eq!(settle(&mut s, "a", "a"), (None, true));
            comment(&mut s);
            assert_eq!(settle(&mut s, "b", "b"), (news.clone(), false));

            // The next one is found by the second page of changes, while the last one is still
            // said: nothing older stays beside it.
            with_pull(&mut s, |pull| {
                pull.files_pages = 2;
                pull.confirm_merge = true;
            });
            super::super::read(&mut s);
            let page = json!({"head_sha": "c", "files": []});
            super::super::answer(&mut s, second.clone(), Ok(page));
            for part in [&detail, &first] {
                assert!(!s.panel_cache.contains_key(part), "{part} stays");
            }
            assert_eq!(settle(&mut s, "c", "c"), (news.clone(), false));

            // GitHub may go on naming an older commit in one of its answers for a while.
            comment(&mut s);
            assert_eq!(settle(&mut s, "c", "d"), (news.clone(), false));
        }
    }

    #[test]
    fn a_pr_is_approved_merged_and_commented_as_the_commit_its_changes_show() {
        for (page_head, named) in [(json!("after"), "after"), (Value::Null, "before")] {
            for (first, second, field) in [
                ("pull-action-approve", None, "commit_id"),
                (
                    "pull-action-merge",
                    Some("pull-action-merge-confirm"),
                    "head_sha",
                ),
                ("pull-inline-submit", None, "commit_id"),
            ] {
                let mut s = State {
                    developer: true,
                    ready: true,
                    ..State::default()
                };
                let mut pull = Pull::new("github", "org/app".into(), 11, false, true);
                pull.files_pages = 1;
                if first == "pull-inline-submit" {
                    pull.tab = PullTab::Files;
                    pull.inline_target = Some(InlineTarget {
                        path: "a.rs".into(),
                        line: 1,
                        side: "RIGHT",
                        excerpt: "+new".into(),
                    });
                    s.edits
                        .insert(INLINE_BODY_KEY.into(), rune::TextEdit::new("Why?"));
                }
                // The changes were read a moment after the rest, and a push came between.
                s.panel_cache.insert(
                    path(&pull),
                    json!({"number": 11, "state": "OPEN", "head_sha": "before",
                        "labels": [{"label": "开放中"}]}),
                );
                s.panel_cache.insert(
                    files_path("github", "org/app", 11, 1),
                    json!({"head_sha": page_head, "files": [{"path": "a.rs",
                        "status": "modified", "patch": "@@ -1,1 +1,1 @@\n-old\n+new"}]}),
                );
                s.connector_widgets.pull = Some(pull);
                s.panel = Some(CARD.into());
                let mut rt = rune::Runtime::new(
                    s,
                    |s, _| card(s, &crate::theme::kit(false)),
                    (720.0, 1200.0),
                    rune::Env::new(false, 1.0),
                );
                for key in [Some(first), second].into_iter().flatten() {
                    crate::view::market::tests::tap(&mut rt, key);
                }
                assert!(
                    matches!(
                        rt.state.actions.last(),
                        Some(Action::ConnectorWrite(_, body)) if body[field] == named
                    ),
                    "{first} {named}"
                );
            }
        }
    }

    #[test]
    fn a_refused_approval_reads_the_pr_again_and_the_next_one_names_the_new_commit() {
        let detail_at = |head: &str| {
            Ok(json!({"number": 11, "state": "OPEN", "head_sha": head,
                "labels": [{"label": "开放中"}]}))
        };
        let page_at = |head: &str| {
            Ok(json!({"head_sha": head, "files": [{"path": "a.rs",
                "status": "modified", "patch": "@@ -1,1 +1,1 @@\n-old\n+new"}]}))
        };
        // The changes on screen are from before the push; the rest of the card may be from after.
        for first in ["old", "new"] {
            let mut s = State {
                developer: true,
                ready: true,
                ..State::default()
            };
            let mut pull = Pull::new("github", "org/app".into(), 11, false, true);
            pull.files_pages = 1;
            let detail = path(&pull);
            let page = files_path("github", "org/app", 11, 1);
            show(&mut s, pull);
            // The older changes come once more after the card was read again for them.
            for _ in 0..2 {
                super::super::answer(&mut s, detail.clone(), detail_at(first));
                super::super::answer(&mut s, page.clone(), page_at("old"));
            }
            s.edits
                .insert(REVIEW_BODY_KEY.into(), rune::TextEdit::new("Looks right"));
            let mut rt = rune::Runtime::new(
                s,
                |s, _| card(s, &crate::theme::kit(false)),
                (720.0, 1200.0),
                rune::Env::new(false, 1.0),
            );
            let approve = |rt: &mut rune::Runtime<State>| {
                crate::view::market::tests::tap(rt, "pull-action-approve");
                let Some(Action::ConnectorWrite(_, body)) = rt.state.actions.last() else {
                    panic!("nothing was sent");
                };
                assert_eq!(body["body"], "Looks right");
                body["commit_id"].clone()
            };
            assert_eq!(approve(&mut rt), "old");

            rt.update(|s, _| {
                let refused = Err("refused".to_owned());
                super::super::answer(s, write_path("github", "review"), refused);
                // The card stays up while it is read, and a menu over it holds nothing up.
                assert!(s.panel_cache.contains_key(&detail));
                s.menu_over = s.panel.replace(BOT_MENU.into());
                super::super::answer(s, detail.clone(), detail_at("new"));
                super::super::answer(s, page.clone(), page_at("new"));
                s.panel = s.menu_over.take();
            });
            let said = &rt
                .state
                .connector_widgets
                .pull
                .as_ref()
                .unwrap()
                .write_error;
            assert_eq!(
                said,
                &Some(tr("PR 有新的提交，请重新查看改动。")),
                "{first}"
            );
            assert_eq!(approve(&mut rt), "new", "{first}");
        }
    }

    #[test]
    fn a_pr_on_its_way_serves_the_card_that_opens_again_unless_it_was_to_be_dropped() {
        for dropped in [false, true] {
            let mut s = State {
                ready: true,
                ..State::default()
            };
            let pull = || Pull::new("github", "org/app".into(), 9, false, true);
            let detail = path(&pull());
            show(&mut s, pull());
            if dropped {
                // As a change of account does.
                super::super::discard_paths(&mut s, |path| path == detail);
            }
            close(&mut s);
            show(&mut s, pull());
            super::super::answer(&mut s, detail.clone(), Ok(json!({"number": 9})));
            assert_eq!(s.panel_cache.contains_key(&detail), !dropped);
            let asked = |a: &&Action| matches!(a, Action::ReadPanel(p) if *p == detail);
            assert_eq!(s.actions.iter().filter(asked).count(), 1 + dropped as usize);
        }
    }

    #[test]
    fn a_refused_merge_is_said_after_its_card_was_closed() {
        for reply in [
            Ok(json!({"ok": false, "error": "refused"})),
            Err("refused".to_owned()),
        ] {
            let mut s = State {
                developer: true,
                ready: true,
                ..State::default()
            };
            show(
                &mut s,
                Pull::new("github", "org/app".into(), 7, false, true),
            );
            send_write(&mut s, WriteKind::Merge, "merge", json!({}));
            close(&mut s);
            super::super::answer(&mut s, write_path("github", "merge"), reply);
            assert_eq!(s.error.as_deref(), Some("refused"));
        }
    }

    #[test]
    fn a_pr_that_could_not_be_read_is_asked_for_again() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        show(
            &mut s,
            Pull::new("github", "org/app".into(), 7, false, true),
        );
        let detail = path(s.connector_widgets.pull.as_ref().unwrap());
        super::super::answer(&mut s, detail.clone(), Err("offline".into()));
        s.actions.clear();
        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (720.0, 520.0),
            rune::Env::new(false, 1.0),
        );
        crate::view::market::tests::tap(&mut rt, "connector-retry-github");
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == &detail))
        );
    }
}
