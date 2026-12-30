//! One Notion page as a card over the window: what a row of the Notion widget opens, in place
//! of the Notion app. It reads, edits the page block by block as it reads ([`blocks`]), makes a
//! new private page and sends one to Notion's trash. Notion's own page stays one key away in
//! the header.
use super::card;
use super::*;
use crate::theme::{self, radius};
use crate::view::markdown;
use crate::view::panels::{icons as picons, quiet_action, small_primary};
use blocks::{Block, Kind};
use genmubot_client_core::i18n::t;
use rune::{Mark, MarkRange, TextEdit};

mod blocks;

pub(crate) const CARD: &str = "notion-card";
const PAGE: &str = "/connector-widgets/notion/page";
const DELETE: &str = "/connector-widgets/notion/page/delete";
const MAX_HANDOFF_QUOTE_BYTES: usize = 4000;

#[derive(Default)]
pub(crate) struct Card {
    /// The widget it came from, `notion` or `team-notion`, whose connector reads and writes it.
    pub(super) kind: &'static str,
    grant_id: Option<String>,
    /// The page open, by its address; none for a new one.
    url: Option<String>,
    /// The page's title while creating a new page or editing an existing one.
    pub(crate) title: Option<TextEdit>,
    /// The existing page's title when editing began, to detect title changes.
    original_title: Option<String>,
    /// Its text as Notion had it then.
    original: String,
    /// Optional parent page ID/URL when creating a new page.
    parent_id: Option<String>,
    /// The page being edited, block by block.
    pub(crate) editing: Option<Vec<Block>>,
    /// What a field bound to a block already gone edits.
    spare: TextEdit,
    pub(crate) deleting: bool,
    /// This card's own save or delete is out: its answer is for this card, not one opened since.
    sent: bool,
    /// What Notion said when it would not.
    pub(crate) error: Option<String>,
}

impl Card {
    /// Something was typed here that Notion does not have.
    fn unsaved(&self) -> bool {
        let title = self.title.as_ref().map_or("", |title| &title.text);
        self.editing.as_deref().is_some_and(|blocks| {
            title != self.original_title.as_deref().unwrap_or_default()
                || blocks::markdown(blocks).trim_end() != self.original.trim_end()
        })
    }

    pub(super) fn has_active_preedit(&self) -> bool {
        self.title.as_ref().is_some_and(|t| t.preedit().is_some())
            || self.spare.preedit().is_some()
            || self
                .editing
                .as_ref()
                .is_some_and(|blocks| blocks.iter().any(|b| b.edit.preedit().is_some()))
    }
}

fn path(kind: &str, url: &str) -> String {
    let id: String = url::form_urlencoded::byte_serialize(url.as_bytes()).collect();
    super::at(kind, &format!("{PAGE}?id={id}"))
}

pub(super) fn reading(s: &State) -> Option<String> {
    let c = &s.connector_widgets.notion;
    c.url.as_deref().map(|url| path(c.kind, url))
}

pub(crate) fn link(s: &State) -> Option<String> {
    s.connector_widgets.notion.url.clone()
}

pub(super) fn writes(path: &str) -> bool {
    matches!(super::route(path).1, PAGE | DELETE)
}

fn writing(s: &State) -> bool {
    card::writing(s, writes)
}

fn own(s: &State, id: &str) -> Option<&'static str> {
    s.islands
        .iter()
        .find(|item| item["id"] == id)
        .and_then(super::kind)
        .filter(|kind| super::app(kind) == "notion")
}

fn put_away(s: &mut State) {
    let mut c = std::mem::take(&mut s.connector_widgets.notion);
    if c.unsaved() {
        c.deleting = false;
        s.connector_widgets.notion_drafts.push(c);
    }
}

pub(super) fn grant<'a>(s: &'a State, kind: &str) -> Option<&'a str> {
    match &s.connector_widgets.notion_grants[slot(kind)] {
        Some(grant) => grant.as_deref(),
        None => connector(s, kind)?["grant_id"].as_str(),
    }
}

pub(super) fn observe(s: &mut State, index: usize, next: Option<&str>) {
    let kind = ["notion", "team-notion"][index];
    if grant(s, kind) != next {
        forget_drafts(s, kind);
    }
    s.connector_widgets.notion_grants[index] = Some(next.map(str::to_owned));
}

fn kept(s: &mut State, kind: &str, url: Option<&str>) -> Option<Card> {
    let (saving, current) = (writing(s), grant(s, kind).map(str::to_owned));
    card::take_draft(&mut s.connector_widgets.notion_drafts, |c| {
        c.kind == kind
            && c.grant_id == current
            && c.url.as_deref() == url
            && !(saving && c.sent && url.is_none())
    })
}

/// Reads the page again: saving replaces all of it, so an edit must not start from an old copy.
pub(crate) fn open(s: &mut State, id: &str, url: &str) -> bool {
    let Some(kind) = own(s, id).filter(|_| url.starts_with("https://")) else {
        return false;
    };
    s.panel_cache.remove(&path(kind, url));
    put_away(s);
    s.connector_widgets.notion = kept(s, kind, Some(url)).unwrap_or_else(|| Card {
        kind,
        grant_id: grant(s, kind).map(str::to_owned),
        url: Some(url.to_owned()),
        ..Card::default()
    });
    crate::view::popout::show(s, CARD);
    super::read(s);
    true
}

