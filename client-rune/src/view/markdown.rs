//! Safe native Markdown with a fenced-code header and clipboard action.
use super::code_block::CodeBlock;
use super::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

#[derive(Debug, PartialEq)]
enum Segment {
    Markdown {
        text: Arc<str>,
        hash: u64,
        has_table: bool,
        /// Words quoted from elsewhere, which stand on a ground of their own.
        quote: bool,
    },
    Code(CodeBlock),
}

#[derive(Clone)]
struct ProsePart {
    text: Arc<str>,
    hash: u64,
    has_table: bool,
    quote: bool,
}

#[cfg(test)]
impl Segment {
    fn markdown(source: String) -> Self {
        let text: Arc<str> = Arc::from(source);
        let hash = hash_str(&text);
        Self::Markdown {
            text,
            hash,
            has_table: false,
            quote: false,
        }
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
const PROSE_CACHE_CAP: usize = 128;
const PROSE_CACHE_MAX_BYTES: usize = 512 * 1024;

type SegmentsCacheKey = (u64, usize);
type SegmentsCacheEntry = (Arc<str>, Arc<[Segment]>);

/// Formulas are set off the UI thread. This counts the times some finished, so that words drawn
/// while theirs was still on its way are built again.
static FORMULAS_SET: AtomicU64 = AtomicU64::new(0);
static FORMULAS: LazyLock<rune_kit::math::Client> = LazyLock::new(Default::default);

pub(crate) fn wake_for_formulas(wake: rune::Waker) {
    FORMULAS.set_waker(wake);
}

pub(crate) fn poll_formulas() -> bool {
    let changed = FORMULAS.changed();
    if changed {
        FORMULAS_SET.fetch_add(1, Ordering::Relaxed);
    }
    changed
}

/// Lets go of every picture and of the typesetter; the next formula starts it again.
pub(crate) fn release_formulas() {
    FORMULAS.rest();
    FORMULAS.hold();
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RenderedCacheKey {
    source_hash: u64,
    source_len: usize,
    style_hash: u64,
    typed: bool,
    reveal: bool,
    from_hash: u64,
    block_keys_hash: u64,
    room: u32,
    formulas: u64,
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

struct RenderedMarkdownCache(super::BoundedCache<RenderedCacheKey, RenderedCacheEntry>);

impl RenderedMarkdownCache {
    fn new(cap: usize, max_bytes: usize) -> Self {
        Self(super::BoundedCache::new(cap, max_bytes))
    }

    fn get(
        &self,
        key: &RenderedCacheKey,
        source: &Arc<str>,
        from: Option<&str>,
        block_keys: &[(usize, String)],
    ) -> Option<El> {
        self.0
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
        if source.len() > SEGMENTS_ENTRY_MAX_BYTES {
            return;
        }
        let entry = RenderedCacheEntry {
            source: Arc::clone(source),
            from: from.map(Arc::from),
            block_keys,
            el: el.clone(),
        };
        self.0.insert(key, entry, source.len());
    }
}

struct SegmentsCache(super::BoundedCache<SegmentsCacheKey, SegmentsCacheEntry>);

impl Default for SegmentsCache {
    fn default() -> Self {
        Self(super::BoundedCache::new(
            SEGMENTS_CACHE_CAP,
            SEGMENTS_CACHE_MAX_BYTES,
        ))
    }
}

impl SegmentsCache {
    fn get_or_insert(&mut self, source: &str) -> Arc<[Segment]> {
        if source.len() > SEGMENTS_ENTRY_MAX_BYTES {
            return Arc::from(segments(source));
        }
        self.0
            .get_or_insert_str(source, |_| 0, |_| Arc::from(segments(source)))
    }
}

thread_local! {
    static SEGMENTS_CACHE: RefCell<SegmentsCache> = RefCell::new(SegmentsCache::default());
    // Dedicated 1-slot cache for in-flight streaming replies so intermediate token chunks never
    // evict settled messages from SEGMENTS_CACHE.
    static STREAMING_SEGMENTS_CACHE: RefCell<Option<(SegmentsCacheKey, SegmentsCacheEntry)>> =
        const { RefCell::new(None) };
    // Bounded cache for preprocessed prose chunks containing math, tables, or inline code so
    // settled prose before fenced code blocks skips pulldown-cmark on every streaming token.
    static PROSE_CACHE: RefCell<super::StrCache<Arc<[ProsePart]>>> = RefCell::new(
        super::BoundedCache::new(PROSE_CACHE_CAP, PROSE_CACHE_MAX_BYTES),
    );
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
    SEGMENTS_CACHE.with(|cache| cache.borrow_mut().0.clear());
    STREAMING_SEGMENTS_CACHE.with(|cache| *cache.borrow_mut() = None);
    PROSE_CACHE.with(|cache| cache.borrow_mut().clear());
    RENDERED_MARKDOWN_CACHE.with(|cache| cache.borrow_mut().0.clear());
    STREAMING_RENDERED_CACHE.with(|cache| cache.borrow_mut().0.clear());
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
    let key = super::str_cache_key(source);
    SEGMENTS_CACHE.with(|cache| {
        cache
            .borrow()
            .0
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
    let key = super::str_cache_key(source);
    STREAMING_SEGMENTS_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some((cached_key, (cached_source, cached_segments))) = slot.as_ref()
            && *cached_key == key
            && cached_source.as_ref() == source
        {
            return Arc::clone(cached_segments);
        }
        let parsed: Arc<[Segment]> = Arc::from(segments(before_open_formula(source)));
        if source.len() <= SEGMENTS_ENTRY_MAX_BYTES {
            *slot = Some((key, (Arc::from(source), Arc::clone(&parsed))));
        }
        parsed
    })
}

pub(super) use genmubot_widget::reply::{fence_closes, fence_opens, spaced};

fn push_code_cuts(cuts: &mut Vec<usize>, source: &str, range: std::ops::Range<usize>) {
    let before = source[..range.start].chars().next_back().is_some_and(|c| {
        !c.is_whitespace() && c != '\u{200b}' && !"*_~([{（【「『“‘《〈<".contains(c)
    });
    let after = source[range.end..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace() && c != '\u{200b}' && !"*_~".contains(c));
    if before {
        cuts.push(range.start);
    }
    if after {
        cuts.push(range.end);
    }
}

fn insert_zwsp(source: &str, cuts: &[usize], base: usize) -> String {
    if cuts.is_empty() {
        return source.to_owned();
    }
    let mut out = String::with_capacity(source.len() + cuts.len() * 3);
    let mut from = 0;
    for &raw_at in cuts {
        let at = raw_at - base;
        out.push_str(&source[from..at]);
        out.push('\u{200b}');
        from = at;
    }
    out.push_str(&source[from..]);
    out
}

/// Test wrapper verifying inline-code zero-width break insertion through the production prose pass.
#[cfg(test)]
fn breakable(source: String) -> String {
    if !source.contains('`') || source.trim().is_empty() {
        return source;
    }
    parse_prose_parts(source)
        .into_iter()
        .map(|part| part.text.to_string())
        .collect()
}

/// A display formula standing on lines of its own at the start of `source`, `$$…$$` or `\[…\]`:
/// its TeX, and where it ends. An unclosed one, or one with an empty line in it, stays prose.
fn display_math(source: &str) -> Option<(&str, usize)> {
    let (indent, rest) = (source.len() - source.trim_start_matches(' ').len(), source);
    let rest = &rest[indent..];
    let close = match rest.get(..2)? {
        "$$" => "$$",
        "\\[" => "\\]",
        _ => return None,
    };
    let tex = &rest[2..][..rest[2..].find(close)?];
    let end = indent + tex.len() + 4;
    let line = source[end..].split_inclusive('\n').next().unwrap_or("");
    let alone = indent < 4 && line.trim().is_empty();
    let whole = !tex.trim().is_empty() && !tex.trim().lines().any(|line| line.trim().is_empty());
    (alone && whole).then(|| (tex.trim(), end + line.len()))
}

/// What of a reply still arriving stands before a formula that is not closed yet: half of one
/// cannot be set, and its source is not what the reply says.
fn before_open_formula(source: &str) -> &str {
    let (mut at, mut skip, mut fence, mut formula_at) = (0, 0, None, None);
    for line in source.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if start < skip {
            continue;
        }
        if let Some(open) = fence {
            if fence_closes(line, open) {
                fence = None;
            }
        } else if let Some((_, end)) = display_math(&source[start..]) {
            skip = start + end;
        } else if let Some(open) = fence_opens(line) {
            fence = Some(open);
            let language = spaced(line).0[open.1..].split_whitespace().next();
            formula_at = language.is_some_and(formula).then_some(start);
        } else {
            let rest = source[start..].trim_start_matches(' ');
            let open = |mark, close| {
                rest.strip_prefix(mark)
                    .is_some_and(|tex: &str| !tex.contains(close) && !tex.contains("\n\n"))
            };
            if open("$$", "$$") || open("\\[", "\\]") {
                return &source[..start];
            }
        }
    }
    match formula_at.filter(|_| fence.is_some()) {
        Some(start) => &source[..start],
        None => source,
    }
}

/// Whether what stands between two `$` can be a formula and not words between two prices or two
/// column names: `$x$`, `$f(x)$`, `$E = mc^2$`, but not `($) and Revenue ($)` or `$5 or 10$`.
fn may_be_formula(tex: &str) -> bool {
    let marks = tex.contains(['=', '^', '_', '\\']);
    let letters: Vec<bool> = tex.chars().map(char::is_alphabetic).collect();
    let symbols = letters.contains(&true) && !letters.windows(2).any(|two| two == [true, true]);
    !tex.starts_with([')', '）'])
        && !tex.ends_with(['(', '（'])
        && !tex.contains('\n')
        && tex.trim() == tex
        && (marks || symbols && !tex.starts_with(|c: char| c.is_ascii_digit()))
}

/// `source` with every single `$` that opens no formula escaped: Rune takes any two on a line for
/// one. `$$` is left alone, and so is a `$` on a line of its own, which opens a block.
fn with_plain_dollars(mut source: String) -> String {
    use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
    if !source.contains('$') {
        return source;
    }
    let (mut dollars, mut code) = (Vec::new(), false);
    for (event, range) in Parser::new_ext(&source, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(
                Tag::CodeBlock(_)
                | Tag::Link {
                    link_type: LinkType::Autolink,
                    ..
                },
            ) => code = true,
            Event::End(TagEnd::CodeBlock | TagEnd::Link) => code = false,
            Event::Text(_) if !code => {
                let found = source[range.clone()].match_indices('$');
                dollars.extend(found.map(|(at, _)| range.start + at));
            }
            _ => {}
        }
    }
    dollars.retain(|&at| {
        let (before, after) = (&source[..at], &source[at + 1..]);
        let slashes = before.len() - before.trim_end_matches('\\').len();
        let line = before.rsplit('\n').next().unwrap_or_default();
        let own_line = line.trim().is_empty() && after.lines().next().is_none_or(str::is_empty);
        slashes % 2 == 0 && !before.ends_with('$') && !after.starts_with('$') && !own_line
    });
    let (mut escaped, mut next) = (Vec::new(), 0);
    while let Some(&at) = dollars.get(next) {
        let formula = |&end: &usize| {
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            !source[..at].ends_with(word)
                && !source[end + 1..].starts_with(word)
                && may_be_formula(&source[at + 1..end])
        };
        if dollars.get(next + 1).is_some_and(formula) {
            next += 2;
        } else {
            escaped.push(at);
            next += 1;
        }
    }
    for at in escaped.into_iter().rev() {
        source.insert(at, '\\');
    }
    source
}

/// Every cell starts at the left, whatever side the source asks for: a table reads the same way
/// in words as it does on a card.
fn from_the_left(table: &str) -> String {
    let mut lines: Vec<String> = table.split_inclusive('\n').map(str::to_owned).collect();
    if let Some(rule) = lines.get_mut(1).filter(|rule| rule.contains('|')) {
        *rule = rule.replace(':', "");
    }
    lines.concat()
}

/// A footnote as the page would print it: its number raised where it is called, and before the
/// note itself. Rune's Markdown has no footnotes and reads one as a link to its first word.
fn with_plain_notes(source: &str) -> std::borrow::Cow<'_, str> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    if !source.contains("[^") {
        return source.into();
    }
    let options = Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES;
    let superscript = |digits: &str| -> String {
        digits
            .chars()
            .map(|c| match c.to_digit(10) {
                Some(n) => ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][n as usize],
                None => c,
            })
            .collect()
    };
    let is_digits = |label: &str| !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit());
    let mut used_numbers = std::collections::HashSet::<usize>::new();
    let mut hits: Vec<(std::ops::Range<usize>, String, bool)> = Vec::new();
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::FootnoteReference(label) => {
                if is_digits(&label)
                    && let Ok(n) = label.parse::<usize>()
                {
                    used_numbers.insert(n);
                }
                hits.push((range, label.into_string(), false));
            }
            Event::Start(Tag::FootnoteDefinition(label)) => {
                if is_digits(&label)
                    && let Ok(n) = label.parse::<usize>()
                {
                    used_numbers.insert(n);
                }
                if let Some(rel) = source[range.clone()].find("]:") {
                    hits.push((
                        range.start..range.start + rel + 2,
                        label.into_string(),
                        true,
                    ));
                }
            }
            _ => {}
        }
    }
    if hits.is_empty() {
        return source.into();
    }
    let mut assigned = HashMap::<String, String>::new();
    let mut next_number = 1usize;
    let mut mark = |label: &str| -> String {
        if is_digits(label) {
            return superscript(label);
        }
        let key = label.to_lowercase();
        if let Some(existing) = assigned.get(&key) {
            return existing.clone();
        }
        while used_numbers.contains(&next_number) {
            next_number += 1;
        }
        let shown = superscript(&next_number.to_string());
        used_numbers.insert(next_number);
        next_number += 1;
        assigned.insert(key, shown.clone());
        shown
    };
    let said: Vec<_> = hits
        .into_iter()
        .map(|(range, label, is_def)| {
            let raised = mark(&label);
            // Notes on lines of their own would otherwise run into one paragraph.
            let words = if is_def {
                format!("\n{raised}")
            } else {
                raised
            };
            (range, words)
        })
        .collect();
    let mut out = source.to_owned();
    for (range, words) in said.into_iter().rev() {
        out.replace_range(range, &words);
    }
    out.into()
}

