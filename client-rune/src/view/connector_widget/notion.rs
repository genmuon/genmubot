//! One Notion page as a card over the window: what a row of the Notion widget opens, in place
//! of the Notion app. It reads, edits the page block by block as it reads ([`blocks`]), makes a
//! new private page and sends one to Notion's trash. Notion's own page stays one key away in
//! the header.
use super::*;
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

/// The open page's read, when there is a page to read.
pub(super) fn reading(s: &State) -> Option<String> {
    let card = &s.connector_widgets.notion;
    card.url.as_deref().map(|url| path(card.kind, url))
}

/// The open page's address in Notion.
pub(crate) fn link(s: &State) -> Option<String> {
    s.connector_widgets.notion.url.clone()
}

/// A change this card sent, answered as a read is.
pub(super) fn writes(path: &str) -> bool {
    matches!(super::route(path).1, PAGE | DELETE)
}

/// A save or delete is out, from this card or one closed since: nothing else is sent meanwhile.
fn writing(s: &State) -> bool {
    s.connector_widgets.reading.iter().any(|path| writes(path))
}

/// The kind of Notion widget `id` is, if it is one.
fn own(s: &State, id: &str) -> Option<&'static str> {
    s.islands
        .iter()
        .find(|item| item["id"] == id)
        .and_then(super::kind)
        .filter(|kind| super::app(kind) == "notion")
}

/// Takes the card away and keeps it if something typed in it was not saved.
fn put_away(s: &mut State) {
    let mut card = std::mem::take(&mut s.connector_widgets.notion);
    if card.unsaved() {
        card.deleting = false;
        s.connector_widgets.notion_drafts.push(card);
    }
}

pub(super) fn grant<'a>(s: &'a State, kind: &str) -> Option<&'a str> {
    match &s.connector_widgets.notion_grants[slot(kind)] {
        Some(grant) => grant.as_deref(),
        None => connector(s, kind)?["grant_id"].as_str(),
    }
}

/// Another administrator can reconnect the team widget without opening our settings.
pub(super) fn observe(s: &mut State, index: usize, next: Option<&str>) {
    let kind = ["notion", "team-notion"][index];
    if grant(s, kind) != next {
        forget_drafts(s, kind);
    }
    s.connector_widgets.notion_grants[index] = Some(next.map(str::to_owned));
}

/// The card put away with words for this page, or for a new one.
fn kept(s: &mut State, kind: &str, url: Option<&str>) -> Option<Card> {
    let saving = writing(s);
    let drafts = &s.connector_widgets.notion_drafts;
    let current = grant(s, kind);
    // A new page on its way to Notion is not begun a second time.
    let i = drafts.iter().position(|card| {
        card.kind == kind
            && card.grant_id.as_deref() == current
            && card.url.as_deref() == url
            && !(saving && card.sent && url.is_none())
    })?;
    Some(s.connector_widgets.notion_drafts.remove(i))
}

/// A row of the Notion widget was pressed: its page opens here. Any other row answers false.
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
    raw.filter(|t| !t.trim().is_empty())
        .map_or_else(|| tr("未命名"), str::to_owned)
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

pub(crate) fn edit(s: &mut State) {
    let page = reading(s).and_then(|path| s.panel_cache.get(&path));
    let current_title = page
        .and_then(|page| page["title"].as_str())
        .unwrap_or("")
        .to_owned();
    let content = page
        .and_then(|page| page["content"].as_str())
        .unwrap_or("")
        .to_owned();
    let mut blocks = blocks::parse(&content);
    if blocks.iter().all(|b| b.kind == Kind::Fixed) {
        blocks.push(paragraph(""));
    }
    let card = &mut s.connector_widgets.notion;
    card.title = Some(TextEdit::new(&current_title));
    card.original_title = Some(current_title);
    card.original = content;
    card.editing = Some(blocks);
    card.error = None;
}

fn paragraph(indent: &str) -> Block {
    Block::new(
        Kind::Text,
        indent,
        "",
        blocks::field(String::new(), Vec::new()),
    )
}

/// The field of block `i`.
fn block_field(s: &mut State, i: usize) -> &mut TextEdit {
    // While a save is out, what is typed would be lost to its answer.
    let busy = writing(s);
    let card = &mut s.connector_widgets.notion;
    match card.editing.as_mut() {
        Some(blocks) if i < blocks.len() && !busy => &mut blocks[i].edit,
        _ => &mut card.spare,
    }
}