pub(crate) fn create(s: &mut State, kind: &'static str) {
    put_away(s);
    s.connector_widgets.notion = kept(s, kind, None).unwrap_or_else(|| Card {
        kind,
        grant_id: grant(s, kind).map(str::to_owned),
        title: Some(TextEdit::new("")),
        editing: Some(vec![paragraph("")]),
        ..Card::default()
    });
    crate::view::popout::show(s, CARD);
}

fn display_title(raw: Option<&str>) -> String {
    card::non_empty_or(raw, "未命名")
}

pub(crate) fn close(s: &mut State) {
    if !writing(s) {
        put_away(s);
        if s.panel.as_deref() == Some(CARD) {
            s.panel = None;
        }
    }
}

pub(crate) fn edit(s: &mut State) {
    let page = reading(s).and_then(|path| s.panel_cache.get(&path));
    let title = page
        .and_then(|p| p["title"].as_str())
        .unwrap_or("")
        .to_owned();
    let content = page
        .and_then(|p| p["content"].as_str())
        .unwrap_or("")
        .to_owned();
    let mut blocks = blocks::parse(&content);
    if blocks.iter().all(|b| b.kind == Kind::Fixed) {
        blocks.push(paragraph(""));
    }
    let c = &mut s.connector_widgets.notion;
    c.title = Some(TextEdit::new(&title));
    c.original_title = Some(title);
    c.original = content;
    c.editing = Some(blocks);
    c.error = None;
}

fn paragraph(indent: &str) -> Block {
    Block::new(
        Kind::Text,
        indent,
        "",
        blocks::field(String::new(), Vec::new()),
    )
}

fn block_field(s: &mut State, i: usize) -> &mut TextEdit {
    let busy = writing(s);
    let c = &mut s.connector_widgets.notion;
    match c.editing.as_mut() {
        Some(blocks) if i < blocks.len() && !busy => &mut blocks[i].edit,
        _ => &mut c.spare,
    }
}

fn focus(blocks: &mut [Block], i: usize, at: usize) {
    for (j, b) in blocks.iter_mut().enumerate() {
        b.edit.focused = j == i;
    }
    blocks[i].edit.set_caret(at);
}

fn part(edit: &TextEdit, from: usize, to: usize) -> TextEdit {
    let marks = edit
        .marks()
        .iter()
        .filter_map(|m| {
            let (start, end) = (m.start.max(from), m.end.min(to));
            let whole = !matches!(m.mark, Mark::Pill(_)) || (m.start >= from && m.end <= to);
            (start < end && whole).then(|| MarkRange::new(start - from..end - from, m.mark.clone()))
        })
        .collect();
    blocks::field(edit.text[from..to].to_owned(), marks)
}

fn enter(s: &mut State, i: usize) {
    if writing(s) {
        return;
    }
    let Some(blocks) = s.connector_widgets.notion.editing.as_mut() else {
        return;
    };
    let Some(block) = blocks.get_mut(i) else {
        return;
    };
    let list = matches!(block.kind, Kind::Bullet | Kind::Number);
    if list && block.edit.text.is_empty() {
        block.kind = Kind::Text;
        block.marker.clear();
        return;
    }
    block.edit.insert("");
    let at = block.edit.range().0;
    let marker = match block.kind {
        Kind::Bullet if block.marker.contains('[') => "- [ ] ".to_owned(),
        Kind::Bullet => block.marker.clone(),
        Kind::Number => format!(
            "{}. ",
            block
                .marker
                .trim_end_matches(". ")
                .parse::<u64>()
                .unwrap_or(0)
                + 1
        ),
        _ => String::new(),
    };
    let kind = if list { block.kind } else { Kind::Text };
    let indent = if matches!(block.kind, Kind::Heading(_)) {
        String::new()
    } else {
        block.indent.clone()
    };
    let (before, after) = (
        part(&block.edit, 0, at),
        part(&block.edit, at, block.edit.text.len()),
    );
    if at == 0 && !after.text.is_empty() {
        blocks.insert(i, Block::new(kind, &indent, &marker, before));
    } else {
        block.edit = before;
        blocks.insert(i + 1, Block::new(kind, &indent, &marker, after));
    }
    focus(blocks, i + 1, 0);
}

