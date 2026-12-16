//! Safe native Markdown with a fenced-code header and clipboard action.
use super::code_block::CodeBlock;
use super::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[derive(Debug, PartialEq)]
enum Segment {
    Markdown { text: Arc<str>, hash: u64 },
    Code(CodeBlock),
}

#[cfg(test)]
impl Segment {
    fn markdown(source: String) -> Self {
        let text: Arc<str> = Arc::from(source);
        let hash = hash_str(&text);
        Self::Markdown { text, hash }
    }
}

#[inline]
fn hash_str(s: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

const SEGMENTS_CACHE_CAP: usize = 128;
const SEGMENTS_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;
const SEGMENTS_ENTRY_MAX_BYTES: usize = 1024 * 1024;
const RENDERED_CACHE_CAP: usize = 384;
const RENDERED_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
const STREAMING_RENDERED_CACHE_CAP: usize = 32;
const STREAMING_RENDERED_CACHE_MAX_BYTES: usize = 512 * 1024;
const BREAKABLE_CACHE_CAP: usize = 128;
const BREAKABLE_CACHE_MAX_BYTES: usize = 512 * 1024;

type SegmentsCacheKey = (u64, usize);
type SegmentsCacheEntry = (Arc<str>, Arc<[Segment]>);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RenderedCacheKey {
    source_hash: u64,
    source_len: usize,
    style_hash: u64,
    typed: bool,
    reveal: bool,
    from_hash: u64,
    block_keys_hash: u64,
}

struct RenderedCacheEntry {
    source: Arc<str>,
    from: Option<Arc<str>>,
    block_keys: Vec<(usize, String)>,
    el: El,
}

impl RenderedCacheEntry {
    fn matches(
        &self,
        source: &Arc<str>,
        from: Option<&str>,
        block_keys: &[(usize, String)],
    ) -> bool {
        (Arc::ptr_eq(&self.source, source) || self.source.as_ref() == source.as_ref())
            && self.from.as_deref() == from
            && self.block_keys.as_slice() == block_keys
    }
}

struct RenderedMarkdownCache {
    entries: HashMap<RenderedCacheKey, RenderedCacheEntry>,
    order: VecDeque<RenderedCacheKey>,
    total_bytes: usize,
    cap: usize,
    max_bytes: usize,
}

impl RenderedMarkdownCache {
    fn new(cap: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
            cap,
            max_bytes,
        }
    }

    fn get(
        &self,
        key: &RenderedCacheKey,
        source: &Arc<str>,
        from: Option<&str>,
        block_keys: &[(usize, String)],
    ) -> Option<El> {
        self.entries
            .get(key)
            .filter(|entry| entry.matches(source, from, block_keys))
            .map(|entry| entry.el.clone())
    }

    fn insert(
        &mut self,
        key: RenderedCacheKey,
        source: &Arc<str>,
        from: Option<&str>,
        block_keys: Vec<(usize, String)>,
        el: &El,
    ) {
        let bytes = source.len();
        if bytes > SEGMENTS_ENTRY_MAX_BYTES {
            return;
        }
        let entry = RenderedCacheEntry {
            source: Arc::clone(source),
            from: from.map(Arc::from),
            block_keys,
            el: el.clone(),
        };
        if let Some(old) = self.entries.insert(key, entry) {
            self.total_bytes = self.total_bytes.saturating_sub(old.source.len());
            self.total_bytes += bytes;
        } else {
            self.order.push_back(key);
            self.total_bytes += bytes;
        }
        while self.entries.len() > self.cap
            || (self.total_bytes > self.max_bytes && self.entries.len() > 1)
        {
            let Some(evict_key) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&evict_key) {
                self.total_bytes = self.total_bytes.saturating_sub(old.source.len());
            }
        }
    }
}

#[derive(Default)]
struct BreakableCache {
    entries: HashMap<(u64, usize), (Arc<str>, Arc<str>)>,
    order: VecDeque<(u64, usize)>,
    total_bytes: usize,
}

impl BreakableCache {
    fn get(&self, key: (u64, usize), raw: &str) -> Option<Arc<str>> {
        self.entries
            .get(&key)
            .filter(|(cached_raw, _)| cached_raw.as_ref() == raw)
            .map(|(_, out)| Arc::clone(out))
    }

    fn insert(&mut self, key: (u64, usize), raw: Arc<str>, out: Arc<str>) {
        let bytes = raw.len() + out.len();
        if bytes > BREAKABLE_CACHE_MAX_BYTES {
            return;
        }
        if let Some((old_raw, old_out)) = self.entries.insert(key, (raw, out)) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(old_raw.len() + old_out.len());
            self.total_bytes += bytes;
        } else {
            self.order.push_back(key);
            self.total_bytes += bytes;
        }
        while self.entries.len() > BREAKABLE_CACHE_CAP
            || (self.total_bytes > BREAKABLE_CACHE_MAX_BYTES && self.entries.len() > 1)
        {
            let Some(evict_key) = self.order.pop_front() else {
                break;
            };
            if let Some((old_raw, old_out)) = self.entries.remove(&evict_key) {
                self.total_bytes = self
                    .total_bytes
                    .saturating_sub(old_raw.len() + old_out.len());
            }
        }
    }
}