/// A quote's own words: every line without its outer `>`.
fn without_quote_marks(quote: &str) -> String {
    quote
        .split_inclusive('\n')
        .map(|line| match line.trim_start().strip_prefix('>') {
            Some(words) => words.strip_prefix(' ').unwrap_or(words),
            None => line,
        })
        .collect()
}

fn may_quote(prose: &str) -> bool {
    prose.lines().any(|line| line.trim_start().starts_with('>'))
}

/// Parses one prose chunk in a single pulldown-cmark pass: splits top-level tables and quotes,
/// starts a table's cells at the left, and inserts zero-width breaks around inline code spans.
fn parse_prose_parts(prose: String) -> Vec<ProsePart> {
    use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
    let prose = with_plain_dollars(prose);
    let has_pipe = prose.contains('|');
    let has_tick = prose.contains('`');
    if !has_pipe && !has_tick && !may_quote(&prose) {
        if prose.trim().is_empty() {
            return Vec::new();
        }
        let text: Arc<str> = Arc::from(prose);
        let hash = hash_str(&text);
        return vec![ProsePart {
            text,
            hash,
            has_table: false,
            quote: false,
        }];
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut depth = 0usize;
    let mut labels: Vec<bool> = Vec::new();
    let mut code_cuts: Vec<usize> = Vec::new();
    let mut top_blocks: Vec<(std::ops::Range<usize>, bool)> = Vec::new();
    let mut active_table: Option<std::ops::Range<usize>> = None;
    let mut nested_table_starts: Vec<usize> = Vec::new();

    let events = Parser::new_ext(&prose, options).into_offset_iter();
    // `[words][1]` finds its address only within its own part, so prose with such links keeps
    // what it quotes.
    let linked = events.reference_definitions().iter().next().is_some();
    for (event, range) in events {
        match event {
            Event::Start(Tag::BlockQuote(_)) => {
                if depth == 0 && !linked {
                    top_blocks.push((range, true));
                }
                depth += 1;
            }
            Event::Start(Tag::List(_)) => depth += 1,
            Event::End(TagEnd::List(_) | TagEnd::BlockQuote(_)) => depth = depth.saturating_sub(1),
            Event::Start(Tag::Link { link_type, .. } | Tag::Image { link_type, .. }) => {
                labels.push(!matches!(
                    link_type,
                    LinkType::Inline | LinkType::Autolink | LinkType::Email
                ));
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                labels.pop();
            }
            Event::Start(Tag::Table(_)) => {
                if depth == 0 {
                    active_table = Some(range);
                } else {
                    nested_table_starts.push(range.start);
                }
            }
            Event::End(TagEnd::Table) => {
                if depth == 0
                    && let Some(table_range) = active_table.take()
                {
                    top_blocks.push((table_range, false));
                }
            }
            Event::Code(_) if !labels.contains(&true) => {
                push_code_cuts(&mut code_cuts, &prose, range);
            }
            _ => {}
        }
    }

    let mut out = Vec::with_capacity(top_blocks.len() * 2 + 1);
    let mut cursor = 0usize;
    let mut cut_idx = 0usize;
    let mut emit = |start: usize, end: usize, table: bool, quote: bool| {
        let part = &prose[start..end];
        if part.trim().is_empty() {
            return;
        }
        while cut_idx < code_cuts.len() && code_cuts[cut_idx] < start {
            cut_idx += 1;
        }
        let cuts_start = cut_idx;
        while cut_idx < code_cuts.len() && code_cuts[cut_idx] <= end {
            cut_idx += 1;
        }
        let local_cuts = &code_cuts[cuts_start..cut_idx];
        let with_zwsp = insert_zwsp(part, local_cuts, start);
        let final_text = if table {
            from_the_left(&with_zwsp)
        } else {
            with_zwsp
        };
        let has_table = table
            || nested_table_starts
                .iter()
                .any(|&pos| pos >= start && pos < end);
        let text: Arc<str> = Arc::from(final_text);
        let hash = hash_str(&text);
        out.push(ProsePart {
            text,
            hash,
            has_table,
            quote,
        });
    };

    for (range, quote) in &top_blocks {
        emit(cursor, range.start, false, false);
        emit(range.start, range.end, !quote, *quote);
        cursor = range.end;
    }
    emit(cursor, prose.len(), false, false);
    out
}

/// Prose cut around its tables, so that one too wide for the bubble scrolls alone, and around
/// what it quotes.
fn push_prose(out: &mut Vec<Segment>, prose: String) {
    if prose.trim().is_empty() {
        return;
    }
    if !prose.contains(['$', '|', '`']) && !may_quote(&prose) {
        let text: Arc<str> = Arc::from(prose);
        let hash = hash_str(&text);
        out.push(Segment::Markdown {
            text,
            hash,
            has_table: false,
            quote: false,
        });
        return;
    }
    let parts = PROSE_CACHE.with(|cache| {
        cache.borrow_mut().get_or_insert_str(
            &prose,
            |parts: &Arc<[ProsePart]>| parts.iter().map(|p| p.text.len()).sum(),
            |_| Arc::from(parse_prose_parts(prose.clone())),
        )
    });
    for part in parts.iter() {
        out.push(Segment::Markdown {
            text: Arc::clone(&part.text),
            hash: part.hash,
            has_table: part.has_table,
            quote: part.quote,
        });
    }
}

fn segments(source: &str) -> Vec<Segment> {
    let source = &*with_plain_notes(source);
    let mut out = Vec::new();
    let mut prose = String::new();
    // Its marker and count, how far in it stands, its language and its code.
    let mut fence: Option<(char, usize, usize, String, String)> = None;
    let block = |at: usize, code: String, language: String, inset: usize| {
        Segment::Code(
            CodeBlock::new(at.to_string(), code)
                .language(language)
                .inset(inset >= 2),
        )
    };
    let (mut at, mut skip) = (0, 0);
    for line in source.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if start < skip {
            continue;
        }
        if fence.is_none()
            && let Some((tex, end)) = display_math(&source[start..])
        {
            push_prose(&mut out, std::mem::take(&mut prose));
            out.push(Segment::Code(
                CodeBlock::new(out.len().to_string(), tex).language("latex"),
            ));
            skip = start + end;
            continue;
        }
        if let Some((marker, count, inset, _, code)) = &mut fence {
            if fence_closes(line, (*marker, *count)) {
                let (_, _, inset, language, mut code) = fence.take().unwrap();
                code.truncate(code.strip_suffix('\n').unwrap_or(&code).len());
                out.push(block(out.len(), code, language, inset));
            } else {
                // Code in a list item is written as far in as its fence, which is no part of it.
                let own = line.len() - line.trim_start_matches(' ').len();
                code.push_str(&line[own.min(*inset)..]);
            }
        } else if let Some((marker, count)) = fence_opens(line) {
            push_prose(&mut out, std::mem::take(&mut prose));
            fence = Some((
                marker,
                count,
                spaced(line).1,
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
    if let Some((_, _, inset, language, code)) = fence {
        out.push(block(out.len(), code, language, inset));
    }
    push_prose(&mut out, prose);
    out
}

/// The owner's own words: a line they broke stays broken (Markdown alone would join the two).
pub(super) fn said(s: &State, source: &str, k: &Kit) -> El {
    draw(s, source, false, 14.0, k, Prose::Typed)
}

pub(super) fn render(s: &State, source: &str, streaming: bool, size: f32, k: &Kit) -> El {
    draw(s, source, streaming, size, k, Prose::Plain)
}

pub(super) fn has_reply_card(source: &str, streaming: bool) -> bool {
    source.contains(super::widget::REPLY_CARD)
        && cached_segments_for(source, streaming).iter().any(|segment| {
            matches!(segment, Segment::Code(code) if code.language == super::widget::REPLY_CARD)
        })
}

pub(in crate::view) fn reply_card_source(source: &str, ordinal: usize) -> Option<String> {
    if !source.contains(super::widget::REPLY_CARD) {
        return None;
    }
    cached_segments_for(source, false)
        .iter()
        .filter_map(|segment| match segment {
            Segment::Code(code) if code.language == super::widget::REPLY_CARD => {
                Some(code.source().to_owned())
            }
            _ => None,
        })
        .nth(ordinal)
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
    reply_with_card(
        s,
        source,
        streaming,
        k,
        from,
        cat_actions,
        message_key.map(|key| (key, None)),
    )
}

pub(super) fn reply_with_card(
    s: &State,
    source: &str,
    streaming: bool,
    k: &Kit,
    from: Option<&str>,
    cat_actions: bool,
    target: Option<(&str, Option<usize>)>,
) -> El {
    let (message_key, highlighted_card) = match target {
        Some((key, card)) => (Some(key), card),
        None => (None, None),
    };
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
            highlighted_card,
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

/// The words of a bubble's table, as large as those of a card's.
const TABLE_SIZE: f32 = 13.0;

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
    // A page's table stands on the page; a message's, inside its bubble.
    let (slab, head) = if doc {
        (crate::theme::face_fill(k), crate::theme::well_fill(k))
    } else {
        (crate::theme::inset_fill(k), crate::theme::inset_fill(k))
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
    let style = rune_kit::markdown::MarkdownStyle::from_kit(k);
    // A heading stands nearer to what it heads than to what came before it.
    let style = if doc {
        style
    } else {
        style
            .heading_margin(1, 24.0, 6.0)
            .heading_margin(2, 22.0, 5.0)
            .heading_margin(3, 18.0, 3.0)
            .table_font(font(k, TABLE_SIZE, 400.0).lh(line(k, 19.5)))
    };
    style
        .body_font(font(k, size, 400.0).lh(line(k, size * lh)))
        .heading_font(1, heading(h1, l1, w1))
        .heading_font(2, heading(h2, l2, w2))
        .heading_font(3, heading(h3, l3, w3))
        // Bullets and numbers stay muted so the words lead.
        .muted(k.c.text_muted)
        .link(k.c.text_accent)
        // The underline is the accent at 38%.
        .link_underline(if doc {
            // quiet.md: links are their colour alone.
            rune::Color::TRANSPARENT
        } else {
            k.c.text_accent.alpha(0.38)
        })
        // DataTable text tables: one slab, separator rules between rows and columns. A
        // bubble's has the size, the heads and the cells of a card's table; a page's has a
        // caption header in ink-3 at 500.
        .table_frame(slab, crate::theme::separator(k), 0.0)
        .table_header_fill(head)
        .table_header_text(if doc { k.c.text_faint } else { k.c.text_base })
        .table_header_weight(if doc { 500.0 } else { 600.0 })
        .table_rules(crate::theme::separator(k))
        .table_column_rules(Some(crate::theme::separator(k)))
        .table_cell_padding(if doc { 10.0 } else { 12.0 }, if doc { 6.0 } else { 9.0 })
        // A bubble's table is as wide as the bubble; a page's keeps to its content.
        .table_full_width(!doc)
        // Short cells stay on one line and the long ones wrap.
        .table_shrink(rune_kit::markdown::TableShrink::WidestFirst)
        .inline_code_bg(well)
        .inline_code_font(
            if doc { 0.88 } else { 0.9 },
            if doc { 500.0 } else { 400.0 },
        )
        .inline_code_pad(if doc { 6.0 } else { 5.0 })
        // `Shift+Enter` keeps the look, and the capitals, of the other code beside it.
        .shortcut_keycaps(false)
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
        .rule(crate::theme::separator(k))
        .rule_margin(if doc { 32.0 } else { 14.0 }, if doc { 32.0 } else { 14.0 })
        // The marks a progress list has: they say how a thing stands, and are not keys.
        .task_checkbox(
            16.0,
            crate::theme::radius::PILL,
            0.0,
            None,
            k.c.success.fg,
            k.c.knob_on,
            Color::TRANSPARENT,
            k.c.text_muted,
        )
        .diagram(crate::theme::neutral_25(k), k.c.border_base, k.c.text_weak)
        // What a line's own words stand on, so the line does not run through them.
        .diagram_surface(
            crate::theme::inset_paper(k),
            Color::TRANSPARENT,
            crate::theme::well_fill(k),
        )
        .diagram_font(font(k, 13.0, 500.0))
        .diagram_hover(k.c.text_accent, false)
        .syntax_highlight(false)
        .code_block_padding(10.0, 8.0)
        .code_block_font(mono)
}

/// Hosts whose links carry the app's own mark. Whole names only: a page someone else can put
/// up under a similar address must not wear the mark.
const APP_HOSTS: &[(&str, &str)] = &[
    ("github.com", "github"),
    ("gitlab.com", "gitlab"),
    ("notion.so", "notion"),
    ("notion.com", "notion"),
    ("figma.com", "figma"),
    ("linear.app", "linear"),
    ("slack.com", "slack"),
    ("drive.google.com", "drive"),
    ("docs.google.com", "drive"),
    ("calendar.google.com", "calendar"),
    ("mail.google.com", "gmail"),
];

fn is_table_line_at(source: &str, offset: usize) -> bool {
    let start = source[..offset.min(source.len())]
        .rfind('\n')
        .map_or(0, |idx| idx + 1);
    let end = source[start..]
        .find('\n')
        .map_or(source.len(), |len| start + len);
    let trimmed = source[start..end].trim();
    let trimmed = trimmed.strip_prefix('>').map_or(trimmed, str::trim_start);
    trimmed.starts_with('|') && trimmed[1..].contains('|')
}

fn has_bare_url_in_text(text: &str, url: &str) -> bool {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return false;
    }
    let mut from = 0;
    while let Some(pos) = text[from..].find(url) {
        let start = from + pos;
        let end = start + url.len();
        let after = text[end..].chars().next();
        let exact_end = after.is_none_or(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '。' | '，' | '、' | '）'
                )
        });
        if exact_end {
            return true;
        }
        from = end;
    }
    false
}

fn url_mark(url: &str) -> Option<&'static rune::Icon> {
    use super::panels::icons as panel;
    if ["genmubot-space:", super::COMPANY_LINK]
        .iter()
        .any(|scheme| url.starts_with(scheme))
    {
        return Some(&panel::FILE_TEXT);
    }
    let parsed = url::Url::parse(url).ok();
    if let Some(web) = parsed
        .as_ref()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
    {
        let host = web.host_str()?;
        let host = host.strip_prefix("www.").unwrap_or(host);
        let (_, mark) = APP_HOSTS.iter().find(|(own, _)| *own == host)?;
        return super::panels::connections::brands::glyph(mark);
    }
    // A Windows drive reads as a one-letter scheme.
    if parsed.is_some_and(|url| url.scheme() != "file" && url.scheme().len() > 1) {
        return None;
    }
    // `src/main.rs:12:3` and `notes.md#L12` name the file and a line in it.
    let mut path = url.split('#').next().unwrap_or_default();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    while let Some((file, _)) = path.rsplit_once(':').filter(|(_, line)| digits(line)) {
        path = file;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() || !(1..=8).contains(&extension.len()) {
        return None;
    }
    Some(file_mark(name))
}

/// Pre-indexes chip-eligible links in a reply segment in a single pulldown-cmark pass so the
/// renderer resolves each link pill in O(1) instead of reparsing the segment per link.
fn collect_link_marks(source: &str) -> HashMap<String, &'static rune::Icon> {
    use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
    use std::collections::HashSet;
    if !source.contains(']') {
        return HashMap::new();
    }
    // Known limit: Rune sizes a table's columns without a chip's padding, so a chip there
    // would break inside its name. Links in a table stay as they were, and a link whose visible
    // span text equals the raw URL itself keeps its own words instead of wearing a chip.
    let mut in_table = 0usize;
    let mut link_depth = 0usize;
    let mut active_links: Vec<(String, LinkType, String)> = Vec::new();
    let mut named: HashSet<String> = HashSet::new();
    let mut disqualified: HashSet<String> = HashSet::new();
    let mut bare_texts: Vec<String> = Vec::new();

    for (event, range) in Parser::new_ext(source, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(Tag::Table(_)) => in_table += 1,
            Event::End(TagEnd::Table) => in_table = in_table.saturating_sub(1),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                link_depth += 1;
                let url = dest_url.into_string();
                if in_table > 0 || is_table_line_at(source, range.start) {
                    disqualified.insert(url);
                } else {
                    active_links.push((url, link_type, String::new()));
                }
            }
            Event::End(TagEnd::Link) => {
                link_depth = link_depth.saturating_sub(1);
                if let Some((url, link_type, label)) = active_links.pop() {
                    let clean = label.trim();
                    if matches!(link_type, LinkType::Autolink | LinkType::Email)
                        || clean == url
                        || clean.trim_matches(['<', '>']) == url
                    {
                        disqualified.insert(url);
                    } else if !clean.is_empty() {
                        named.insert(url);
                    }
                }
            }
            Event::Text(part) | Event::Code(part) => {
                if let Some((_, _, label)) = active_links.last_mut() {
                    for ch in part.chars().filter(|&c| c != '\u{200b}') {
                        label.push(ch);
                    }
                } else if link_depth == 0 && (part.contains("http://") || part.contains("https://"))
                {
                    bare_texts.push(part.into_string());
                }
            }
            _ => {}
        }
    }

    let mut out = HashMap::new();
    for url in named {
        if disqualified.contains(&url)
            || bare_texts
                .iter()
                .any(|text| has_bare_url_in_text(text, &url))
        {
            continue;
        }
        if let Some(icon) = url_mark(&url) {
            out.insert(url, icon);
        }
    }
    out
}