fn back(s: &mut State, i: usize, event: &rune::KeyEvent) -> bool {
    if writing(s) || event.key != rune::Key::Backspace || event.mods != rune::Mods::default() {
        return false;
    }
    let Some(blocks) = s.connector_widgets.notion.editing.as_mut() else {
        return false;
    };
    let Some(block) = blocks
        .get(i)
        .filter(|b| b.edit.preedit().is_none() && b.edit.range() == (0, 0))
    else {
        return false;
    };
    let empty = block.edit.text.is_empty();
    let before = (0..i)
        .rev()
        .find(|&j| blocks[j].kind != Kind::Fixed || !blocks[j].raw.trim().is_empty())
        .filter(|&j| blocks[j].kind != Kind::Fixed);
    match (block.kind, before) {
        (Kind::Text, Some(j)) => {
            let (into, from) = (&blocks[j].edit, &blocks[i].edit);
            let end = into.text.len();
            let mut marks = into.marks().to_vec();
            marks.extend(
                from.marks()
                    .iter()
                    .map(|m| MarkRange::new(m.start + end..m.end + end, m.mark.clone())),
            );
            blocks[j].edit = blocks::field(format!("{}{}", into.text, from.text), marks);
            blocks.remove(i);
            focus(blocks, j, end);
        }
        (Kind::Text, None) if empty && blocks.len() > 1 => {
            blocks.remove(i);
        }
        (Kind::Text, None) => return false,
        (_, Some(j)) if empty => {
            blocks.remove(i);
            let end = blocks[j].edit.text.len();
            focus(blocks, j, end);
        }
        _ => {
            blocks[i].kind = Kind::Text;
            blocks[i].marker.clear();
        }
    }
    true
}

fn toggle_todo(s: &mut State, i: usize) {
    if !writing(s)
        && let Some(b) = s
            .connector_widgets
            .notion
            .editing
            .as_mut()
            .and_then(|v| v.get_mut(i))
    {
        b.toggle_todo();
    }
}

fn add_paragraph(s: &mut State) {
    if let Some(blocks) = s.connector_widgets.notion.editing.as_mut() {
        blocks.push(paragraph(""));
        let last = blocks.len() - 1;
        focus(blocks, last, 0);
    }
}

fn cancel(s: &mut State) {
    let c = &mut s.connector_widgets.notion;
    c.editing = None;
    if c.url.is_none() {
        return close(s);
    }
    c.title = None;
    c.original_title = None;
    c.error = None;
}

fn send(s: &mut State, path: &str, mut body: Value) {
    if !s.ready || writing(s) {
        return;
    }
    for d in &mut s.connector_widgets.notion_drafts {
        d.sent = false;
    }
    let c = &mut s.connector_widgets.notion;
    if let Some(grant) = &c.grant_id {
        body["grant_id"] = json!(grant);
    }
    c.sent = true;
    c.error = None;
    let route_path = super::at(c.kind, path);
    card::send_write(s, route_path, body);
}

// Reopening a draft starts a fresh read. Replacing the whole page has to wait for it.
fn writable(s: &State) -> bool {
    reading(s).is_none_or(|path| {
        s.panel_cache
            .get(&path)
            .is_some_and(|p| p["error"].is_null() && p["editable"] == true)
    })
}

fn save(s: &mut State) {
    if !writable(s) {
        return;
    }
    let c = &s.connector_widgets.notion;
    let content = c
        .editing
        .as_deref()
        .map(blocks::markdown)
        .unwrap_or_default();
    let body = match &c.url {
        None => {
            if c.title
                .as_ref()
                .is_none_or(|title| title.text.trim().is_empty())
            {
                super::super::field::ask_for(s, "notion-title", |s| {
                    s.connector_widgets.notion.title.get_or_insert_default()
                });
                return;
            }
            let title = c.title.as_ref().unwrap();
            let mut body = json!({"title": title.text.trim(), "content": content});
            if let Some(pid) = c.parent_id.as_deref().filter(|id| !id.is_empty()) {
                body["parent_id"] = json!(pid);
            }
            body
        }
        Some(url) => {
            let mut body = json!({"id": url, "content": content});
            if let Some(trimmed) = c
                .title
                .as_ref()
                .map(|t| t.text.trim())
                .filter(|t| !t.is_empty())
                && c.original_title
                    .as_deref()
                    .is_some_and(|orig| orig.trim() != trimmed)
            {
                body["title"] = json!(trimmed);
                body["title_changed"] = json!(true);
            }
            body
        }
    };
    send(s, PAGE, body);
}

fn delete(s: &mut State) {
    let Some(url) = s.connector_widgets.notion.url.clone() else {
        return;
    };
    s.connector_widgets.notion.deleting = false;
    send(s, DELETE, json!({ "id": url }));
}

fn handoff_page(s: &mut State) {
    let kind = s.connector_widgets.notion.kind;
    let (Some((bot_id, thread_id)), Some(page)) = (
        super::preferred_bot(s, kind),
        reading(s).and_then(|p| s.panel_cache.get(&p)).cloned(),
    ) else {
        return;
    };
    let title = card::non_empty_or(page["title"].as_str(), "Notion");
    let url = s
        .connector_widgets
        .notion
        .url
        .as_deref()
        .or_else(|| page["url"].as_str())
        .unwrap_or("");
    let cleaned = shown_cached(page["content"].as_str().unwrap_or(""));
    let mut quote = title.clone();
    if !url.is_empty() {
        quote.push('\n');
        quote.push_str(url);
    }
    if !cleaned.trim().is_empty() {
        quote.push_str("\n\n");
        quote.push_str(cleaned.trim());
    }
    let prompt = tr("请阅读这份 Notion 页面内容，帮我梳理重点。");
    card::handoff_note(
        s,
        (&bot_id, thread_id.as_deref()),
        (title, &quote, MAX_HANDOFF_QUOTE_BYTES),
        &prompt,
        close,
    );
}