#[derive(Default)]
struct SegmentsCache {
    entries: HashMap<SegmentsCacheKey, SegmentsCacheEntry>,
    order: VecDeque<SegmentsCacheKey>,
    total_bytes: usize,
}

impl SegmentsCache {
    fn get_or_insert(&mut self, source: &str) -> Arc<[Segment]> {
        if source.len() > SEGMENTS_ENTRY_MAX_BYTES {
            return Arc::from(segments(source));
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        source.hash(&mut hasher);
        let key = (hasher.finish(), source.len());
        if let Some((cached_source, cached_segments)) = self.entries.get(&key)
            && cached_source.as_ref() == source
        {
            return Arc::clone(cached_segments);
        }
        let parsed: Arc<[Segment]> = Arc::from(segments(source));
        let owned: Arc<str> = Arc::from(source);
        if let Some((old_source, _)) = self.entries.insert(key, (owned, Arc::clone(&parsed))) {
            self.total_bytes = self.total_bytes.saturating_sub(old_source.len());
            self.total_bytes += source.len();
        } else {
            self.order.push_back(key);
            self.total_bytes += source.len();
        }
        while self.entries.len() > SEGMENTS_CACHE_CAP
            || (self.total_bytes > SEGMENTS_CACHE_MAX_BYTES && self.entries.len() > 1)
        {
            let Some(evict_key) = self.order.pop_front() else {
                break;
            };
            if let Some((old_source, _)) = self.entries.remove(&evict_key) {
                self.total_bytes = self.total_bytes.saturating_sub(old_source.len());
            }
        }
        parsed
    }
}

thread_local! {
    static SEGMENTS_CACHE: RefCell<SegmentsCache> = RefCell::new(SegmentsCache::default());
    // Dedicated 1-slot cache for in-flight streaming replies so intermediate token chunks never
    // evict settled messages from SEGMENTS_CACHE.
    static STREAMING_SEGMENTS_CACHE: RefCell<Option<(SegmentsCacheKey, SegmentsCacheEntry)>> =
        const { RefCell::new(None) };
    // Bounded cache for `breakable()` prose segments containing inline code so settled prose
    // before fenced code blocks does not re-run pulldown-cmark on every streaming token.
    static BREAKABLE_CACHE: RefCell<BreakableCache> = RefCell::new(BreakableCache::default());
    // Bounded cache of rendered `Segment::Markdown` `El` subtrees. `rune-kit`'s internal memo
    // skips caching whenever `on_link` / `on_link_secondary` handlers are attached; caching the
    // rendered `El` here lets unchanged chat messages skip `pulldown-cmark` and tree rebuilds.
    static RENDERED_MARKDOWN_CACHE: RefCell<RenderedMarkdownCache> = RefCell::new(
        RenderedMarkdownCache::new(RENDERED_CACHE_CAP, RENDERED_CACHE_MAX_BYTES),
    );
    // Multi-slot streaming rendered cache so multi-segment streaming replies (prose -> code ->
    // prose) keep settled earlier prose segments cached while isolating transient tail chunks
    // from RENDERED_MARKDOWN_CACHE.
    static STREAMING_RENDERED_CACHE: RefCell<RenderedMarkdownCache> = RefCell::new(
        RenderedMarkdownCache::new(
            STREAMING_RENDERED_CACHE_CAP,
            STREAMING_RENDERED_CACHE_MAX_BYTES,
        ),
    );
    #[cfg(test)]
    static MARKDOWN_RENDER_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn clear_cache() {
    SEGMENTS_CACHE.with(|cache| *cache.borrow_mut() = SegmentsCache::default());
    STREAMING_SEGMENTS_CACHE.with(|cache| *cache.borrow_mut() = None);
    BREAKABLE_CACHE.with(|cache| *cache.borrow_mut() = BreakableCache::default());
    RENDERED_MARKDOWN_CACHE.with(|cache| {
        *cache.borrow_mut() =
            RenderedMarkdownCache::new(RENDERED_CACHE_CAP, RENDERED_CACHE_MAX_BYTES);
    });
    STREAMING_RENDERED_CACHE.with(|cache| {
        *cache.borrow_mut() = RenderedMarkdownCache::new(
            STREAMING_RENDERED_CACHE_CAP,
            STREAMING_RENDERED_CACHE_MAX_BYTES,
        );
    });
}

#[cfg(test)]
pub(crate) fn reset_render_cache_stats_for_test() {
    clear_cache();
    MARKDOWN_RENDER_MISSES.with(|n| n.set(0));
}

#[cfg(test)]
pub(crate) fn markdown_render_misses() -> usize {
    MARKDOWN_RENDER_MISSES.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn segments_cache_contains(source: &str) -> bool {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    let key = (hasher.finish(), source.len());
    SEGMENTS_CACHE.with(|cache| {
        cache
            .borrow()
            .entries
            .get(&key)
            .is_some_and(|(cached, _)| cached.as_ref() == source)
    })
}

fn cached_segments(source: &str) -> Arc<[Segment]> {
    SEGMENTS_CACHE.with(|cache| cache.borrow_mut().get_or_insert(source))
}

fn cached_segments_for(source: &str, streaming: bool) -> Arc<[Segment]> {
    if !streaming {
        return cached_segments(source);
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    let key = (hasher.finish(), source.len());
    STREAMING_SEGMENTS_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some((cached_key, (cached_source, cached_segments))) = slot.as_ref()
            && *cached_key == key
            && cached_source.as_ref() == source
        {
            return Arc::clone(cached_segments);
        }
        let parsed: Arc<[Segment]> = Arc::from(segments(source));
        if source.len() <= SEGMENTS_ENTRY_MAX_BYTES {
            *slot = Some((key, (Arc::from(source), Arc::clone(&parsed))));
        }
        parsed
    })
}

/// A line without its line break, and the same without up to its leading spaces, and how many.
fn spaced(line: &str) -> (&str, usize) {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let start = trimmed.trim_start_matches(' ');
    (start, trimmed.len() - start.len())
}

/// The fence this line opens a code block with: its character and how many.
pub(super) fn fence_opens(line: &str) -> Option<(char, usize)> {
    let (start, indent) = spaced(line);
    let marker = start.chars().next()?;
    let count = start.chars().take_while(|c| *c == marker).count();
    (indent <= 3
        && matches!(marker, '`' | '~')
        && count >= 3
        && !(marker == '`' && start[count..].contains('`')))
    .then_some((marker, count))
}

/// Whether this line closes the code block `fence` opened.
pub(super) fn fence_closes(line: &str, (marker, count): (char, usize)) -> bool {
    let (start, indent) = spaced(line);
    let closing = start.chars().take_while(|c| *c == marker).count();
    indent <= 3 && closing >= count && start[closing..].trim().is_empty()
}

/// Rune glues inline code to its padding with no-break spaces, so 「、`a`、`b`」 written
/// without spaces is one unbreakable word that runs out of the bubble. A zero-width space on each
/// side of a code span lets the line break there; lines fill greedily, so the break after it is
/// taken only when what follows (「、」) would not fit. An opening bracket keeps its code, and
/// an emphasis mark beside it gets nothing, so `_…_` around CJK words still closes where it did.
fn breakable(source: String) -> String {
    if !source.contains('`') {
        return source;
    }
    use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // A reference link's label must stay as written to match its definition.
    let mut labels: Vec<bool> = Vec::new();
    let cuts: Vec<usize> = Parser::new_ext(&source, options)
        .into_offset_iter()
        .filter(|(event, _)| match event {
            Event::Start(Tag::Link { link_type, .. } | Tag::Image { link_type, .. }) => {
                labels.push(!matches!(
                    link_type,
                    LinkType::Inline | LinkType::Autolink | LinkType::Email
                ));
                false
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                labels.pop();
                false
            }
            Event::Code(_) => !labels.contains(&true),
            _ => false,
        })
        .flat_map(|(_, range)| {
            let before = source[..range.start].chars().next_back().is_some_and(|c| {
                !c.is_whitespace() && c != '\u{200b}' && !"*_~([{（【「『“‘《〈<".contains(c)
            });
            let after = source[range.end..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && c != '\u{200b}' && !"*_~".contains(c));
            [before.then_some(range.start), after.then_some(range.end)]
        })
        .flatten()
        .collect();
    if cuts.is_empty() {
        return source;
    }
    let mut out = String::with_capacity(source.len() + cuts.len() * 3);
    let mut from = 0;
    for at in cuts {
        out.push_str(&source[from..at]);
        out.push('\u{200b}');
        from = at;
    }
    out.push_str(&source[from..]);
    out
}

fn breakable_cached(source: String) -> Arc<str> {
    if !source.contains('`') {
        return Arc::from(source);
    }
    let key = (hash_str(&source), source.len());
    if let Some(hit) = BREAKABLE_CACHE.with(|cache| cache.borrow().get(key, &source)) {
        return hit;
    }
    let raw: Arc<str> = Arc::from(source.as_str());
    let out: Arc<str> = Arc::from(breakable(source));
    BREAKABLE_CACHE.with(|cache| cache.borrow_mut().insert(key, raw, Arc::clone(&out)));
    out
}

fn segments(source: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut prose = String::new();
    let mut fence: Option<(char, usize, String, String)> = None;
    for line in source.split_inclusive('\n') {
        if let Some((marker, count, _, code)) = &mut fence {
            if fence_closes(line, (*marker, *count)) {
                let (_, _, language, source) = fence.take().unwrap();
                let code = source.strip_suffix('\n').unwrap_or(&source);
                out.push(Segment::Code(
                    CodeBlock::new(out.len().to_string(), code).language(language),
                ));
            } else {
                code.push_str(line);
            }
        } else if let Some((marker, count)) = fence_opens(line) {
            if !prose.trim().is_empty() {
                let text = breakable_cached(std::mem::take(&mut prose));
                let hash = hash_str(&text);
                out.push(Segment::Markdown { text, hash });
            } else {
                prose.clear();
            }
            fence = Some((
                marker,
                count,
                spaced(line).0[count..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_owned(),
                String::new(),
            ));
        } else {
            prose.push_str(line);
        }
    }
    if let Some((_, _, language, source)) = fence {
        out.push(Segment::Code(
            CodeBlock::new(out.len().to_string(), source).language(language),
        ));
    }
    if !prose.trim().is_empty() {
        let text = breakable_cached(prose);
        let hash = hash_str(&text);
        out.push(Segment::Markdown { text, hash });
    }
    out
}

/// The owner's own words: a line they broke stays broken (Markdown alone would join the two).
pub(super) fn said(s: &State, source: &str, k: &Kit) -> El {
    draw(s, source, false, 14.0, k, Prose::Typed)
}

pub(super) fn render(s: &State, source: &str, streaming: bool, size: f32, k: &Kit) -> El {
    draw(s, source, streaming, size, k, Prose::Plain)
}

/// A Bot's reply: its links to files are to files in its folder, a group's member's own.
pub(super) fn reply(
    s: &State,
    source: &str,
    streaming: bool,
    k: &Kit,
    from: Option<&str>,
    cat_actions: bool,
    message_key: Option<&str>,
) -> El {
    draw(
        s,
        source,
        streaming,
        15.0,
        k,
        Prose::Reply {
            from,
            cat_actions,
            message_key,
        },
    )
}

/// Safe Markdown for a host whose state is not [`State`] (such as the selection popup window):
/// link clicks and code-block copies go through `S` and `Tx` without registering `&mut State`
/// handlers.
pub(super) fn render_in<S: 'static>(
    source: &str,
    streaming: bool,
    size: f32,
    k: &Kit,
    strip_cat_actions: bool,
    on_link: impl Fn(&mut S, String, &mut rune::Tx) + 'static,
    on_copy: impl Fn(&mut S, String, &mut rune::Tx) + 'static,
) -> El {
    let style = style(size, k, false);
    let on_link = std::rc::Rc::new(on_link);
    let on_copy = std::rc::Rc::new(on_copy);
    let mut body = col().min_w(0.0).gap(size * 0.7);
    let parsed = cached_segments_for(source, streaming);
    for segment in parsed.iter() {
        if strip_cat_actions
            && let Segment::Code(code) = segment
            && code.language == super::cat_actions::FENCE
        {
            continue;
        }
        body = body.child(match segment {
            Segment::Markdown { text: source, .. } => {
                let on_link = on_link.clone();
                Markdown::new(source.as_ref())
                    .streaming(streaming)
                    .selectable(true)
                    .on_link_tx(move |s: &mut S, url, tx| on_link(s, url.to_owned(), tx))
                    .render(&style)
            }
            Segment::Code(code) => {
                let on_copy = on_copy.clone();
                code.clone()
                    .sunken()
                    .build_in(k, move |s: &mut S, code, tx| {
                        on_copy(s, code.to_owned(), tx)
                    })
            }
        });
    }
    body
}

/// A page's h1, h2 and h3 scale: clear visual hierarchy for reading and scanning. Deeper
/// headings take h3's.
pub(crate) const PAGE_HEADINGS: [(f32, f32, f32); 3] = [
    (24.0, 32.0, 700.0),
    (18.0, 26.0, 650.0),
    (15.5, 22.0, 600.0),
];

/// The h1, h2 and h3 of words set at 12 to 14, as [`PAGE_HEADINGS`] are a page's.
pub(crate) const CHAT_HEADINGS: [(f32, f32, f32); 3] = [
    (20.0, 27.0, 600.0),
    (15.0, 20.25, 600.0),
    (14.0, 18.9, 600.0),
];

/// A Bot reply's h1, h2 and h3: its body is 15, so even h3 stands a step above it, where
/// [`CHAT_HEADINGS`] would set h2 at the body's size and h3 under it.
const REPLY_HEADINGS: [(f32, f32, f32); 3] = [
    (20.0, 28.0, 650.0),
    (17.5, 25.0, 650.0),
    (15.5, 22.0, 600.0),
];

/// A block of a space page, set as quiet.md's Craft theme sets it (space::page::spacing).
pub(crate) fn document(s: &State, source: &str, k: &Kit) -> El {
    draw(s, source, false, 15.0, k, Prose::Plain)
}

fn style(size: f32, k: &Kit, reply: bool) -> rune_kit::markdown::MarkdownStyle {
    let doc = size >= 15.0 && !reply;
    let clay = crate::theme::is_clay(k);
    let well = if clay {
        crate::theme::well_fill(k)
    } else if doc {
        k.c.text_base.alpha(0.08)
    } else {
        k.c.text_base.alpha(0.05)
    };
    let mono = super::code_block::mono(k);
    let ((h1, l1, w1), (h2, l2, w2), (h3, l3, w3), lh) = if doc {
        let [h1, h2, h3] = PAGE_HEADINGS;
        (h1, h2, h3, 25.0 / 15.0)
    } else {
        let [h1, h2, h3] = if reply { REPLY_HEADINGS } else { CHAT_HEADINGS };
        (h1, h2, h3, if reply { 1.7 } else { 1.6 })
    };
    let heading = |size: f32, height: f32, weight: f32| font(k, size, weight).lh(line(k, height));
    rune_kit::markdown::MarkdownStyle::from_kit(k)
        .body_font(font(k, size, 400.0).lh(line(k, size * lh)))
        .heading_font(1, heading(h1, l1, w1))
        .heading_font(2, heading(h2, l2, w2))
        .heading_font(3, heading(h3, l3, w3))
        // Document bullets stay muted so prose leads; chat keeps the bubble's ink.
        .muted(if doc { k.c.text_muted } else { k.c.text_base })
        .link(k.c.text_accent)
        // The underline is the accent at 38%.
        .link_underline(if doc {
            // quiet.md: links are their colour alone.
            rune::Color::TRANSPARENT
        } else {
            k.c.text_accent.alpha(0.38)
        })
        // DataTable text tables: one raised slab, a well-filled caption header in ink-3 at
        // 500, separator rules between rows and columns, 10pt cells.
        .table_frame(crate::theme::face_fill(k), crate::theme::separator(k), 0.0)
        .table_header_fill(crate::theme::well_fill(k))
        .table_header_text(k.c.text_faint)
        .table_header_weight(500.0)
        .table_rules(crate::theme::separator(k))
        .table_column_rules(Some(crate::theme::separator(k)))
        .table_cell_padding(10.0, 6.0)
        .inline_code_bg(well)
        .inline_code_font(
            if doc { 0.88 } else { 0.9 },
            if doc { 500.0 } else { 400.0 },
        )
        .inline_code_pad(if doc { 6.0 } else { 5.0 })
        .quote_rule(if doc {
            k.c.text_base.alpha(0.82)
        } else {
            k.c.border_base
        })
        .list(
            if doc { 24.0 } else { size * 1.4 },
            if doc {
                6.0
            } else if reply {
                3.0
            } else {
                0.0
            },
        )
        .syntax_highlight(false)
        .code_block_padding(10.0, 8.0)
        .code_block_font(mono)
}

enum Prose<'a> {
    Plain,
    Typed,
    Reply {
        from: Option<&'a str>,
        cat_actions: bool,
        message_key: Option<&'a str>,
    },
}

/// Offsets for Rune block keys are local to each prose segment. Fenced code has its own segment.
fn reply_headings(segments: &[Segment]) -> Vec<(usize, usize, &str)> {
    let mut items = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        let Segment::Markdown { text: source, .. } = segment else {
            continue;
        };
        let mut offset = 0;
        for line in source.split_inclusive('\n') {
            let (start, indent) = spaced(line);
            if indent <= 3
                && let Some(title) = start
                    .strip_prefix("# ")
                    .or_else(|| start.strip_prefix("## "))
                    .or_else(|| start.strip_prefix("### "))
                && !title.trim().is_empty()
            {
                items.push((index, offset, title.trim()));
            }
            offset += line.len();
        }
    }
    items
}