/// Typing goes on in block `i`, at byte `at`.
fn focus(blocks: &mut [Block], i: usize, at: usize) {
    for (j, block) in blocks.iter_mut().enumerate() {
        block.edit.focused = j == i;
    }
    blocks[i].edit.set_caret(at);
}

/// A field's words from `from` to `to`, with their marks; a pill goes only whole.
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

/// Return in block `i`: an item goes on with the next one, any other block with a paragraph,
/// the words after the caret going along. Return in an empty item ends the list.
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
        Kind::Number => {
            let n: u64 = block.marker.trim_end_matches(". ").parse().unwrap_or(0);
            format!("{}. ", n + 1)
        }
        _ => String::new(),
    };
    let kind = if list { block.kind } else { Kind::Text };
    let indent = match block.kind {
        Kind::Heading(_) => String::new(),
        _ => block.indent.clone(),
    };
    let (before, after) = (
        part(&block.edit, 0, at),
        part(&block.edit, at, block.edit.text.len()),
    );
    if at == 0 && !after.text.is_empty() {
        // At a block's start, an empty one goes in above it.
        blocks.insert(i, Block::new(kind, &indent, &marker, before));
        return focus(blocks, i + 1, 0);
    }
    block.edit = before;
    blocks.insert(i + 1, Block::new(kind, &indent, &marker, after));
    focus(blocks, i + 1, 0);
}

/// Backspace at block `i`'s start: an empty item goes, a heading, item or quote becomes a
/// paragraph, and a paragraph joins the block before it. `true` when the key was taken.
fn back(s: &mut State, i: usize, event: &rune::KeyEvent) -> bool {
    if writing(s) {
        return false;
    }
    let Some(blocks) = s.connector_widgets.notion.editing.as_mut() else {
        return false;
    };
    let Some(block) = blocks.get(i) else {
        return false;
    };
    let plain = event.mods == rune::Mods::default();
    if event.key != rune::Key::Backspace || !plain || block.edit.preedit().is_some() {
        return false;
    }
    if block.edit.range() != (0, 0) {
        return false;
    }
    let empty = block.edit.text.is_empty();
    // The block before, past blank lines.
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
            let text = format!("{}{}", into.text, from.text);
            blocks[j].edit = blocks::field(text, marks);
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
            let block = &mut blocks[i];
            block.kind = Kind::Text;
            block.marker.clear();
        }
    }
    true
}