pub(super) fn wrote(s: &mut State, path: &str, reply: Result<Value, String>) {
    let (slot, path) = super::route(path);
    let widget = ["notion", "team-notion"][slot];
    let c = &mut s.connector_widgets.notion;
    if !c.sent || c.kind != widget {
        if card::settle_drafts(
            &mut s.connector_widgets.notion_drafts,
            &mut s.error,
            |d| d.sent && d.kind == widget,
            |d, err| {
                d.sent = false;
                d.error = Some(err);
            },
            reply,
        ) {
            super::refresh(s, widget);
        }
        return;
    }
    c.sent = false;
    let value = match reply {
        Ok(value) => value,
        Err(error) => {
            c.error = Some(error);
            return;
        }
    };
    if path == DELETE {
        close(s);
    } else if c.url.is_none() {
        match card::https_url(&value, "url") {
            Some(url) => {
                *c = Card {
                    kind: c.kind,
                    grant_id: c.grant_id.take(),
                    url: Some(url.to_owned()),
                    ..Card::default()
                }
            }
            None => {
                c.editing = None;
                close(s);
            }
        }
    } else {
        c.editing = None;
        c.title = None;
        c.original_title = None;
    }
    super::refresh(s, widget);
}

/// Notion's own markup that reads as noise: line breaks become lines, its wrappers (child pages,
/// mentions, colours, callouts) give up their words. What is saved is the page as fetched.
fn shown(content: &str) -> String {
    use std::sync::LazyLock;
    static BREAK: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<br\s*/?>").unwrap());
    static EMPTY: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<empty-block\s*/?>").unwrap());
    // Known limit: a fixed list of Notion's tags; a new one shows as written until it is added.
    static WRAP: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"</?(page|database|data-source|mention-[a-z-]+|span|callout|columns|column|details|summary|synced_block|table_of_contents|unknown|audio|video|file|pdf|image)\b[^>]*>",
        )
        .unwrap()
    });
    // Two spaces before a line's end are Markdown's own line break.
    let lines = BREAK.replace_all(content, "  \n");
    WRAP.replace_all(&EMPTY.replace_all(&lines, "\n"), "")
        .into_owned()
}

const SHOWN_CACHE_CAP: usize = 64;

thread_local! {
    static SHOWN_CACHE: std::cell::RefCell<crate::view::StrCache<std::sync::Arc<str>>> =
        std::cell::RefCell::new(crate::view::BoundedCache::with_cap(SHOWN_CACHE_CAP));
}