fn draw(s: &State, source: &str, streaming: bool, size: f32, k: &Kit, prose: Prose<'_>) -> El {
    let (reply, from, cat_actions, message_key) = match prose {
        Prose::Reply {
            from,
            cat_actions,
            message_key,
        } => (true, from, cat_actions, message_key),
        Prose::Plain | Prose::Typed => (false, None, false, None),
    };
    let style = style(size, k, reply);
    let style_hash = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        style.hash(&mut hasher);
        hasher.finish()
    };
    let from_hash = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        from.hash(&mut hasher);
        hasher.finish()
    };
    let typed = matches!(prose, Prose::Typed);
    let reveal = streaming && reply && !s.motion.reduced_motion();
    let mut body = col().min_w(0.0).gap(if reply { 12.0 } else { size * 0.7 });
    let parsed = cached_segments_for(source, streaming);
    let mut marks = HashMap::<usize, Vec<(usize, String)>>::new();
    if !streaming
        && source.len() >= 1200
        && let Some(id) = message_key
        && source.contains('#')
    {
        let sections = reply_headings(&parsed);
        if sections.len() >= 2 {
            let key = format!("outline-{}-{id}", s.draft_key());
            let open = s.edits.contains_key(&key);
            let mut outline = col().w_full().child(
                super::quiet_disclosure(k, key.clone(), tr("目录"), open)
                    .self_start()
                    .on_press(move |s: &mut State| {
                        if s.edits.remove(&key).is_none() {
                            s.edits.insert(key.clone(), rune::TextEdit::default());
                        }
                    }),
            );
            for (i, (segment, offset, title)) in sections.into_iter().enumerate() {
                let target = format!("section-{id}-{i}");
                marks
                    .entry(segment)
                    .or_default()
                    .push((offset, target.clone()));
                if open {
                    outline = outline.child(
                        super::list_row::pressable(k, false)
                            .key(format!("jump-{target}"))
                            .label(title)
                            .min_h(28.0)
                            .child(
                                text(title)
                                    .font(font(k, 13.0, 500.0))
                                    .color(k.c.text_accent)
                                    .max_lines(1)
                                    .min_w(0.0),
                            )
                            .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                                tx.scroll_key_to(target.clone(), 8.0)
                            }),
                    );
                }
            }
            body = body.child(outline);
        }
    }
    let mut rendered_cat_actions = false;
    for (index, segment) in parsed.iter().enumerate() {
        // Whitelisted Cat guide pills: enabled only for Cat replies, never raw JSON on invalid or
        // streaming blocks, and capped at one rendered strip per reply.
        if cat_actions
            && let Segment::Code(code) = segment
            && code.language == super::cat_actions::FENCE
        {
            if !rendered_cat_actions
                && let Some(pills) = super::cat_actions::render(s, k, index, code.source())
            {
                body = body.child(pills);
                rendered_cat_actions = true;
            }
            continue;
        }
        body = body.child(match segment {
            Segment::Markdown {
                text: source,
                hash: source_hash,
            } => {
                let block_keys = marks.remove(&index).unwrap_or_default();
                let block_keys_hash = if block_keys.is_empty() {
                    0
                } else {
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    block_keys.hash(&mut hasher);
                    hasher.finish()
                };
                let cache_key = RenderedCacheKey {
                    source_hash: *source_hash,
                    source_len: source.len(),
                    style_hash,
                    typed,
                    reveal,
                    from_hash,
                    block_keys_hash,
                };
                let cached = if streaming {
                    STREAMING_RENDERED_CACHE
                        .with(|cache| cache.borrow().get(&cache_key, source, from, &block_keys))
                } else {
                    RENDERED_MARKDOWN_CACHE
                        .with(|cache| cache.borrow().get(&cache_key, source, from, &block_keys))
                };
                if let Some(el) = cached {
                    el
                } else {
                    #[cfg(test)]
                    MARKDOWN_RENDER_MISSES.with(|n| n.set(n.get() + 1));
                    let hard_breaks;
                    let md_src = if typed && source.contains('\n') {
                        // Two spaces before a line's end are Markdown's hard break.
                        hard_breaks = source.replace('\n', "  \n");
                        hard_breaks.as_str()
                    } else {
                        source.as_ref()
                    };
                    // Paint the incoming suffix in graphemes, including unspaced CJK and
                    // joined emoji. Layout and selection always see the entire message.
                    let md = Markdown::borrowed().streaming(streaming);
                    let md = if reveal {
                        md.reveal_graphemes(0.11)
                    } else {
                        md.streaming_motion(false)
                    };
                    let built = md
                        .block_keys(block_keys.clone())
                        .selectable(true)
                        .on_link({
                            let from = from.map(str::to_owned);
                            move |s: &mut State, url: &str| {
                                super::open_link_from(s, url, from.as_deref())
                            }
                        })
                        .on_link_secondary({
                            let from = from.map(str::to_owned);
                            move |s: &mut State, url: &str, at, _| {
                                let target =
                                    super::context_menu::Target::Link(url.to_owned(), from.clone());
                                super::context_menu::open(s, target, at)
                            }
                        })
                        .render_str(&style, md_src);
                    if streaming {
                        STREAMING_RENDERED_CACHE.with(|cache| {
                            cache
                                .borrow_mut()
                                .insert(cache_key, source, from, block_keys, &built);
                        });
                    } else {
                        RENDERED_MARKDOWN_CACHE.with(|cache| {
                            cache
                                .borrow_mut()
                                .insert(cache_key, source, from, block_keys, &built);
                        });
                    }
                    built
                }
            }
            // A Bot's chart or figures, drawn with the widget parts; JSON that is not a card yet
            // waits while it streams and shows as code once it is done.
            Segment::Code(code) if reply && code.language == super::widget::REPLY_CARD => {
                if let Some(card) = super::widget::reply_card(s, k, code.source()) {
                    card
                } else if streaming || !s.developer {
                    el()
                } else {
                    code.markdown(s, k)
                }
            }
            Segment::Code(code) => code.markdown(s, k),
        });
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fences_keep_language_and_literal_code_without_parsing_markup() {
        assert_eq!(
            segments("正文\n\n```html\n<script>literal</script>\n```\n后文"),
            vec![
                Segment::markdown("正文\n\n".into()),
                Segment::Code(CodeBlock::new("1", "<script>literal</script>").language("html")),
                Segment::markdown("后文".into())
            ]
        );
    }
    #[test]
    fn inline_code_beside_a_character_gets_a_place_to_break() {
        assert_eq!(
            breakable("范围：`a.rs`、`b.rs`（`c`） `d` ``e`` x\n`f`".into()),
            "范围：\u{200b}`a.rs`\u{200b}、\u{200b}`b.rs`\u{200b}（`c`\u{200b}） `d` ``e`` x\n`f`"
        );
        assert_eq!(breakable("没有代码".into()), "没有代码");
        let marked = "_重要_`a`_注_ **粗**`b`**粗**";
        assert_eq!(breakable(marked.into()), marked);
        // Reference labels stay as written; an inline link's text may break.
        let reference =
            "看[`foo`][]和[说明`x`]\n\n[`foo`]: https://a.example\n[说明`x`]: https://b.example";
        assert_eq!(breakable(reference.into()), reference);
        assert_eq!(
            breakable("看[`foo`](https://a.example)".into()),
            "看[`foo`\u{200b}](https://a.example)"
        );
    }
    #[test]
    fn a_shorter_or_indented_fence_cannot_close_the_code() {
        assert_eq!(
            segments("````rust\n```\n    ````\n"),
            vec![Segment::Code(
                CodeBlock::new("0", "```\n    ````\n").language("rust")
            )]
        );
    }

    #[test]
    fn segments_cache_reuses_arc_and_bounds_entries() {
        let mut cache = SegmentsCache::default();
        let first = cache.get_or_insert("hello `world`");
        let second = cache.get_or_insert("hello `world`");
        assert!(Arc::ptr_eq(&first, &second));
        for i in 0..(SEGMENTS_CACHE_CAP + 16) {
            let _ = cache.get_or_insert(&format!("entry-{i}"));
        }
        assert!(cache.entries.len() <= SEGMENTS_CACHE_CAP);

        // Byte cap (2 MiB) evicts oldest entries, and entries > 1 MiB bypass caching.
        let mut byte_cache = SegmentsCache::default();
        for i in 0..8 {
            let chunk = format!("{i:04}-{}", "x".repeat(512 * 1024));
            let _ = byte_cache.get_or_insert(&chunk);
            assert!(byte_cache.total_bytes <= SEGMENTS_CACHE_MAX_BYTES);
            assert!(byte_cache.entries.len() <= SEGMENTS_CACHE_CAP);
        }
        assert!(byte_cache.entries.len() <= 4);

        let oversized = "y".repeat(SEGMENTS_ENTRY_MAX_BYTES + 1);
        let a = byte_cache.get_or_insert(&oversized);
        let b = byte_cache.get_or_insert(&oversized);
        assert!(!Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn reply_headings_stand_above_the_reply_body() {
        use rune::{Env, Runtime};

        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let md = "## 先说结论\n\n正文\n\n### 照着做";
                reply(s, md, false, &crate::theme::kit(false), None, false, None)
            },
            (560.0, 240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let size = |words: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some(words))
                .and_then(|e| e.text_style)
                .map(|style| style.size)
                .unwrap_or_else(|| panic!("no text {words:?}"))
        };
        let body = size("正文");
        assert!(size("先说结论") > body && size("照着做") > body);
    }

    #[test]
    fn cat_actions_fence_renders_guide_pills_and_never_raw_json() {
        use rune::{Env, Runtime};
        use serde_json::json;

        const VALID_MD: &str = "试试这样：\n\n```genmubot-cat-actions\n[{\"type\":\"open\",\"target\":\"models\",\"label\":\"打开模型设置\"},{\"type\":\"try_main\",\"label\":\"让主 Bot 试试\",\"prompt\":\"做个天气挂件\"}]\n```";
        let s = State {
            ready: true,
            bots: vec![json!({"id": "main-1", "name": "主助手", "main": true})],
            ..State::default()
        };
        let mut rt = Runtime::new(
            s,
            |s, _| {
                reply(
                    s,
                    VALID_MD,
                    false,
                    &crate::theme::kit(false),
                    None,
                    true,
                    None,
                )
            },
            (560.0, 200.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("cat-actions-1").is_some());
        assert!(rt.find("cat-action-1-0").is_some());
        assert!(rt.find("cat-action-1-1").is_some());

        // Malformed cat-actions block never leaks raw JSON into a Cat reply.
        const INVALID_MD: &str = "说明文字\n\n```genmubot-cat-actions\n{not valid json\n```";
        let mut bad_rt = Runtime::new(
            State::default(),
            |s, _| {
                reply(
                    s,
                    INVALID_MD,
                    false,
                    &crate::theme::kit(false),
                    None,
                    true,
                    None,
                )
            },
            (560.0, 200.0),
            Env::new(false, 1.0),
        );
        bad_rt.frame(0.0);
        assert!(bad_rt.find("cat-actions-1").is_none());
        assert!(
            !bad_rt
                .elements()
                .iter()
                .filter_map(|e| e.text.as_deref())
                .any(|t| t.contains("not valid json"))
        );

        // Non-Cat replies must render `genmubot-cat-actions` as a normal code block, never pills.
        let non_cat = State {
            ready: true,
            bots: vec![json!({"id": "main-1", "name": "主助手", "main": true})],
            ..State::default()
        };
        let mut non_cat_rt = Runtime::new(
            non_cat,
            |s, _| {
                reply(
                    s,
                    VALID_MD,
                    false,
                    &crate::theme::kit(false),
                    None,
                    false,
                    None,
                )
            },
            (560.0, 200.0),
            Env::new(false, 1.0),
        );
        non_cat_rt.frame(0.0);
        assert!(non_cat_rt.find("cat-actions-1").is_none());
        assert!(non_cat_rt.find("cat-action-1-0").is_none());
        assert!(
            non_cat_rt.find("code-copy-1").is_some(),
            "non-Cat reply should render genmubot-cat-actions as a regular code block"
        );

        // render_in preserves the code block for non-Cat output and strips it only for Cat output.
        let mut popup_non_cat = Runtime::new(
            (),
            |_, _| {
                render_in::<()>(
                    VALID_MD,
                    false,
                    13.0,
                    &crate::theme::kit(false),
                    false,
                    |_, _, _| {},
                    |_, _, _| {},
                )
            },
            (560.0, 200.0),
            Env::new(false, 1.0),
        );
        popup_non_cat.frame(0.0);
        assert!(popup_non_cat.find("code-copy-1").is_some());

        let mut popup_cat = Runtime::new(
            (),
            |_, _| {
                render_in::<()>(
                    VALID_MD,
                    false,
                    13.0,
                    &crate::theme::kit(false),
                    true,
                    |_, _, _| {},
                    |_, _, _| {},
                )
            },
            (560.0, 200.0),
            Env::new(false, 1.0),
        );
        popup_cat.frame(0.0);
        assert!(popup_cat.find("code-copy-1").is_none());

        // Multiple cat-actions blocks in one Cat reply render at most one action strip.
        const TWO_BLOCKS_MD: &str = "第一段\n\n```genmubot-cat-actions\n[{\"type\":\"open\",\"target\":\"general\",\"label\":\"通用设置\"}]\n```\n\n第二段\n\n```genmubot-cat-actions\n[{\"type\":\"open\",\"target\":\"models\",\"label\":\"模型设置\"}]\n```";
        let mut multi_rt = Runtime::new(
            State::default(),
            |s, _| {
                reply(
                    s,
                    TWO_BLOCKS_MD,
                    false,
                    &crate::theme::kit(false),
                    None,
                    true,
                    None,
                )
            },
            (560.0, 240.0),
            Env::new(false, 1.0),
        );
        multi_rt.frame(0.0);
        assert!(multi_rt.find("cat-actions-1").is_some());
        assert!(multi_rt.find("cat-action-1-0").is_some());
        assert!(multi_rt.find("cat-actions-3").is_none());
        assert!(multi_rt.find("cat-action-3-0").is_none());
    }

    #[test]
    fn markdown_code_block_wires_wrap_and_collapse_state() {
        use rune::{Env, Runtime};

        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let long_code = (1..=24)
                    .map(|i| format!("println!(\"line {i}\");"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let md = format!("示例：\n\n```rust\n{long_code}\n```");
                reply(s, &md, false, &crate::theme::kit(false), None, false, None)
            },
            (560.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(!rt.state.code_wrap);
        assert!(rt.state.collapsed_code.is_empty());
        // Non-developer mode starts long code blocks collapsed by default.
        assert!(rt.find("code-expand-1").is_some());

        let (wx, wy) = rt.find("code-wrap-1").expect("wrap button");
        rt.pointer_down(wx, wy);
        rt.pointer_up(wx, wy);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.code_wrap);

        // Expanding flips `collapsed_code` and shows the fold button.
        let (ex, ey) = rt.find("code-expand-1").expect("expand footer");
        rt.pointer_down(ex, ey);
        rt.pointer_up(ex, ey);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.collapsed_code.len(), 1);
        assert!(rt.find("code-expand-1").is_none());

        let (fx, fy) = rt.find("code-fold-1").expect("fold button");
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.collapsed_code.is_empty());
        assert!(rt.find("code-expand-1").is_some());

        // Developer mode keeps long code blocks expanded by default.
        rt.update(|s, _| s.developer = true);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("code-fold-1").is_some());
        assert!(rt.find("code-expand-1").is_none());
    }

    #[test]
    fn streaming_multi_segment_reply_caches_settled_prefix_prose() {
        reset_render_cache_stats_for_test();
        let state = State::default();
        let kit = crate::theme::kit(false);
        let prefix = "第一段包含 `inline_code()` 的说明文字。\n\n```rust\nfn demo() {}\n```\n\n";
        let mut tail = String::from("第二段开始流式输出");
        // Chunk 1: both prose segment 0 and prose segment 1 miss once (2 misses).
        let md1 = format!("{prefix}{tail}");
        let _ = reply(&state, &md1, true, &kit, None, false, None);
        let after_first = markdown_render_misses();
        assert_eq!(after_first, 2);

        // Chunks 2..=6: only the growing tail segment should miss (1 miss per chunk);
        // the settled first prose segment must stay cached in STREAMING_RENDERED_CACHE.
        for i in 0..5 {
            tail.push_str(&format!(" 追加内容{i}"));
            let md = format!("{prefix}{tail}");
            let _ = reply(&state, &md, true, &kit, None, false, None);
        }
        assert_eq!(markdown_render_misses(), after_first + 5);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

        /// `breakable()` is lossless after stripping `\u{200b}`, is strictly idempotent
        /// (`breakable(breakable(s)) == breakable(s)`), and never corrupts reference link labels.
        #[test]
        fn markdown_breakable_is_lossless_idempotent_and_preserves_ref_links(
            prefix in "[a-zA-Z0-9中文 (\\[（]{0,12}",
            code in "[a-zA-Z0-9_./:-]{1,20}",
            suffix in "[a-zA-Z0-9中文 )\\]）.,!?]{0,12}",
            as_ref_link in proptest::prelude::any::<bool>(),
        ) {
            let src = if as_ref_link {
                format!("{prefix}[`{code}`][ref]{suffix}\n\n[ref]: https://example.com")
            } else {
                format!("{prefix}`{code}`{suffix}")
            };
            let once = breakable(src.clone());
            proptest::prop_assert_eq!(once.replace('\u{200b}', ""), src);
            let twice = breakable(once.clone());
            proptest::prop_assert_eq!(twice, once.clone(), "breakable() must be idempotent");
            if as_ref_link {
                proptest::prop_assert!(
                    !once.contains(&format!("[`\u{200b}{code}`]"))
                        && !once.contains(&format!("[`{code}`\u{200b}]")),
                    "ref link label must not gain zero-width breaks: {once:?}"
                );
            }
        }
    }
}