/// Flips a Markdown todo checkbox (`- [ ] ` <-> `- [x] `) in block `i`.
fn toggle_todo(s: &mut State, i: usize) {
    if writing(s) {
        return;
    }
    if let Some(block) = s
        .connector_widgets
        .notion
        .editing
        .as_mut()
        .and_then(|blocks| blocks.get_mut(i))
    {
        block.toggle_todo();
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
    let card = &mut s.connector_widgets.notion;
    card.editing = None;
    if card.url.is_none() {
        return close(s);
    }
    card.title = None;
    card.original_title = None;
    card.error = None;
}

fn send(s: &mut State, path: &str, mut body: Value) {
    if !s.ready || writing(s) {
        return;
    }
    // Only one is out at a time: an answer that never came is not this one's.
    for card in &mut s.connector_widgets.notion_drafts {
        card.sent = false;
    }
    let card = &mut s.connector_widgets.notion;
    if let Some(grant) = &card.grant_id {
        body["grant_id"] = json!(grant);
    }
    card.sent = true;
    card.error = None;
    let path = super::at(card.kind, path);
    s.connector_widgets.reading.insert(path.clone());
    s.dispatch(Action::ConnectorWrite(path, body));
}

fn save(s: &mut State) {
    let card = &s.connector_widgets.notion;
    let content = card
        .editing
        .as_deref()
        .map(blocks::markdown)
        .unwrap_or_default();
    let body = match &card.url {
        None => {
            let Some(title) = &card.title else {
                return;
            };
            let mut body = json!({"title": title.text.trim(), "content": content});
            if let Some(parent_id) = card.parent_id.as_deref().filter(|id| !id.is_empty()) {
                body["parent_id"] = json!(parent_id);
            }
            body
        }
        Some(url) => {
            let mut body = json!({"id": url, "content": content});
            if let Some(title) = &card.title {
                let trimmed = title.text.trim();
                let changed = card
                    .original_title
                    .as_deref()
                    .is_some_and(|orig| orig.trim() != trimmed);
                if changed && !trimmed.is_empty() {
                    body["title"] = json!(trimmed);
                    body["title_changed"] = json!(true);
                }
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
    let Some((bot_id, thread_id)) = super::preferred_bot(s, kind) else {
        return;
    };
    let page = reading(s)
        .and_then(|path| s.panel_cache.get(&path))
        .cloned();
    let Some(page) = page else {
        return;
    };
    let title = page["title"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("Notion")
        .to_owned();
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
    if !s.allow_chat_texts(&[&quote, &title, &prompt]) {
        return;
    }
    close(s);
    s.select_bot_and_thread(&bot_id, thread_id.as_deref());
    if s.selected.as_deref() != Some(bot_id.as_str()) {
        return;
    }
    s.handoff_selection_note(title, &quote, MAX_HANDOFF_QUOTE_BYTES, &prompt, true);
}

/// Notion answered a change. A refusal stays on the card with what was typed; a saved page is
/// shown as Notion now has it, a new one opens, a deleted one closes; the widget reads again.
pub(super) fn wrote(s: &mut State, path: &str, reply: Result<Value, String>) {
    let (slot, path) = super::route(path);
    let widget = ["notion", "team-notion"][slot];
    let card = &mut s.connector_widgets.notion;
    // Another page was opened since: the widget hears of it, and a card kept for its words lets
    // them go when they are saved.
    if !card.sent || card.kind != widget {
        let drafts = &mut s.connector_widgets.notion_drafts;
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
    let value = match reply {
        Ok(value) => value,
        Err(error) => {
            card.error = Some(error);
            return;
        }
    };
    if path == DELETE {
        close(s);
    } else if card.url.is_none() {
        match value["url"]
            .as_str()
            .filter(|url| url.starts_with("https://"))
        {
            Some(url) => {
                *card = Card {
                    kind: card.kind,
                    grant_id: card.grant_id.take(),
                    url: Some(url.to_owned()),
                    ..Card::default()
                }
            }
            None => {
                card.editing = None;
                close(s)
            }
        }
    } else {
        card.editing = None;
        card.title = None;
        card.original_title = None;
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
    let card = &s.connector_widgets.notion;
    if !card.deleting {
        return None;
    }
    let name = display_title(
        reading(s)
            .and_then(|path| s.panel_cache.get(&path))
            .and_then(|page| page["title"].as_str()),
    );
    let title = t("删除「{0}」？", &[&name]);
    let details = tr("会放进 Notion 的废纸篓，可以在 Notion 里恢复。");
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

/// Cached sidebar pages that can serve as a parent for a newly created page.
fn parent_candidates(s: &State, kind: &str) -> Vec<(String, String)> {
    let path = super::at(kind, &format!("{}?q=", super::NOTION));
    let Some(sidebar) = s.panel_cache.get(&path) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for section in sidebar.list("sections") {
        for item in section.list("pages") {
            let Some(id) = item
                .str_nonempty("id")
                .or_else(|| item["url"].as_str().filter(|u| u.starts_with("https://")))
            else {
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let title = item["title"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| tr("未命名"));
            out.push((id.to_owned(), title));
            if out.len() >= 6 {
                return out;
            }
        }
    }
    out
}

fn writer(s: &State, k: &Kit) -> El {
    let card = &s.connector_widgets.notion;
    let blocked = writing(s) || !s.ready;
    let mut page = col().w_full().gap(10.0);
    if let Some(title) = &card.title {
        page = page.child(
            crate::theme::well(
                k,
                TextInput::new(title)
                    .label(tr("标题"))
                    .placeholder(tr("标题"))
                    .width(None)
                    .disabled(writing(s))
                    .on_edit(|s: &mut State| {
                        let card = &mut s.connector_widgets.notion;
                        card.title.get_or_insert_default()
                    })
                    .plain()
                    .build(k),
                title.focused,
            )
            .key("notion-title"),
        );
    }
    if card.url.is_none() {
        let parents = parent_candidates(s, card.kind);
        if !parents.is_empty() {
            let mut strip =
                super::super::tabs::choices(k, "notion-parent-picker", "创建位置").gap(0.0);
            strip = strip.child(super::super::tabs::choice_on(
                k,
                "notion-parent-picker",
                "notion-parent-private",
                &tr("私人页面"),
                card.parent_id.is_none(),
                blocked,
                |s: &mut State| s.connector_widgets.notion.parent_id = None,
            ));
            for (idx, (pid, label)) in parents.into_iter().enumerate() {
                let selected = card.parent_id.as_deref() == Some(pid.as_str());
                strip = strip.child(super::super::tabs::choice_on(
                    k,
                    "notion-parent-picker",
                    &format!("notion-parent-{idx}"),
                    &label,
                    selected,
                    blocked,
                    move |s: &mut State| s.connector_widgets.notion.parent_id = Some(pid.clone()),
                ));
            }
            page = page.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(tr("创建位置"))
                            .font(font(k, 12.0, 500.0))
                            .color(k.c.text_muted),
                    )
                    .child(strip.shrink().min_w(0.0).scroll_x()),
            );
        }
    }
    let empty = card.url.is_none()
        && card
            .title
            .as_ref()
            .is_some_and(|title| title.text.trim().is_empty());
    let blocks = card.editing.as_deref().unwrap_or_default();
    let mut body = col().w_full().key("notion-text");
    let list = |b: &Block| matches!(b.kind, Kind::Bullet | Kind::Number);
    let mut number = 0;
    for (i, block) in blocks.iter().enumerate() {
        number = match (block.kind, i.checked_sub(1).map(|j| &blocks[j])) {
            (Kind::Number, Some(before)) if before.kind == Kind::Number => number + 1,
            (Kind::Number, _) => block.marker.trim_end_matches(". ").parse().unwrap_or(1),
            _ => 0,
        };
        // Items of one list sit line under line, as the page reads them.
        let tight = i == 0 || list(block) && list(&blocks[i - 1]);
        if let Some(el) = block_el(s, k, i, block, number, blocks.len() == 1) {
            body = body.child(el.pt(if tight { 0.0 } else { 8.0 }));
        }
    }
    page.child(body)
        .child(row().w_full().child(super::super::panels::small_action(
            k,
            "notion-add-paragraph",
            "＋ 段落",
            blocked,
            add_paragraph,
        )))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(super::super::panels::quiet_action(
                    k,
                    "notion-cancel",
                    "取消",
                    writing(s),
                    cancel,
                ))
                .child(super::super::panels::small_primary(
                    k,
                    "notion-save",
                    "保存",
                    blocked || empty,
                    save,
                )),
        )
}

/// Block `i` set as it reads, typed in where it can be: a heading at its size, an item after
/// its bullet or number, a quote beside its bar. What cannot be typed in reads as it is.
fn block_el(s: &State, k: &Kit, i: usize, block: &Block, number: u64, only: bool) -> Option<El> {
    use crate::theme::{font, line};
    let ink = k.c.text_base;
    let size = 13.0;
    if block.kind == Kind::Fixed {
        let words = shown_cached(&block.raw);
        return (!words.trim().is_empty())
            .then(|| super::super::markdown::render(s, &words, false, size, k));
    }
    let face = match block.kind {
        Kind::Heading(n) => {
            let (size, height, weight) = super::super::markdown::CHAT_HEADINGS[(n - 1).min(2)];
            font(k, size, weight).lh(line(k, height))
        }
        _ => font(k, size, 400.0).lh(line(k, size * 1.6)),
    };
    let mut field = rune::text_input(&block.edit, face)
        .key(format!("notion-block-{i}"))
        .grow(1.0)
        .min_w(0.0)
        .color(ink)
        .caret(ink, k.selection())
        // Links and code as the page reads them.
        .rich_style(rune::RichStyle {
            link: k.c.text_accent,
            code_bg: k.c.text_base.alpha(0.05),
            ..rune::RichStyle::default()
        })
        .label(tr("正文"))
        .on_edit(move |s: &mut State| block_field(s, i))
        .on_submit(move |s: &mut State, _| enter(s, i))
        .on_input_key(move |s: &mut State, event, _| back(s, i, event));
    if only || block.edit.focused {
        field = field.placeholder(tr("开始写…"), k.c.text_faint);
    }
    // Lists sit a step in, as the page reads them.
    let step = size * 1.4;
    let marker = |words: String| text(words).font(face).color(ink).w(step).a11y_hidden();
    let item = match block.kind {
        Kind::Bullet if block.marker.contains('[') => {
            let checked = block.marker != "- [ ] ";
            let glyph = if checked { "☑" } else { "☐" };
            let blocked = writing(s);
            let toggle = el()
                .key(format!("notion-todo-{i}"))
                .role("checkbox")
                .label(if checked {
                    tr("取消完成")
                } else {
                    tr("标记完成")
                })
                .checked(checked)
                .focusable(!blocked)
                .focus_halo(k, crate::theme::radius::XS)
                .hover(crate::theme::hover_fill(k))
                .cursor(rune::Cursor::Pointer)
                .w(step)
                .h(24.0)
                .radius(crate::theme::radius::XS)
                .center()
                .child(
                    text(glyph)
                        .font(face)
                        .color(if checked { k.c.text_accent } else { ink })
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut State| toggle_todo(s, i));
            row().w_full().center_y().child(toggle).child(field)
        }
        Kind::Bullet => row().w_full().child(marker("•".to_owned())).child(field),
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
    let card = &s.connector_widgets.notion;
    let read = reading(s).map(|path| reply(s, k, &path, card.kind));
    let page = read.as_ref().and_then(|read| read.as_ref().ok());
    let title = match (&card.url, page) {
        (None, _) => tr("新页面"),
        (Some(_), Some(page)) => display_title(page["title"].as_str()),
        _ => "Notion".to_owned(),
    };
    let viewing = card.editing.is_none();
    let editable = viewing && page.is_some_and(|page| page["editable"] == true);
    let busy = writing(s) || !s.ready;
    let url = card.url.clone();
    let mut header = super::super::reader::bar("notion-card-header").child(
        super::super::reader::title(s, k, "notion-card-title", title),
    );
    if viewing && page.is_some() && super::preferred_bot(s, card.kind).is_some() {
        header = header.child(icon_button_off(
            "notion-handoff-bot",
            tr("带到聊天"),
            &super::super::panels::icons::BOT,
            28.0,
            k,
            !s.ready,
            handoff_page,
        ));
    }
    if editable {
        header = header.child(icon_button_off(
            "notion-edit",
            tr("编辑"),
            &super::super::panels::icons::PENCIL,
            28.0,
            k,
            busy,
            edit,
        ));
    }
    if editable {
        header = header.child(icon_button_off(
            "notion-delete-open",
            tr("删除"),
            &icons::TRASH_2,
            28.0,
            k,
            busy,
            |s| s.connector_widgets.notion.deleting = true,
        ));
    }
    if let Some(url) = url.filter(|_| viewing) {
        header = header.child(icon_button(
            "notion-card-open",
            tr("在 Notion 打开"),
            super::super::panels::connections::brands::glyph("notion").unwrap_or(&icons::HYPERLINK),
            28.0,
            k,
            move |s| s.dispatch(Action::OpenUrl(url.clone())),
        ));
    }
    header = header.child(icon_button_off(
        "notion-card-close",
        tr("关闭面板"),
        &icons::X,
        28.0,
        k,
        writing(s),
        close,
    ));
    let mut content = col().w_full().gap(10.0);
    if let Some(error) = &card.error {
        content = content.child(notice::danger(k, error));
    }
    // Words kept from before: a save replaces the whole page.
    if !viewing && page.is_some_and(|page| page["content"] != card.original) {
        content = content.child(
            notice::caution(k, tr("这个页面在 Notion 里又改过，保存会覆盖那些改动。"))
                .key("notion-changed-since"),
        );
    }
    if viewing
        && let Some(page) = page
        && page["editable"] != true
    {
        let reason = page["read_only_reason"]
            .as_str()
            .filter(|r| !r.trim().is_empty())
            .map(t_server)
            .unwrap_or_else(|| tr("此页面暂不支持直接编辑，可在 Notion 中打开。"));
        content = content.child(
            row()
                .key("notion-read-only-note")
                .w_full()
                .gap(6.0)
                .px(10.0)
                .py(6.0)
                .radius(crate::theme::radius::MD)
                .fill(crate::theme::tint(k))
                .center_y()
                .child(
                    rune::icon(&icons::CIRCLE_ALERT, 14.0)
                        .color(k.c.text_muted)
                        .a11y_hidden(),
                )
                .child(
                    text(reason)
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    let body = match (viewing, read) {
        (false, _) => writer(s, k),
        (true, Some(Ok(page))) => {
            let content = shown_cached(page["content"].as_str().unwrap_or(""));
            super::super::markdown::document(s, &content, k)
        }
        (true, Some(Err(status))) => *status,
        (true, None) => col(),
    };
    super::super::reader::card_shell(
        k,
        "notion-card",
        super::super::reader::head(k, header),
        content.child(body),
        false,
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
}