#[cfg(test)]
fn link_mark(url: &str, source: &str) -> Option<&'static rune::Icon> {
    collect_link_marks(source).remove(url)
}

/// A file's glyph by its kind, the same on a link and on an attachment.
pub(super) fn file_mark(name: &str) -> &'static rune::Icon {
    use super::{icons, panels::icons as panel};
    match crate::attachments::attachment_kind(name) {
        Some("mail") => &panel::MAIL,
        Some("sheet") => &icons::TABLE,
        Some("audio") => &icons::VOLUME,
        Some("video") => &icons::PLAY,
        Some("archive") | None => &icons::FILE,
        Some(_) => &panel::FILE_TEXT,
    }
}

/// What a reply's coloured words mean, never a colour of the Bot's own: each ink here reads on
/// every ground of every theme. Any other name leaves the words as they are.
fn tone_ink(k: &Kit, name: &str) -> Option<Color> {
    Some(match name {
        "accent" => k.c.text_accent,
        "success" => k.c.success.fg,
        "warning" => k.c.warning.fg,
        "danger" => crate::theme::danger(k),
        "info" => k.c.info.fg,
        "muted" => k.c.text_muted,
        _ => return None,
    })
}

enum Prose<'a> {
    Plain,
    Typed,
    Reply {
        from: Option<&'a str>,
        cat_actions: bool,
        message_key: Option<&'a str>,
        highlighted_card: Option<usize>,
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

/// The width a table needs before it reads badly: every column its longest word, and its cells
/// whole up to four characters, since a line may break inside any CJK word. A table that needs more
/// than its bubble has is given this width and scrolls; any other takes the bubble's own.
fn table_needs(source: &str, face: rune::TextStyle) -> f32 {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let wide = |words: &str| rune::text::measure(words, &[], face, None).0;
    let mut columns: Vec<f32> = Vec::new();
    let (mut column, mut words, mut code, mut needs) = (0, String::new(), 0.0, 0.0_f32);
    for event in Parser::new_ext(source, Options::ENABLE_TABLES) {
        match event {
            Event::Start(Tag::Table(align)) => columns = vec![0.0; align.len()],
            Event::Start(Tag::TableHead | Tag::TableRow) => column = 0,
            Event::Start(Tag::TableCell) => (words, code) = (String::new(), 0.0),
            Event::Text(part) => words.push_str(&part),
            Event::Code(part) => {
                words.push_str(&part);
                code = 24.0;
            }
            Event::End(TagEnd::TableCell) => {
                let widest = words
                    .split(|c: char| c.is_whitespace() || cjk(c))
                    .map(wide)
                    .fold(wide(&words).min(face.size * 4.0), f32::max);
                if let Some(width) = columns.get_mut(column) {
                    // The padding, and the rule beside the column.
                    *width = width.max(widest.ceil() + code + 25.0);
                }
                column += 1;
            }
            Event::End(TagEnd::Table) => needs = needs.max(columns.iter().sum::<f32>() + 2.0),
            _ => {}
        }
    }
    needs.ceil()
}

fn cjk(c: char) -> bool {
    c >= '\u{2e80}'
}

fn formula(language: &str) -> bool {
    ["latex", "tex", "math"]
        .iter()
        .any(|name| language.eq_ignore_ascii_case(name))
}

/// A diagram on the ground every block of a reply has, one press from the larger view. While its
/// fence is `arriving` only whole lines are drawn, and nothing shows until they make a drawing;
/// `None` is for a diagram Rune cannot draw, whose source is shown instead.
fn diagram(
    k: &Kit,
    style: &rune_kit::markdown::MarkdownStyle,
    source: &str,
    arriving: bool,
    room: f32,
) -> Option<El> {
    const PAD: f32 = 12.0;
    let lines = match source.rfind('\n') {
        Some(end) if arriving => &source[..end],
        _ => source,
    };
    let room = if room > 0.0 { room - 2.0 * PAD } else { 640.0 };
    let Some(drawn) = rune_kit::mermaid::drawing(lines, style, room) else {
        return (arriving && rune_kit::mermaid::may_draw(lines)).then(el);
    };
    let wide = drawn.size[0] > room;
    let picture = drawn.el.label(tr("图表"));
    let block = crate::theme::inset(k).padding(PAD);
    let block = if wide {
        block.child(row().min_w(0.0).scroll_x().child(picture))
    } else {
        block.items_center().child(picture)
    };
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let block = {
        let source = source.to_owned();
        block
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut State| super::code_block::open_diagram(s, source.clone()))
    };
    Some(block)
}