pub(in crate::view) fn clear_cache() {
    SHOWN_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn shown_cached(content: &str) -> std::sync::Arc<str> {
    SHOWN_CACHE.with(|cache| {
        cache
            .borrow_mut()
            .get_or_insert_str(content, |_| 0, |_| shown(content).into())
    })
}

pub(crate) fn layer(s: &State, k: &Kit, [width, height]: [f32; 2]) -> Option<El> {
    if !s.connector_widgets.notion.deleting {
        return None;
    }
    let name = display_title(
        reading(s)
            .and_then(|p| s.panel_cache.get(&p))
            .and_then(|p| p["title"].as_str()),
    );
    let (title, details) = (
        t("删除「{0}」？", &[&name]),
        tr("会放进 Notion 的废纸篓，可以在 Notion 里恢复。"),
    );
    Some(
        super::super::confirm_dialog::Confirm::ask(
            k,
            (&title, &details, &tr("删除")),
            ("notion-delete-cancel", "notion-delete-confirm"),
            (true, writing(s), !s.ready),
        )
        .overlay(
            (s, k, &details),
            (None, "notion-delete", [width, height]),
            |s| s.connector_widgets.notion.deleting = false,
            delete,
            |s: &mut State| {
                if !writing(s) {
                    s.connector_widgets.notion.deleting = false;
                }
            },
        ),
    )
}

fn parent_candidates(s: &State, kind: &str) -> Vec<(String, String)> {
    let Some(sidebar) = s
        .panel_cache
        .get(&super::at(kind, &format!("{}?q=", super::NOTION)))
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    sidebar
        .list("sections")
        .iter()
        .flat_map(|s| s.list("pages"))
        .filter_map(|item| {
            let id = item
                .str_nonempty("id")
                .or_else(|| card::https_url(item, "url"))?;
            seen.insert(id.to_owned())
                .then(|| (id.to_owned(), display_title(item["title"].as_str())))
        })
        .take(6)
        .collect()
}

fn writer(s: &State, k: &Kit) -> El {
    let c = &s.connector_widgets.notion;
    let blocked = writing(s) || !s.ready;
    let mut page = card::v(10.0);
    if let Some(title) = &c.title {
        let input = TextInput::new(title)
            .label(tr("标题"))
            .placeholder(tr("标题"))
            .width(None)
            .disabled(writing(s))
            .on_edit(|s: &mut State| s.connector_widgets.notion.title.get_or_insert_default())
            .plain()
            .build(k);
        let state = super::super::field::state(s, "notion-title", title).disabled(writing(s));
        page = page.child(theme::well_state(k, input, state).key("notion-title"));
    }
    if c.url.is_none() {
        let parents = parent_candidates(s, c.kind);
        if !parents.is_empty() {
            let items = std::iter::once(("notion-parent-private".to_owned(), None, tr("私人页面")))
                .chain(
                    parents
                        .into_iter()
                        .enumerate()
                        .map(|(i, (pid, l))| (format!("notion-parent-{i}"), Some(pid), l)),
                )
                .map(|(key, pid, label)| {
                    (
                        key,
                        label,
                        c.parent_id == pid,
                        blocked,
                        move |s: &mut State| {
                            s.connector_widgets.notion.parent_id = pid.clone();
                        },
                    )
                });
            let strip =
                card::choice_strip(k, "notion-parent-picker", "创建位置", None, items).gap(0.0);
            page = page.child(
                card::h(8.0)
                    .child(card::label(k, tr("创建位置"), 12.0, 500.0, k.c.text_muted))
                    .child(strip.shrink().min_w(0.0).scroll_x()),
            );
        }
    }
    let blocks = c.editing.as_deref().unwrap_or_default();
    let mut body = col().w_full().key("notion-text");
    let list = |b: &Block| matches!(b.kind, Kind::Bullet | Kind::Number);
    // The number each list at a depth is at.
    let mut counts = std::collections::BTreeMap::new();
    for (i, block) in blocks.iter().enumerate() {
        let (depth, numbered) = (block.depth(), block.kind == Kind::Number);
        // A list goes on past what is nested deeper, and ends with anything else.
        counts.retain(|&at, _| at < depth || numbered && at == depth);
        let number = if numbered {
            *counts
                .entry(depth)
                .and_modify(|n| *n += 1)
                .or_insert_with(|| block.marker.trim_end_matches(". ").parse().unwrap_or(1))
        } else {
            0
        };
        let tight = i == 0 || list(block) && list(&blocks[i - 1]);
        if let Some(el) = block_el(s, k, i, block, number, blocks.len() == 1) {
            body = body.child(el.pt(if tight { 0.0 } else { 8.0 }));
        }
    }
    let add_label = tr("段落");
    let add_btn = theme::Button::new(add_label.clone())
        .compact()
        .disabled(blocked)
        .label_with(move |style, color| {
            row()
                .gap(4.0)
                .center_y()
                .child(rune::icon(&icons::PLUS, 14.0).color(color).a11y_hidden())
                .child(text(add_label).font(style).color(color))
        })
        .on_press(add_paragraph)
        .build(k)
        .key("notion-add-paragraph");
    page = page.child(body).child(row().w_full().child(add_btn));
    card::v(10.0).child(card::sheet(k).child(page)).child(
        row()
            .w_full()
            .gap(8.0)
            .flex_wrap()
            .justify_end()
            .child(quiet_action(k, "notion-cancel", "取消", writing(s), cancel))
            .child(small_primary(
                k,
                "notion-save",
                "保存",
                blocked || !writable(s),
                save,
            )),
    )
}

fn block_el(s: &State, k: &Kit, i: usize, block: &Block, number: u64, only: bool) -> Option<El> {
    let (ink, size) = (k.c.text_base, 15.0);
    if block.kind == Kind::Fixed {
        let words = shown_cached(&block.raw);
        return (!words.trim().is_empty()).then(|| markdown::render(s, &words, false, size, k));
    }
    let face = match block.kind {
        Kind::Heading(n) => {
            let (sz, h, w) = markdown::PAGE_HEADINGS[(n - 1).min(2)];
            font(k, sz, w).lh(theme::line(k, h))
        }
        _ => font(k, size, 400.0).lh(theme::line(k, size * 1.6)),
    };
    let mut field = rune::text_input(&block.edit, face)
        .key(format!("notion-block-{i}"))
        .grow(1.0)
        .min_w(0.0)
        .color(ink)
        .caret(ink, k.selection())
        .rich_style(rune::RichStyle {
            link: k.c.text_accent,
            code_bg: ink.alpha(0.05),
            ..rune::RichStyle::default()
        })
        .label(tr("正文"))
        .on_edit(move |s: &mut State| block_field(s, i))
        .on_submit(move |s: &mut State, _| enter(s, i))
        .on_input_key(move |s: &mut State, event, _| back(s, i, event));
    if only || block.edit.focused {
        field = field.placeholder(tr("开始写…"), k.c.text_faint);
    }
    let step = size * 1.4;
    let marker = |words: String| text(words).font(face).color(ink).w(step).a11y_hidden();
    let item = match block.kind {
        Kind::Bullet if block.marker.contains('[') => {
            let checked = block.marker != "- [ ] ";
            let toggle = card::interactive(
                el().key(format!("notion-todo-{i}")),
                k,
                "checkbox",
                tr(if checked {
                    "取消完成"
                } else {
                    "标记完成"
                }),
                !writing(s),
                radius::XS,
            )
            .checked(checked)
            .size(step, 24.0)
            .radius(radius::XS)
            .center()
            .child(super::super::checkbox::mark(k, checked).a11y_hidden())
            .on_press(move |s: &mut State| toggle_todo(s, i));
            row().w_full().center_y().child(toggle).child(field)
        }
        Kind::Bullet => row().w_full().child(marker("•".into())).child(field),
        Kind::Number => row()
            .w_full()
            .child(marker(format!("{number}.")))
            .child(field),
        Kind::Quote => row()
            .w_full()
            .gap(10.0)
            .child(
                el().w(2.0)
                    .self_stretch()
                    .fill(k.c.border_base)
                    .a11y_hidden(),
            )
            .child(field),
        Kind::Heading(_) => row().w_full().pt(4.0).child(field),
        _ => row().w_full().child(field),
    };
    Some(item.pl(step * block.depth() as f32))
}

pub(crate) fn card(s: &State, k: &Kit) -> El {
    let c = &s.connector_widgets.notion;
    let read = reading(s).map(|path| reply(s, k, &path, c.kind));
    let page = read.as_ref().and_then(|r| r.as_ref().ok());
    let title = match (&c.url, page) {
        (None, _) => tr("新页面"),
        // The page's own title is in the box under it.
        (Some(_), Some(_)) if c.editing.is_some() => tr("编辑页面"),
        (Some(_), Some(p)) => display_title(p["title"].as_str()),
        _ => "Notion".to_owned(),
    };
    let viewing = c.editing.is_none();
    let editable = viewing && page.is_some_and(|p| p["editable"] == true);
    let busy = writing(s) || !s.ready;
    let btn = |key: &'static str, tip, glyph: &'static rune::Icon, off, on: fn(&mut State)| {
        icon_button_off(key, tr(tip), glyph, 28.0, k, off, on)
    };
    let mut actions = Vec::new();
    if viewing && page.is_some() && super::preferred_bot(s, c.kind).is_some() {
        actions.push(btn(
            "notion-handoff-bot",
            "带到聊天",
            &picons::BOT,
            !s.ready,
            handoff_page,
        ));
    }
    if editable {
        actions.extend([
            btn("notion-edit", "编辑", &picons::PENCIL, busy, edit),
            btn("notion-delete-open", "删除", &icons::TRASH_2, busy, |s| {
                s.connector_widgets.notion.deleting = true;
            }),
        ]);
    }
    if let Some(url) = c.url.clone().filter(|_| viewing) {
        let glyph =
            super::super::panels::connections::brands::glyph("notion").unwrap_or(&icons::HYPERLINK);
        actions.push(card::open_url_btn(
            k,
            "notion-card-open",
            "在 Notion 打开",
            glyph,
            url,
        ));
    }
    let mut content = card::v(10.0).children(c.error.as_deref().map(|e| notice::danger(k, e)));
    if !viewing && page.is_some_and(|p| p["editable"] == true && p["content"] != c.original) {
        content = content.child(
            notice::caution(k, tr("这个页面在 Notion 里又改过，保存会覆盖那些改动。"))
                .key("notion-changed-since"),
        );
    }
    if let Some(p) = page
        && p["editable"] != true
    {
        let reason = p
            .str_nonempty("read_only_reason")
            .map(t_server)
            .unwrap_or_else(|| tr("此页面暂不支持直接编辑，可在 Notion 中打开。"));
        content = content.child(
            card::h(6.0)
                .key("notion-read-only-note")
                .px(10.0)
                .py(6.0)
                .radius(radius::MD)
                .fill(theme::tint(k))
                .child(
                    rune::icon(&icons::CIRCLE_ALERT, 14.0)
                        .color(k.c.icon_base)
                        .a11y_hidden(),
                )
                .child(card::wrap_text(
                    reason,
                    font(k, 12.0, 400.0),
                    k.c.text_muted,
                )),
        );
    }
    let body = match (viewing, read) {
        (false, Some(Err(status))) => card::v(10.0).child(*status).child(writer(s, k)),
        (false, _) => writer(s, k),
        (true, Some(Ok(p))) => card::sheet(k).child(markdown::document(
            s,
            &shown_cached(p["content"].as_str().unwrap_or("")),
            k,
        )),
        (true, Some(Err(status))) => *status,
        (true, None) => col(),
    };
    card::shell(
        s,
        k,
        ("notion-card", title, false),
        actions,
        (writing(s), close),
        None,
        content.child(body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_widget_refresh_alone_retires_the_previous_workspaces_drafts() {
        let refresh = |s: &mut State, kind: &str, grant: Option<&str>| {
            let list = notion_path(s, kind);
            s.connector_widgets.reading.insert(list.clone());
            answer(s, list, Ok(json!({"sections":[],"grant_id":grant})));
        };
        for kind in ["notion", "team-notion"] {
            for original in [None, Some("first")] {
                let mut s = State {
                    ready: true,
                    ..State::default()
                };
                refresh(&mut s, kind, original);
                create(&mut s, kind);
                s.connector_widgets.notion.title = Some(TextEdit::new("old draft"));
                close(&mut s);
                refresh(&mut s, kind, original);
                create(&mut s, kind);
                assert_eq!(
                    s.connector_widgets.notion.title.as_ref().unwrap().text,
                    "old draft"
                );
                close(&mut s);
                refresh(&mut s, kind, Some("second"));
                create(&mut s, kind);
                assert_eq!(s.connector_widgets.notion.title.as_ref().unwrap().text, "");
                s.connector_widgets.notion.title = Some(TextEdit::new("new draft"));
                save(&mut s);
                assert!(s.actions.iter().any(|a| matches!(a,
                    Action::ConnectorWrite(path, body)
                        if *path == at(kind,PAGE) && body["grant_id"] == "second" && body["title"] == "new draft"
                )));
            }
        }
    }

    #[test]
    fn delayed_notion_save_only_updates_its_original_draft() {
        for (reply, changed, expected) in [
            (Err("offline".to_owned()), false, "pending"),
            (Ok(json!({"error":"offline"})), false, "pending"),
            (Err("offline".to_owned()), true, ""),
            (Ok(json!({"url":"https://notion.so/saved"})), false, ""),
        ] {
            let mut s = State {
                ready: true,
                islands: vec![json!({"id":"mine","kind":"notion"})],
                ..State::default()
            };
            create(&mut s, "notion");
            s.connector_widgets.notion.title = Some(TextEdit::new("pending"));
            save(&mut s);
            if changed {
                super::super::forget_drafts(&mut s, "notion");
            }
            let other = "https://notion.so/another";
            assert!(open(&mut s, "mine", other));
            super::super::answer(&mut s, PAGE.into(), reply);
            assert_eq!(link(&s).as_deref(), Some(other));
            assert!(s.connector_widgets.notion.error.is_none());
            create(&mut s, "notion");
            let draft = &s.connector_widgets.notion;
            assert_eq!(draft.title.as_ref().unwrap().text, expected);
            assert_eq!(draft.error.is_some(), !expected.is_empty());
        }
    }

    #[test]
    fn an_offline_notion_title_still_accepts_spaces() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        create(&mut s, "notion");
        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (680., 520.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        let (x, y) = rt.find("notion-title").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        rt.ime(rune::Ime::Commit("draft".into()));
        rt.frame(0.);
        rt.update(|s, _| s.ready = false);
        rt.frame(0.);
        rt.ime(rune::Ime::Commit(" title".into()));
        rt.frame(0.);
        assert_eq!(
            rt.state
                .connector_widgets
                .notion
                .title
                .as_ref()
                .unwrap()
                .text,
            "draft title"
        );
    }

    #[test]
    fn notion_drafts_return_only_to_the_same_page_and_scope() {
        let mut s = State::default();
        let title = |s: &State| {
            s.connector_widgets
                .notion
                .title
                .as_ref()
                .unwrap()
                .text
                .clone()
        };
        s.islands = vec![json!({"id":"private","kind":"notion"})];
        create(&mut s, "notion");
        s.connector_widgets.notion.title = Some(TextEdit::new("pending"));
        close(&mut s);
        create(&mut s, "team-notion");
        assert!(title(&s).is_empty());
        assert!(open(&mut s, "private", "https://notion.so/second"));
        assert!(s.connector_widgets.notion.title.is_none());
        create(&mut s, "notion");
        assert_eq!(title(&s), "pending");
        cancel(&mut s);
        create(&mut s, "notion");
        assert!(title(&s).is_empty());
    }

    #[test]
    fn notions_own_markup_gives_way_to_its_words() {
        let page = "一<br />二\n<page url=\"https://x\">子页</page>\n<span color=\"red\">红</span><mention-user url=\"u\"/>\n`a<b>`";
        assert_eq!(super::shown(page), "一  \n二\n子页\n红\n`a<b>`");
    }

    #[test]
    fn editing_existing_page_sends_title_changed_only_when_title_differs() {
        let url = "https://www.notion.so/page-1";
        let path = path("notion", url);
        let mut s = State {
            ready: true,
            ..State::default()
        };
        s.connector_widgets.notion = Card {
            kind: "notion",
            url: Some(url.to_owned()),
            ..Card::default()
        };
        s.panel_cache.insert(
            path,
            json!({"title": "原标题", "url": url, "editable": true, "content": "正文"}),
        );
        edit(&mut s);
        assert_eq!(
            s.connector_widgets
                .notion
                .title
                .as_ref()
                .map(|t| t.text.as_str()),
            Some("原标题")
        );
        // Unchanged title omits title_changed.
        save(&mut s);
        assert!(matches!(
            s.actions.last(),
            Some(Action::ConnectorWrite(_, body))
                if body["id"] == url && body.get("title_changed").is_none()
        ));
        // Changed title sends title and title_changed: true.
        s.connector_widgets.reading.clear();
        s.connector_widgets.notion.title = Some(TextEdit::new("新标题"));
        save(&mut s);
        assert!(matches!(
            s.actions.last(),
            Some(Action::ConnectorWrite(_, body))
                if body["id"] == url && body["title"] == "新标题" && body["title_changed"] == true
        ));
    }

    #[test]
    fn todo_checkbox_toggles_and_serializes_to_markdown() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        s.connector_widgets.notion.editing =
            Some(blocks::parse("- [ ] 买牛奶 {color=\"blue\"}\n- [x] 写报告"));
        toggle_todo(&mut s, 0);
        toggle_todo(&mut s, 1);
        let md = blocks::markdown(s.connector_widgets.notion.editing.as_deref().unwrap());
        assert_eq!(md, "- [x] 买牛奶 {color=\"blue\"}\n- [ ] 写报告");
    }

    #[test]
    fn a_nested_numbered_list_counts_on_its_own() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        create(&mut s, "notion");
        s.connector_widgets.notion.editing = Some(blocks::parse(
            "3. a\n\t1. a1\n\t2. a2\n4. b\n\t- point\n5. c\n\t1. c1\nwords\n1. d",
        ));
        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (680., 900.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        let numbers: Vec<_> = rt
            .elements()
            .into_iter()
            .filter_map(|e| e.text)
            .filter(|text| {
                text.strip_suffix('.')
                    .is_some_and(|n| n.parse::<u64>().is_ok())
            })
            .collect();
        assert_eq!(numbers, ["3.", "1.", "2.", "4.", "5.", "1.", "1."]);
    }

    #[test]
    fn read_only_page_shows_reason_and_handoff_button() {
        let url = "https://www.notion.so/ro";
        let path = path("notion", url);
        let mut s = State {
            ready: true,
            bots: vec![json!({"id": "b1", "name": "助手", "main": true})],
            selected: Some("b1".into()),
            ..State::default()
        };
        s.connector_widgets.notion = Card {
            kind: "notion",
            url: Some(url.to_owned()),
            ..Card::default()
        };
        s.panel_cache.insert(
            path,
            json!({
                "title": "数据库视图",
                "url": url,
                "editable": false,
                "read_only_reason": "该页面包含数据库块，暂不支持直接编辑。",
                "content": "内容摘要"
            }),
        );
        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (680.0, 520.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("notion-read-only-note").is_some());
        assert!(rt.find("notion-edit").is_none());
        assert!(rt.find("notion-delete-open").is_none());
        assert!(rt.find("notion-handoff-bot").is_some());
        assert!(rt.elements().iter().any(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("该页面包含数据库块"))
        }));
    }

    #[test]
    fn new_page_includes_selected_parent_id_when_set() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        create(&mut s, "notion");
        s.connector_widgets.notion.title = Some(TextEdit::new("子页面"));
        s.connector_widgets.notion.parent_id = Some("parent-abc".into());
        save(&mut s);
        assert!(matches!(
            s.actions.last(),
            Some(Action::ConnectorWrite(p, body))
                if p == PAGE && body["title"] == "子页面" && body["parent_id"] == "parent-abc"
        ));
    }

    #[test]
    fn a_reopened_draft_waits_for_an_editable_page() {
        let mut s = State {
            ready: true,
            islands: vec![json!({"id":"notes","kind":"notion"})],
            ..State::default()
        };
        let url = "https://example.org/page";
        let page = path("notion", url);
        let editable = json!({"title":"Notes","content":"Original","editable":true});
        assert!(open(&mut s, "notes", url));
        answer(&mut s, page.clone(), Ok(editable.clone()));
        edit(&mut s);
        s.connector_widgets.notion.title = Some(TextEdit::new("Draft"));
        close(&mut s);
        assert!(open(&mut s, "notes", url));
        let mut rt = rune::Runtime::new(
            s,
            |s, _| card(s, &crate::theme::kit(false)),
            (480., 800.),
            rune::Env::new(false, 1.),
        );
        for (reply, status) in [
            (None, "connector-reading"),
            (Some(Err("offline".into())), "connector-retry-notion"),
            (Some(Ok(json!({"editable":false}))), "notion-read-only-note"),
        ] {
            if let Some(reply) = reply {
                rt.update(|s, _| answer(s, page.clone(), reply));
            }
            rt.frame(0.);
            assert!(rt.find(status).is_some());
            assert!(rt.find("notion-title").is_some());
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some("notion-save") && e.disabled)
            );
            save(&mut rt.state);
            assert!(!writing(&rt.state));
            rt.update(|s, _| assert!(open(s, "notes", url)));
        }
        rt.update(|s, _| answer(s, page, Ok(editable)));
        rt.frame(0.);
        let (x, y) = rt.find("notion-save").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert!(matches!(rt.state.actions.last(),
            Some(Action::ConnectorWrite(_, body)) if body["title"] == "Draft"));
    }

    #[test]
    fn opening_a_page_again_reads_it_before_it_can_be_edited() {
        let url = "https://www.notion.so/cached-page";
        let page_path = path("notion", url);
        let mut s = State {
            ready: true,
            islands: vec![json!({"id": "n1", "kind": "notion"})],
            ..State::default()
        };
        s.panel_cache.insert(
            page_path.clone(),
            json!({"title": "Old", "url": url, "editable": true, "content": "Old"}),
        );

        assert!(open(&mut s, "n1", url));
        assert!(!s.panel_cache.contains_key(&page_path));
        assert!(s.connector_widgets.reading.contains(&page_path));
    }
}