fn draw(s: &State, source: &str, streaming: bool, size: f32, k: &Kit, prose: Prose<'_>) -> El {
    let (reply, from, cat_actions, message_key, highlighted_card) = match prose {
        Prose::Reply {
            from,
            cat_actions,
            message_key,
            highlighted_card,
        } => (true, from, cat_actions, message_key, highlighted_card),
        Prose::Plain | Prose::Typed => (false, None, false, None, None),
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
    // The width a message's words have: a table whose longest words do not fit in it scrolls
    // sideways instead of cutting them, and every other table keeps wrapping in its cells.
    let room = match prose {
        Prose::Plain => 0.0,
        Prose::Typed => super::timeline::said_room(s),
        Prose::Reply { .. } => s.widgets.reply_room.get(),
    };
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
                        s.toggle_edit_flag(&key);
                    }),
            );
            for (i, (segment, offset, title)) in sections.into_iter().enumerate() {
                let target = format!("section-{id}-{i}");
                marks
                    .entry(segment)
                    .or_default()
                    .push((offset, target.clone()));
                if open {
                    let title = title.replace(r"\$", "$");
                    outline = outline.child(
                        super::list_row::pressable(k, false)
                            .key(format!("jump-{target}"))
                            .label(title.as_str())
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
    // As wide as a card: the reply opens to its whole width for a table or a drawing.
    let whole_width = |block: El| {
        if reply && room > 0.0 {
            col().w(room).max_w_frac(1.0).child(block)
        } else {
            block
        }
    };
    let mut rendered_cat_actions = false;
    let mut card_ordinal = 0;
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
                has_table,
                quote,
            } => {
                let quote = *quote && (reply || typed);
                let room = if quote && room > 0.0 {
                    room - 24.0
                } else {
                    room
                };
                let block_keys = marks.remove(&index).unwrap_or_default();
                let block_keys_hash = if block_keys.is_empty() {
                    0
                } else {
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    block_keys.hash(&mut hasher);
                    hasher.finish()
                };
                // Words without a table stay cached while a window or a pane is resized.
                let room = if *has_table { room } else { 0.0 };
                let cache_key = RenderedCacheKey {
                    source_hash: *source_hash,
                    source_len: source.len(),
                    style_hash,
                    typed,
                    reveal,
                    from_hash,
                    block_keys_hash,
                    room: room.to_bits(),
                    formulas: if rune_kit::math::may_have_math(source) {
                        FORMULAS_SET.load(Ordering::Relaxed)
                    } else {
                        0
                    },
                };
                let render_cache = if streaming {
                    &STREAMING_RENDERED_CACHE
                } else {
                    &RENDERED_MARKDOWN_CACHE
                };
                let words = if let Some(el) = render_cache
                    .with(|cache| cache.borrow().get(&cache_key, source, from, &block_keys))
                {
                    el
                } else {
                    #[cfg(test)]
                    MARKDOWN_RENDER_MISSES.with(|n| n.set(n.get() + 1));
                    // The ground says that it is quoted; what it quotes in turn keeps its bar.
                    let written = source;
                    let unquoted = quote.then(|| without_quote_marks(source));
                    let source = unquoted.as_deref().unwrap_or(source);
                    let hard_breaks;
                    let md_src = if typed && source.contains('\n') {
                        // Two spaces before a line's end are Markdown's hard break.
                        hard_breaks = source.replace('\n', "  \n");
                        hard_breaks.as_str()
                    } else {
                        source
                    };
                    let needs = if room > 0.0 {
                        table_needs(source, crate::theme::tnum(font(k, TABLE_SIZE, 600.0)))
                    } else {
                        0.0
                    };
                    let wide = needs > room;
                    let mut style = style.clone();
                    if wide {
                        style = style.text_width(needs);
                    } else if room > 0.0 {
                        // A column stops shrinking at its longest word, however long.
                        style = style.table_min_column(room);
                    }
                    // Paint the incoming suffix in graphemes, including unspaced CJK and
                    // joined emoji. Layout and selection always see the entire message.
                    let md = Markdown::borrowed().streaming(streaming);
                    let md = if reveal {
                        md.reveal_graphemes(0.11)
                    } else {
                        md.streaming_motion(false)
                    };
                    let md = if reply {
                        let link_marks = collect_link_marks(source);
                        // The words of a text link over its own wash, as `link_capsule` has them.
                        let chip = rune::PillStyle::new()
                            .bg(k.c.text_accent.alpha(0.1))
                            .fg(k.c.text_accent)
                            // Not a full round: a long name wraps, and starts at the edge there.
                            .radius(crate::theme::radius::MD)
                            .pad_x(6.0);
                        md.link_pill(move |url| {
                            link_marks.get(url).map(|&mark| (chip.icon(mark), None))
                        })
                        .link_pill_key((style_hash, *source_hash))
                    } else {
                        md
                    };
                    let built = md
                        .link_targets(|url| !url.starts_with("tone:"))
                        .highlights(
                            // What the owner typed is shown as typed.
                            (if typed {
                                Vec::new()
                            } else {
                                genmubot_widget::reply::tones(md_src)
                            })
                            .into_iter()
                            .filter_map(|tone| {
                                let look =
                                    rune_kit::markdown::Highlight::new().bg(Color::TRANSPARENT);
                                Some((tone.words, look.fg(tone_ink(k, tone.name)?)))
                            }),
                        )
                        // Code in a list or a quote keeps wrapping.
                        .scroll_wide(wide)
                        .wrap_code(room > 0.0)
                        // An address longer than the bubble breaks inside itself.
                        .wrap_anywhere(room == 0.0)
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
                    render_cache.with(|cache| {
                        cache
                            .borrow_mut()
                            .insert(cache_key, written, from, block_keys, &built);
                    });
                    built
                };
                if quote {
                    crate::theme::inset(k).px(12.0).py(8.0).child(words)
                } else if *has_table {
                    whole_width(words)
                } else {
                    words
                }
            }
            // A completed child is useful before the rest of the reply arrives.
            Segment::Code(code)
                if reply && message_key.is_some() && code.language == super::widget::REPLY_CARD =>
            {
                let ordinal = card_ordinal;
                let id = genmubot_client_core::preferences::reply_card_id(
                    &s.draft_key(),
                    message_key.unwrap_or_default(),
                    ordinal,
                );
                card_ordinal += 1;
                if let Some(card) = super::widget::reply_card_highlighted(
                    s,
                    k,
                    code.source(),
                    streaming,
                    &id,
                    from,
                    highlighted_card == Some(ordinal),
                ) {
                    card.key(format!("reply-card-{ordinal}"))
                } else if streaming {
                    el()
                } else if s.developer {
                    code.markdown(s, k, message_key, streaming, room)
                } else {
                    // The card's own summary or title, and always that it is missing.
                    let said = genmubot_widget::reply::fallback(code.source());
                    let line = |words: String| {
                        text(words)
                            .font(font(k, 13.0, 400.0))
                            .color(k.c.text_muted)
                            .wrap_anywhere()
                    };
                    col()
                        .gap(2.0)
                        .children(said.map(line))
                        .child(line(tr("卡片没能显示")))
                }
            }
            // A fence whose first line is still arriving is not yet a code block, or a card.
            Segment::Code(code) if streaming && code.source().is_empty() => el(),
            // Known limit: the typesetter's fonts have no CJK, so such a formula keeps its source
            // and the key that previews it.
            Segment::Code(code) if formula(&code.language) && !code.source().contains(cjk) => {
                let tex = format!("```latex\n{}\n```", code.source());
                let style = style
                    .clone()
                    .code_block(Color::TRANSPARENT, Color::TRANSPARENT);
                let style = if room > 0.0 {
                    style.text_width(room - 24.0)
                } else {
                    style
                };
                let set = Markdown::new(&tex)
                    .scroll_wide(true)
                    .selectable(true)
                    .render(&style);
                whole_width(crate::theme::inset(k).px(12.0).py(4.0).child(set))
            }
            Segment::Code(code) if code.language.eq_ignore_ascii_case("mermaid") => {
                let last = index + 1 == parsed.len();
                let arriving = streaming && last && !source.trim_end().ends_with("```");
                diagram(k, &style, code.source(), arriving, room)
                    .map(|drawn| whole_width(drawn.key(format!("diagram-{index}"))))
                    .unwrap_or_else(|| code.markdown(s, k, message_key, streaming, room))
            }
            Segment::Code(code) => code.markdown(s, k, message_key, streaming, room),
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
    fn only_files_and_known_apps_become_chips() {
        let mark = |url: &str| link_mark(url, &format!("see [this]({url})")).map(|icon| icon.name);
        let file = super::super::panels::icons::FILE_TEXT.name;
        for (url, name) in [
            ("outputs/plan.md", file),
            ("outputs/plan.md#L12-L30", file),
            ("src/main.rs:12:3", file),
            ("C:/bots/plan.md", file),
            ("file:///bots/a/plan.md", file),
            ("genmubot-space:mine/plan.md", file),
            ("costs.xlsx", super::super::icons::TABLE.name),
            ("song.mp3", super::super::icons::VOLUME.name),
            ("demo.mp4", super::super::icons::PLAY.name),
            ("build.zip", super::super::icons::FILE.name),
            ("https://github.com/o/r/pull/12", "github"),
            ("https://www.figma.com/file/x", "figma"),
        ] {
            assert_eq!(mark(url), Some(name), "{url}");
        }
        // Another site stays a link, however close its name comes to an app's.
        for url in [
            "https://example.com/plan.md",
            "https://github.com.example.org/o/r",
            "https://someone.github.io/",
            "https://figma.com@example.org/",
            "mailto:a@example.com",
            "javascript:alert(1).md",
            "#heading",
            "outputs/",
            ".env",
        ] {
            assert_eq!(mark(url), None, "{url}");
        }
        // An address written out in full is read, not pressed: it keeps its own words.
        let bare = "https://github.com/o/r/pull/12";
        assert!(link_mark(bare, &format!("see {bare}")).is_none());
        assert!(link_mark(bare, &format!("[a](<{bare}>)")).is_some());
        assert!(link_mark("a.md", "| [a](a.md) | b |").is_none());
    }
    #[test]
    fn coloured_words_take_a_themes_ink_and_are_not_links() {
        let mut s = State::default();
        crate::fixtures::reply_tones(&mut s);
        let mut rt = rune::Runtime::new(
            s,
            crate::view::view,
            (1180., 900.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let drawn = rt.elements();
        // Nine marks, and the one written in code stays code.
        assert_eq!(drawn.iter().filter(|e| e.role == "mark").count(), 9);
        assert!(!drawn.iter().any(|e| e.role == "link"));
        let marks = drawn.iter().filter_map(|e| e.text.as_deref());
        assert_eq!(marks.filter(|t| t.contains("(tone:")).count(), 1);
        let k = rune_kit::Kit::neutral(false);
        for name in ["accent", "success", "warning", "danger", "info", "muted"] {
            assert!(tone_ink(&k, name).is_some(), "{name}");
        }
        assert!(tone_ink(&k, "purple").is_none());
    }
    #[test]
    fn a_chip_in_a_reply_still_opens_what_it_names() {
        let mut s = State::default();
        crate::fixtures::reply_links(&mut s);
        let mut rt = rune::Runtime::new(
            s,
            crate::view::view,
            (1180., 900.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let page = "https://www.figma.com/file/example";
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "link" && e.key.as_deref() == Some(page))
            .expect("the design page's chip")
            .rect;
        // On its icon, at the chip's left end.
        let (x, y) = (x + w.min(24.) * 0.5, y + h * 0.5);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, crate::model::Action::OpenUrl(url) if url == page))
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
        assert!(cache.0.len() <= SEGMENTS_CACHE_CAP);

        // Byte cap (2 MiB) evicts oldest entries, and entries > 1 MiB bypass caching.
        let mut byte_cache = SegmentsCache::default();
        for i in 0..8 {
            let chunk = format!("{i:04}-{}", "x".repeat(512 * 1024));
            let _ = byte_cache.get_or_insert(&chunk);
            assert!(byte_cache.0.total_bytes <= SEGMENTS_CACHE_MAX_BYTES);
            assert!(byte_cache.0.len() <= SEGMENTS_CACHE_CAP);
        }
        assert!(byte_cache.0.len() <= 4);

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

        let initial = State::default();
        initial.widgets.reply_room.set(160.0);
        let mut rt = Runtime::new(
            initial,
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
    fn a_table_that_fits_keeps_its_columns_and_a_sentence_in_a_cell_still_wraps() {
        use rune::{Env, Runtime};
        let cells = |value: &str, room: f32| {
            let mut state = State::default();
            state.composer.text = format!("| Key | Value |\n|---|---|\n| a | {value} |");
            state.widgets.reply_room.set(room);
            let mut rt = Runtime::new(
                state,
                |s, _| {
                    let kit = crate::theme::kit(false);
                    let words = reply(s, &s.composer.text, false, &kit, None, false, None);
                    col().w_full().child(col().w(540.0).child(words))
                },
                (900.0, 600.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt.elements()
                .iter()
                .filter(|e| matches!(e.role, "columnheader" | "cell"))
                .map(|e| e.rect)
                .collect::<Vec<_>>()
        };
        let small = cells("b", 540.0);
        assert_eq!((small.len(), &small), (4, &cells("b", 0.0)));
        let long = cells(&"word ".repeat(80), 540.0);
        assert!(long.iter().all(|[x, _, w, _]| x + w <= 540.0), "{long:?}");
        assert!(long[3][3] > 2.0 * small[3][3], "{long:?}");
    }

    /// A table takes the reply's whole width, as a card's does, however little it says.
    #[test]
    fn a_table_opens_its_bubble_to_the_whole_width() {
        let shown = |words: &str, cell: &str| {
            let mut state = State::default();
            state.composer.text = format!("{words}\n\n| Key | Value |\n|---|---|\n| a | {cell} |");
            state.widgets.reply_room.set(540.0);
            let mut rt = rune::Runtime::new(
                state,
                |s, _| {
                    let kit = crate::theme::kit(false);
                    let words = reply(s, &s.composer.text, false, &kit, None, false, None);
                    let bubble = col().key("bubble").min_w(0.0).shrink().child(words);
                    col().w_full().child(rune::row().w(540.0).child(bubble))
                },
                (900.0, 600.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let all = rt.elements();
            let width = |found: &dyn Fn(&rune::ElementInfo) -> bool| {
                all.iter().find(|e| found(e)).unwrap().rect[2]
            };
            let bubble = width(&|e| e.key.as_deref() == Some("bubble"));
            (bubble, width(&|e| e.role == "table"))
        };
        assert_eq!(shown("Hi", "b"), (540.0, 540.0));
        assert_eq!(shown("Hi", &"x".repeat(200)).0, 540.0);
    }

    #[test]
    fn short_cells_need_their_whole_line_and_long_ones_only_a_part() {
        let face = font(&crate::theme::kit(false), 15.0, 600.0);
        let needs = |cell: &str| table_needs(&format!("| 名 |\n|---|\n| {cell} |"), face);
        let whole = rune::text::measure("企业版", &[], face, None).0;
        assert!(needs("企业版") >= whole + 20.0);
        assert!(needs(&"很长的说明".repeat(20)) <= 15.0 * 4.0 + 28.0);
        assert!(needs(&"x".repeat(80)) > 400.0);
    }

    #[test]
    fn every_cell_starts_at_the_left_whatever_the_source_asks_for() {
        let shown = |table: &str| -> String {
            parse_prose_parts(table.to_owned())
                .iter()
                .map(|part| part.text.to_string())
                .collect()
        };
        let table = |rule: &str| format!("| At | Spend |\n{rule}\n| 9:30 | 80 |");
        for rule in ["|---:|:---:|", "|:---|---|"] {
            assert_eq!(shown(&table(rule)), table("|---|---|"));
        }
        assert_eq!(shown("At | n\n--- | --:\na | 1"), "At | n\n--- | --\na | 1");
    }

    #[test]
    fn a_footnote_reads_as_a_raised_number_and_its_note() {
        let source = "One[^1], two[^12].\n\n[^1]: First.\n[^12]: Second.";
        assert_eq!(
            with_plain_notes(source),
            "One¹, two¹².\n\n\n¹ First.\n\n¹² Second."
        );
        // Without its note, or inside code, it is only characters.
        for literal in ["A set [^1] of", "`[^1]`\n\n[^2]: x"] {
            assert!(with_plain_notes(literal).starts_with(literal.split('\n').next().unwrap()));
        }
    }

    #[test]
    fn code_in_a_list_item_leaves_the_items_indent_behind() {
        let parts = segments("- Step:\n\n  ```sh\n  npm ci\n    --silent\n  ```");
        let Some(Segment::Code(code)) = parts.last() else {
            panic!("{parts:?}");
        };
        assert_eq!(code.source(), "npm ci\n  --silent");
        assert_eq!(
            *code,
            CodeBlock::new("1", code.source())
                .language("sh")
                .inset(true)
        );
    }

    #[test]
    fn a_long_address_stays_inside_its_bubble() {
        let mut state = State::default();
        state.composer.text = format!("At https://example.com/{} now", "path".repeat(40));
        state.widgets.reply_room.set(280.0);
        let mut rt = rune::Runtime::new(
            state,
            |s, _| {
                let kit = crate::theme::kit(false);
                let words = reply(s, &s.composer.text, false, &kit, None, false, None);
                let bubble = col().min_w(0.0).shrink().child(words);
                col().w_full().child(rune::row().w(280.0).child(bubble))
            },
            (600.0, 600.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        for e in rt.elements().iter().filter(|e| e.text.is_some()) {
            assert!(e.rect[0] + e.rect[2] <= 280.5, "{:?} {:?}", e.text, e.rect);
            assert!(e.rect[3] > 40.0, "{:?}", e.rect);
        }
    }

    #[test]
    fn a_diagram_is_drawn_and_never_shows_its_source_first() {
        let k = crate::theme::kit(false);
        let style = style(15.0, &k, true);
        let drawn = |source: &str, arriving| diagram(&k, &style, source, arriving, 480.0).is_some();
        assert!(drawn("graph LR\n  A[甲] --> B[乙]", false));
        for arriving in [
            "graph LR",
            "graph LR\n  A[甲] --",
            "graph LR\n  A --> B\n  B --",
        ] {
            assert!(drawn(arriving, true), "{arriving}");
        }
        assert!(!drawn("not a diagram", false) && !drawn("not a diagram", true));
    }

    #[test]
    fn two_dollars_on_a_line_are_a_formula_only_when_they_look_like_one() {
        for (source, shown) in [
            (
                "Spend ($) and Revenue ($) by month",
                r"Spend (\$) and Revenue (\$) by month",
            ),
            ("Net ($) = gross ($)", r"Net (\$) = gross (\$)"),
            ("消费（$）和收入（$）", r"消费（\$）和收入（\$）"),
            (
                "**Spend ($)** or **Revenue ($)**",
                r"**Spend (\$)** or **Revenue (\$)**",
            ),
            ("It is $500 or 500$.", r"It is \$500 or 500\$."),
            ("US$a/$x$", r"US\$a/$x$"),
            ("| Cost ($) |\n|---|\n| 5 |", "| Cost (\\$) |\n|---|\n| 5 |"),
            // A formula after a price is still one.
            ("$5 for $x^2$", r"\$5 for $x^2$"),
        ] {
            assert_eq!(with_plain_dollars(source.into()), shown);
            let parts = segments(source);
            assert!(
                matches!(&parts[..], [Segment::Markdown { text, .. }] if **text == *shown),
                "{parts:?}"
            );
        }
        for kept in [
            "so $E = mc^2$, $x$, $a+b$, $f(x)$ and $\\frac{a}{b}$",
            "in $$\\text{ab}$$ words",
            "$\nx = 1\n$",
            "`echo $A or $B` and [a](https://a.example/$b$c)",
            r"\$5 and \$6",
            "    $A or $B",
        ] {
            assert_eq!(with_plain_dollars(kept.into()), kept);
        }
    }

    #[test]
    fn a_formula_still_arriving_is_held_back_and_the_words_after_a_whole_one_are_not() {
        for (source, shown) in [
            ("So:\n\n$$M = \\frac{", "So:\n\n"),
            ("So:\n\n\\[\nM", "So:\n\n"),
            ("$$", ""),
            ("So:\n\n```latex\nM = ", "So:\n\n"),
        ] {
            assert_eq!(before_open_formula(source), shown);
        }
        for whole in [
            "$$\na = b\n$$\nand then",
            "$$a$$\n\nand $5 more",
            "$$ never closed\n\nwords",
            "```sh\necho\n$$\n",
            "```latex\na = b\n```",
        ] {
            assert_eq!(before_open_formula(whole), whole);
        }
    }

    #[test]
    fn a_quote_stands_apart_unless_links_need_the_words_around_it() {
        let quotes = |source: &str| {
            let quoted = |s: &&Segment| matches!(s, Segment::Markdown { quote: true, .. });
            segments(source).iter().filter(quoted).count()
        };
        assert_eq!(quotes("See:\n\n> said\n\nso"), 1);
        assert_eq!(without_quote_marks("> a\n>\n> > b\nc"), "a\n\n> b\nc");
        assert_eq!(
            quotes("See [it][1].\n\n> said\n\n[1]: https://a.example"),
            0
        );
    }

    #[test]
    fn tables_and_display_formulas_stand_apart_from_the_prose() {
        let kinds = |source: &str| -> Vec<String> {
            segments(source)
                .iter()
                .map(|segment| match segment {
                    Segment::Markdown { text, .. } => text.trim().to_owned(),
                    Segment::Code(code) => format!("{}:{}", code.language, code.source()),
                })
                .collect()
        };
        assert_eq!(
            kinds("a\n\n| x |\n|---|\n| 1 |\n\nb"),
            ["a", "| x |\n|---|\n| 1 |", "b"]
        );
        assert_eq!(kinds("- a\n\n  | x |\n  |---|\n  | 1 |").len(), 1);
        assert_eq!(
            kinds("a\n\n$$\nx^2\n$$\nb\n\\[ y \\]"),
            ["a", "latex:x^2", "b", "latex:y"]
        );
        for prose in ["$$ x", "$$a$$ b", "$$\na\n\nb\n$$", "costs $$5$$ now"] {
            assert_eq!(kinds(prose), [prose]);
        }
        assert_eq!(kinds("```\n$$\nx\n$$\n```"), [":$$\nx\n$$"]);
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

    #[test]
    fn named_footnotes_pipe_prose_chips_raw_url_spans_and_said_vs_reply_room_work() {
        use rune::{Env, Runtime};

        // Non-digit footnotes map to sequential superscripts without fusing into prose.
        assert_eq!(
            with_plain_notes(
                "增长 20%[^source]，另见[^note]与[^source]。\n\n[^source]: 财报。\n[^note]: 附录。"
            ),
            "增长 20%¹，另见²与¹。\n\n\n¹ 财报。\n\n² 附录。"
        );
        assert_eq!(
            with_plain_notes("第一项[^1]与补充[^extra]。\n\n[^1]: 一。\n[^extra]: 二。"),
            "第一项¹与补充²。\n\n\n¹ 一。\n\n² 二。"
        );

        // Prose containing `|` still gets link chips, whereas actual tables and raw-URL labels do not.
        let file = super::super::panels::icons::FILE_TEXT.name;
        assert_eq!(
            link_mark(
                "src/main.rs:12",
                "Run `cat a | wc -l` or A | B in [main.rs](src/main.rs:12)."
            )
            .map(|i| i.name),
            Some(file)
        );
        assert_eq!(
            link_mark(
                "https://github.com/o/r/pull/12",
                "Status: pass | fail — see [PR #12](https://github.com/o/r/pull/12)"
            )
            .map(|i| i.name),
            Some("github")
        );
        assert!(
            link_mark(
                "https://github.com/o/r/pull/12",
                "See [https://github.com/o/r/pull/12](https://github.com/o/r/pull/12)"
            )
            .is_none()
        );
        assert!(link_mark("outputs/plan.md", "See [outputs/plan.md](outputs/plan.md)").is_none());
        assert!(
            link_mark(
                "outputs/plan.md",
                "Name | File\n--- | ---\nApp | [plan](outputs/plan.md)"
            )
            .is_none()
        );

        // `said` passes the narrower user bubble width (`said_room`), while `reply` passes `reply_room`.
        let k = crate::theme::kit(false);
        let cell = rune::text::measure("0", &[], super::super::code_block::mono(&k), None).0;
        let mut s = State::default();
        s.widgets.reply_room.set(500.0);
        let user_room = super::super::timeline::said_room(&s);
        assert!(user_room > 100.0 && user_room < 500.0);
        let mid_cells = (((user_room - 20.0 + 480.0) * 0.5) / cell).round() as usize;
        let snippet = format!("```rust\n{}\n```", "x".repeat(mid_cells));

        s.composer.text = snippet.clone();

        let mut user_rt = Runtime::new(
            s,
            |s, _| said(s, &s.composer.text, &crate::theme::kit(false)),
            (600.0, 200.0),
            Env::new(false, 1.0),
        );
        user_rt.frame(0.0);
        assert!(
            user_rt.find("code-wrap-0").is_some(),
            "line wider than said_room should offer wrap in user bubble"
        );

        let mut bot_state = State::default();
        bot_state.widgets.reply_room.set(500.0);
        bot_state.composer.text = snippet;
        let mut bot_rt = Runtime::new(
            bot_state,
            |s, _| {
                reply(
                    s,
                    &s.composer.text,
                    false,
                    &crate::theme::kit(false),
                    None,
                    false,
                    None,
                )
            },
            (600.0, 200.0),
            Env::new(false, 1.0),
        );
        bot_rt.frame(0.0);
        assert!(
            bot_rt.find("code-wrap-0").is_none(),
            "same line fitting inside reply_room should not offer wrap in bot reply"
        );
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
