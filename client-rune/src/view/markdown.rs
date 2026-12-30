//! Safe native Markdown with a fenced-code header and clipboard action.
use super::code_block::CodeBlock;
use super::*;
use rune_markdown::{Event, LinkType, Options, Parser, Tag, TagEnd};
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

/// How rune-kit reads a text: what is found in one here is what it draws.
const AS_DRAWN: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::TABLES_INTERRUPT_PARAGRAPH);

const SEGMENTS_CACHE_CAP: usize = 128;
const SEGMENTS_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;
const SEGMENTS_ENTRY_MAX_BYTES: usize = 1024 * 1024;
const RENDERED_CACHE_CAP: usize = 384;
const RENDERED_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
const STREAMING_RENDERED_CACHE_CAP: usize = 32;
const STREAMING_RENDERED_CACHE_MAX_BYTES: usize = 512 * 1024;
const PROSE_CACHE_CAP: usize = 128;
const PROSE_CACHE_MAX_BYTES: usize = 512 * 1024;

type ReplyHeadings = Arc<[(usize, usize, Arc<str>)]>;
type SegmentsCacheKey = (u64, usize);
type SegmentsCacheEntry = (Arc<str>, (Arc<[Segment]>, ReplyHeadings));
type StreamingSegmentsCacheEntry = (Arc<str>, Arc<[Segment]>);

fn empty_reply_headings() -> ReplyHeadings {
    static EMPTY: LazyLock<ReplyHeadings> = LazyLock::new(|| Arc::from([]));
    Arc::clone(&EMPTY)
}

fn cached_headings_for(source: &str, parsed: &[Segment]) -> ReplyHeadings {
    if source.len() >= 1200 && source.contains('#') {
        let headings: Vec<(usize, usize, Arc<str>)> = reply_headings(parsed)
            .into_iter()
            .map(|(seg, off, title)| (seg, off, Arc::<str>::from(title)))
            .collect();
        if headings.is_empty() {
            empty_reply_headings()
        } else {
            Arc::from(headings)
        }
    } else {
        empty_reply_headings()
    }
}

/// Formulas are set off the UI thread. This counts the times some finished, so that words drawn
/// while theirs was still on its way are built again.
static FORMULAS_SET: AtomicU64 = AtomicU64::new(0);
static FORMULAS: LazyLock<rune_kit::math::Client> = LazyLock::new(Default::default);
type FormulaIds = LazyLock<std::sync::Mutex<std::collections::HashSet<(u64, usize)>>>;
static FAILED_FORMULAS: FormulaIds = LazyLock::new(Default::default);
/// Formulas that have been drawn once. One of these without a picture is on its way again, in
/// another ink or size or after [`release_formulas`]; it has not failed.
static DRAWN_FORMULAS: FormulaIds = LazyLock::new(Default::default);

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
    if let Ok(mut failed) = FAILED_FORMULAS.lock() {
        failed.clear();
    }
    FORMULAS.rest();
    FORMULAS.hold();
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RenderedCacheKey {
    source_hash: u64,
    source_len: usize,
    style_hash: u64,
    typed: bool,
    arriving: bool,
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
    fn get_or_insert_entry(&mut self, source: &str) -> (Arc<[Segment]>, ReplyHeadings) {
        if source.len() > SEGMENTS_ENTRY_MAX_BYTES {
            let parsed: Arc<[Segment]> = Arc::from(segments(source));
            let headings = cached_headings_for(source, &parsed);
            return (parsed, headings);
        }
        self.0.get_or_insert_str(
            source,
            |(_, headings)| headings.iter().map(|(_, _, title)| title.len()).sum(),
            |_| {
                let parsed: Arc<[Segment]> = Arc::from(segments(source));
                let headings = cached_headings_for(source, &parsed);
                (parsed, headings)
            },
        )
    }

    fn get_or_insert(&mut self, source: &str) -> Arc<[Segment]> {
        self.get_or_insert_entry(source).0
    }
}

thread_local! {
    static SEGMENTS_CACHE: RefCell<SegmentsCache> = RefCell::new(SegmentsCache::default());
    // Dedicated 1-slot cache for in-flight streaming replies so intermediate token chunks never
    // evict settled messages from SEGMENTS_CACHE.
    static STREAMING_SEGMENTS_CACHE: RefCell<Option<(SegmentsCacheKey, StreamingSegmentsCacheEntry)>> =
        const { RefCell::new(None) };
    // Bounded cache for preprocessed prose chunks containing math, tables, or inline code so
    // settled prose before fenced code blocks skips the parser on every streaming token.
    static PROSE_CACHE: RefCell<super::StrCache<Arc<[ProsePart]>>> = RefCell::new(
        super::BoundedCache::new(PROSE_CACHE_CAP, PROSE_CACHE_MAX_BYTES),
    );
    // Bounded cache of rendered `Segment::Markdown` `El` subtrees. `rune-kit`'s internal memo
    // skips caching whenever `on_link` / `on_link_secondary` handlers are attached; caching the
    // rendered `El` here lets unchanged chat messages skip the parser and tree rebuilds.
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

fn cached_segments_and_headings_for(
    source: &str,
    streaming: bool,
) -> (Arc<[Segment]>, ReplyHeadings) {
    if !streaming {
        return SEGMENTS_CACHE.with(|cache| cache.borrow_mut().get_or_insert_entry(source));
    }
    (cached_segments_for(source, true), empty_reply_headings())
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
    if let Some(start) = formula_at.filter(|_| fence.is_some()) {
        return &source[..start];
    }
    if fence.is_none() && !source.ends_with('\n') {
        let line_start = source.rfind('\n').map_or(0, |i| i + 1);
        if let Some(rel) = open_inline_formula_offset(&source[line_start..]) {
            return &source[..line_start + rel];
        }
    }
    source
}

fn is_math_func(word: &str) -> bool {
    matches!(
        word,
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "log"
            | "ln"
            | "lg"
            | "exp"
            | "max"
            | "min"
            | "sup"
            | "inf"
            | "lim"
            | "arg"
            | "det"
            | "dim"
            | "gcd"
            | "lcm"
            | "mod"
            | "deg"
            | "ker"
            | "hom"
            | "sgn"
            | "sqrt"
            | "abs"
    )
}

fn alpha_runs(tex: &str) -> Vec<(usize, usize, &str)> {
    let mut runs = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in tex.char_indices() {
        if ch.is_alphabetic() {
            start.get_or_insert(idx);
        } else if let Some(s) = start.take() {
            runs.push((s, idx, &tex[s..idx]));
        }
    }
    if let Some(s) = start {
        runs.push((s, tex.len(), &tex[s..]));
    }
    runs
}

fn is_valid_math_word(tex: &str, end: usize, word: &str) -> bool {
    let chars = word.chars().count();
    if chars == 1 {
        return true;
    }
    if word.len() == 2
        && word.starts_with('d')
        && word.as_bytes()[1].is_ascii_alphabetic()
        && tex.contains('/')
    {
        return true;
    }
    is_math_func(word)
        || (word.len() <= 6
            && word.bytes().all(|b| b.is_ascii_alphabetic())
            && tex[end..].starts_with('('))
}

/// Whether what stands between two `$` can be a formula and not words between two prices or two
/// column names: `$x$`, `$f(x)$`, `$2x + 1$`, `$1/2$`, `$dx/dt$`, `$sin(x)$`, `$E = mc^2$`, but
/// not `($) and Revenue ($)`, `$5 or 10$`, or inline CJK text unsupported by RaTeX fonts.
fn may_be_formula(tex: &str) -> bool {
    if tex.is_empty()
        || tex.contains(cjk)
        || tex.starts_with([')', '）'])
        || tex.ends_with(['(', '（'])
        || tex.contains('\n')
        || tex.trim() != tex
    {
        return false;
    }
    if tex.contains(['=', '^', '_', '\\']) {
        return true;
    }
    let runs = alpha_runs(tex);
    if runs.is_empty() {
        return !tex.chars().any(char::is_whitespace)
            && tex.chars().any(|c| c.is_ascii_digit())
            && tex.contains(['/', '*', '±', '×', '÷'])
            && tex.chars().all(|c| {
                c.is_ascii_digit()
                    || matches!(c, '.' | '/' | '*' | '+' | '-' | '(' | ')' | '±' | '×' | '÷')
            });
    }
    if !runs
        .iter()
        .all(|&(_, end, word)| is_valid_math_word(tex, end, word))
    {
        return false;
    }
    if tex.starts_with(|c: char| c.is_ascii_digit()) {
        let digit_var = runs
            .iter()
            .any(|&(start, _, _)| tex[..start].ends_with(|c: char| c.is_ascii_digit()));
        let has_op = tex.contains(['+', '-', '*', '/', '<', '>', '±', '×', '÷', '!', '(', ')']);
        return digit_var || has_op;
    }
    true
}

fn is_cjk_inline_formula(tex: &str) -> bool {
    tex.contains(cjk)
        && !tex.starts_with([')', '）'])
        && !tex.ends_with(['(', '（'])
        && !tex.contains('\n')
        && tex.trim() == tex
        && (tex.contains(['=', '^', '_', '\\', '×', '÷', '±', '≤', '≥', '≠', '≈'])
            || tex.contains(" + ")
            || tex.contains(" - "))
}

fn humanize_cjk_tex(tex: &str) -> String {
    let mut out = String::with_capacity(tex.len());
    let mut rest = tex;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let end = tail
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(tail.len());
        let name = &tail[..end];
        rest = &tail[end..];
        let word = match name {
            "times" => "×",
            "div" => "÷",
            "pm" => "±",
            "cdot" => "·",
            "leq" | "le" => "≤",
            "geq" | "ge" => "≥",
            "neq" | "ne" => "≠",
            "approx" => "≈",
            "rightarrow" | "to" => "→",
            "leftarrow" => "←",
            "infty" => "∞",
            "left" | "right" => "",
            "" if rest.starts_with('%') => "",
            "text" | "mathrm" if rest.starts_with('{') && rest.contains('}') => {
                let close = rest.find('}').unwrap_or(rest.len() - 1);
                let words = &rest[1..close];
                rest = &rest[close + 1..];
                words
            }
            _ => {
                out.push('\\');
                name
            }
        };
        out.push_str(word);
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn open_inline_formula_offset(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let trailing_slashes = |pos: usize| {
        bytes[..pos]
            .iter()
            .rev()
            .take_while(|&&b| b == b'\\')
            .count()
    };
    let mut i = 0;
    let mut dollars = Vec::new();
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let tick_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - tick_start;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    let close_start = i;
                    while i < bytes.len() && bytes[i] == b'`' {
                        i += 1;
                    }
                    if i - close_start == ticks {
                        closed = true;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if !closed {
                return None;
            }
            continue;
        }
        if bytes[i] == b'\\'
            && trailing_slashes(i).is_multiple_of(2)
            && bytes.get(i + 1) == Some(&b'(')
        {
            let mut j = i + 2;
            let mut found_close = false;
            while j + 1 < bytes.len() {
                if bytes[j] == b'\\'
                    && trailing_slashes(j).is_multiple_of(2)
                    && bytes[j + 1] == b')'
                {
                    found_close = true;
                    i = j + 2;
                    break;
                }
                j += 1;
            }
            if !found_close {
                return Some(i);
            }
            continue;
        }
        if bytes[i] == b'$' && trailing_slashes(i).is_multiple_of(2) {
            if bytes.get(i + 1) == Some(&b'$') {
                if let Some(close_rel) = line[i + 2..].find("$$") {
                    i += 2 + close_rel + 2;
                    continue;
                }
                return Some(i);
            }
            dollars.push(i);
        }
        i += 1;
    }
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut next = 0;
    while let Some(&at) = dollars.get(next) {
        let closed = dollars.get(next + 1).is_some_and(|&end| {
            let tex = &line[at + 1..end];
            !line[..at].ends_with(word)
                && !line[end + 1..].starts_with(word)
                && (may_be_formula(tex) || is_cjk_inline_formula(tex))
        });
        if closed {
            next += 2;
        } else if next + 1 == dollars.len()
            && may_open_streaming_formula(&line[..at], &line[at + 1..])
        {
            return Some(at);
        } else {
            next += 1;
        }
    }
    None
}

fn may_open_streaming_formula(before: &str, tail: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if before.ends_with(word) {
        return false;
    }
    if tail.is_empty() {
        return true;
    }
    if tail.starts_with(char::is_whitespace) || tail.starts_with([')', '）']) {
        return false;
    }
    if tail.contains(['=', '^', '_', '\\']) {
        return true;
    }
    if tail.contains(cjk) {
        return false;
    }
    let runs = alpha_runs(tail);
    // Any completed word (not still being typed at the end of `tail`) must be valid math.
    if !runs
        .iter()
        .filter(|&&(_, end, _)| end < tail.len())
        .all(|&(_, end, w)| is_valid_math_word(tail, end, w))
    {
        return false;
    }
    if tail.starts_with(|c: char| c.is_ascii_digit()) {
        let digit_var = runs
            .iter()
            .any(|&(start, _, _)| tail[..start].ends_with(|c: char| c.is_ascii_digit()));
        let has_op = tail.contains(['+', '*', '/', '<', '>', '±', '×', '÷', '!']);
        return digit_var || has_op;
    }
    true
}

/// `source` with every single `$` that opens no formula escaped: Rune takes any two on a line for
/// one. `$$` is left alone, and so is a `$` on a line of its own, which opens a block. Inline CJK
/// formulas (`$...$`) are converted to clean inline prose because RaTeX math fonts carry no CJK.
fn with_plain_dollars(mut source: String) -> String {
    if !source.contains('$') {
        return source;
    }
    let (mut dollars, mut code) = (Vec::new(), false);
    for (event, range) in Parser::new_ext(&source, AS_DRAWN).into_offset_iter() {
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
    enum Edit {
        Escape(usize),
        Replace(std::ops::Range<usize>, String),
    }
    let (mut edits, mut next) = (Vec::new(), 0);
    while let Some(&at) = dollars.get(next) {
        let boundary = |end: usize| {
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            !source[..at].ends_with(word) && !source[end + 1..].starts_with(word)
        };
        if let Some(&end) = dollars.get(next + 1)
            && boundary(end)
        {
            let tex = &source[at + 1..end];
            if may_be_formula(tex) {
                next += 2;
                continue;
            }
            if is_cjk_inline_formula(tex) {
                edits.push(Edit::Replace(at..end + 1, humanize_cjk_tex(tex)));
                next += 2;
                continue;
            }
        }
        edits.push(Edit::Escape(at));
        next += 1;
    }
    for edit in edits.into_iter().rev() {
        match edit {
            Edit::Escape(at) => source.insert(at, '\\'),
            Edit::Replace(range, text) => source.replace_range(range, &text),
        }
    }
    source
}

/// A footnote as the page would print it: its number raised where it is called, and before the
/// note itself. rune-kit draws no footnotes and reads one as a link to its first word.
fn with_plain_notes(source: &str) -> std::borrow::Cow<'_, str> {
    if !source.contains("[^") {
        return source.into();
    }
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
    let mut def_start: Option<usize> = None;
    let mut def_ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut fence_ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let options = AS_DRAWN | Options::ENABLE_FOOTNOTES;
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::FootnoteReference(label) => {
                if is_digits(&label)
                    && let Ok(n) = label.parse::<usize>()
                {
                    used_numbers.insert(n);
                }
                hits.push((range, label.into_owned(), false));
            }
            Event::Start(Tag::FootnoteDefinition(label)) => {
                if is_digits(&label)
                    && let Ok(n) = label.parse::<usize>()
                {
                    used_numbers.insert(n);
                }
                def_start = Some(range.start);
                if let Some(rel) = source[range.clone()].find("]:") {
                    hits.push((range.start..range.start + rel + 2, label.into_owned(), true));
                }
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                if let Some(start) = def_start.take() {
                    def_ranges.push(start..range.end);
                }
            }
            Event::Start(Tag::CodeBlock(_)) => fence_ranges.push(range),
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
    let mut edits: Vec<(std::ops::Range<usize>, String)> = hits
        .into_iter()
        .map(|(range, label, is_def)| {
            let raised = mark(&label);
            let words = if is_def {
                let line_start = source[..range.start].rfind('\n').map_or(0, |i| i + 1);
                let before = &source[line_start..range.start];
                let quote_prefix = if before.trim_start().starts_with('>') {
                    before
                } else {
                    ""
                };
                let after = &source[range.end..];
                let sep = if after.is_empty() || after.starts_with([' ', '\t', '\n', '\r']) {
                    ""
                } else {
                    " "
                };
                format!("\n{quote_prefix}{raised}{sep}")
            } else {
                raised
            };
            (range, words)
        })
        .collect();
    // Dedent up to 4 spaces on non-code continuation lines inside footnote definitions so
    // multi-paragraph notes do not turn into 4-space indented code blocks.
    for def in def_ranges {
        let Some(first_nl) = source[def.clone()].find('\n') else {
            continue;
        };
        let mut offset = def.start + first_nl + 1;
        while offset < def.end {
            let line = source[offset..def.end]
                .split_inclusive('\n')
                .next()
                .unwrap_or("");
            let line_end = offset + line.len();
            let in_code = fence_ranges
                .iter()
                .any(|r| offset >= r.start && offset < r.end);
            if !in_code {
                let mut base = offset;
                let trimmed = line.trim_start_matches(' ');
                if let Some(after_gt) = trimmed.strip_prefix('>') {
                    let gt_pos = offset + (line.len() - trimmed.len()) + 1;
                    base = if after_gt.starts_with(' ') {
                        gt_pos + 1
                    } else {
                        gt_pos
                    };
                }
                let spaces = source[base..line_end]
                    .bytes()
                    .take(4)
                    .take_while(|&b| b == b' ')
                    .count();
                if spaces >= 2 {
                    edits.push((base..base + spaces, String::new()));
                }
            }
            offset = line_end;
        }
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = source.to_owned();
    for (range, words) in edits.into_iter().rev() {
        out.replace_range(range, &words);
    }
    out.into()
}

fn escape_link_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for ch in label.chars() {
        if matches!(ch, '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn image_fallback_label(dest_url: &str) -> String {
    let trimmed = dest_url.trim();
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let cleaned = without_query.trim_end_matches(['/', '\\']);
    let last_seg = cleaned.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let candidate =
        if !last_seg.is_empty() && !last_seg.contains(':') && last_seg != "." && last_seg != ".." {
            last_seg.to_owned()
        } else if let Ok(parsed) = url::Url::parse(trimmed)
            && let Some(host) = parsed.host_str()
        {
            host.strip_prefix("www.").unwrap_or(host).to_owned()
        } else if !trimmed.is_empty() {
            trimmed.to_owned()
        } else {
            tr("图片")
        };
    if candidate == trimmed
        && let Some((stem, ext)) = candidate.rsplit_once('.')
        && !stem.is_empty()
        && (1..=8).contains(&ext.len())
    {
        return stem.to_owned();
    }
    candidate
}

/// Rewrites Markdown images `![alt](url)` in prose into clickable links `[label](url)` so remote
/// images open cleanly as links/chips and local workspace image paths open in `image_region`.
fn with_images_as_links(prose: String) -> String {
    if !prose.contains("![") {
        return prose;
    }
    let mut link_depth = 0usize;
    let mut active_image: Option<(std::ops::Range<usize>, String, String, bool)> = None;
    let mut image_depth = 0usize;
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (event, range) in Parser::new_ext(&prose, AS_DRAWN).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { .. }) if active_image.is_none() => {
                link_depth += 1;
            }
            Event::End(TagEnd::Link) if active_image.is_none() => {
                link_depth = link_depth.saturating_sub(1);
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if image_depth == 0 {
                    active_image =
                        Some((range, dest_url.into_owned(), String::new(), link_depth > 0));
                }
                image_depth += 1;
            }
            Event::End(TagEnd::Image) => {
                image_depth = image_depth.saturating_sub(1);
                if image_depth == 0
                    && let Some((img_range, dest_url, alt, inside_link)) = active_image.take()
                {
                    let alt_clean = alt.split_whitespace().collect::<Vec<_>>().join(" ");
                    let label = if alt_clean.is_empty() {
                        image_fallback_label(&dest_url)
                    } else {
                        alt_clean
                    };
                    let escaped_label = escape_link_label(&label);
                    let dest = dest_url.trim();
                    let replacement = if inside_link || dest.is_empty() {
                        escaped_label
                    } else if dest.contains(char::is_whitespace) || dest.contains(['(', ')']) {
                        format!("[{escaped_label}](<{dest}>)")
                    } else {
                        format!("[{escaped_label}]({dest})")
                    };
                    edits.push((img_range, replacement));
                }
            }
            Event::Text(part) | Event::Code(part) => {
                if let Some((_, _, alt, _)) = active_image.as_mut() {
                    alt.push_str(&part);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, _, alt, _)) = active_image.as_mut() {
                    alt.push(' ');
                }
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return prose;
    }
    let mut out = prose;
    for (range, replacement) in edits.into_iter().rev() {
        out.replace_range(range, &replacement);
    }
    out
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

/// Parses one prose chunk in a single pass: splits top-level tables and quotes and inserts
/// zero-width breaks around inline code spans.
fn parse_prose_parts(prose: String) -> Vec<ProsePart> {
    let prose = with_images_as_links(with_plain_dollars(prose));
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
    let mut depth = 0usize;
    let mut labels: Vec<bool> = Vec::new();
    let mut code_cuts: Vec<usize> = Vec::new();
    let mut top_blocks: Vec<(std::ops::Range<usize>, bool)> = Vec::new();
    let mut active_table: Option<std::ops::Range<usize>> = None;
    let mut nested_table_starts: Vec<usize> = Vec::new();

    let parser = Parser::new_ext(&prose, AS_DRAWN);
    // `[words][1]` finds its address only within its own part, so prose with such links keeps
    // what it quotes.
    let linked = !parser.reference_definitions().is_empty();
    for (event, range) in parser.into_offset_iter() {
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
        let final_text = insert_zwsp(part, local_cuts, start);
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
    if !prose.contains(['$', '|', '`']) && !prose.contains("![") && !may_quote(&prose) {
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
    for (index, segment) in parsed.iter().enumerate() {
        if strip_cat_actions
            && let Segment::Code(code) = segment
            && code.language == super::cat_actions::FENCE
        {
            continue;
        }
        body = body.child(match segment {
            Segment::Markdown {
                text: source,
                has_table,
                quote,
                ..
            } => {
                let unquoted = (*quote).then(|| without_quote_marks(source));
                let md_base = unquoted.as_deref().unwrap_or(source);
                let normalized = if *has_table {
                    normalize_markdown_tables(md_base)
                } else {
                    std::borrow::Cow::Borrowed(md_base)
                };
                let md_src = normalized.as_ref();
                let on_link = on_link.clone();
                let mut built = Markdown::new(md_src)
                    .streaming(streaming && index + 1 == parsed.len())
                    .selectable(true)
                    .link_targets(|url| !is_tone_url(url))
                    .highlights(collect_tone_highlights(k, md_src))
                    .on_link_tx(move |s: &mut S, url, tx| on_link(s, url.to_owned(), tx))
                    .render(&style);
                if md_src.contains("[~]") {
                    patch_in_progress_task_marks(&mut built, k);
                }
                if *quote {
                    crate::theme::inset(k).px(12.0).py(8.0).child(built)
                } else {
                    built
                }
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
        .tidy_breaks(true)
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
        // Every cell starts at the left, matching card tables without mutating cell Markdown.
        .table_column_align(false)
        // Short cells stay on one line and the long ones wrap.
        .table_shrink(rune_kit::markdown::TableShrink::WidestFirst)
        .inline_code_bg(well)
        .inline_code_font(
            if doc { 0.88 } else { 0.9 },
            if doc { 500.0 } else { 400.0 },
        )
        .inline_code_pad(if doc { 6.0 } else { 2.0 })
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

/// Pre-indexes chip-eligible links in a reply segment in a single pass so the renderer resolves
/// each link pill in O(1) instead of reparsing the segment per link.
fn collect_link_marks(source: &str) -> HashMap<String, &'static rune::Icon> {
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

    for (event, range) in Parser::new_ext(source, AS_DRAWN).into_offset_iter() {
        match event {
            Event::Start(Tag::Table(_)) => in_table += 1,
            Event::End(TagEnd::Table) => in_table = in_table.saturating_sub(1),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                link_depth += 1;
                let url = dest_url.into_owned();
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
                    bare_texts.push(part.into_owned());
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

fn is_tone_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("tone:"))
}

/// What a reply's coloured words mean, never a colour of the Bot's own: each ink here reads on
/// every ground of every theme. Any other name leaves the words as they are.
fn tone_ink(k: &Kit, name: &str) -> Option<Color> {
    let lower = name.trim().to_ascii_lowercase();
    Some(match lower.as_str() {
        "accent" => k.c.text_accent,
        "success" => k.c.success.fg,
        "warning" => k.c.warning.fg,
        "danger" => crate::theme::danger(k),
        "info" => k.c.info.fg,
        "muted" => k.c.text_muted,
        _ => return None,
    })
}

fn collect_tone_highlights(
    k: &Kit,
    md_src: &str,
) -> Vec<(std::ops::Range<usize>, rune_kit::markdown::Highlight)> {
    let mut out: Vec<(std::ops::Range<usize>, rune_kit::markdown::Highlight)> =
        genmubot_widget::reply::tones(md_src)
            .into_iter()
            .filter_map(|tone| {
                let look = rune_kit::markdown::Highlight::new().bg(Color::TRANSPARENT);
                Some((tone.words, look.fg(tone_ink(k, tone.name)?)))
            })
            .collect();
    let has_mixed_case = md_src
        .as_bytes()
        .windows(5)
        .any(|w| w.eq_ignore_ascii_case(b"tone:") && w != b"tone:");
    if !has_mixed_case {
        return out;
    }
    let mut active_fg: Option<Color> = None;
    let mut span_range: Option<std::ops::Range<usize>> = None;
    for (event, range) in Parser::new_ext(md_src, AS_DRAWN).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) if is_tone_url(&dest_url) => {
                if !dest_url.starts_with("tone:") {
                    active_fg = tone_ink(k, &dest_url[5..]);
                    span_range = None;
                }
            }
            Event::End(TagEnd::Link) => {
                if let (Some(fg), Some(span)) = (active_fg.take(), span_range.take()) {
                    let look = rune_kit::markdown::Highlight::new()
                        .bg(Color::TRANSPARENT)
                        .fg(fg);
                    out.push((span, look));
                }
            }
            Event::Text(_) | Event::Code(_) if active_fg.is_some() => {
                span_range = Some(match span_range.take() {
                    Some(prev) => prev.start..range.end,
                    None => range,
                });
            }
            _ => {}
        }
    }
    out
}

fn patch_in_progress_task_marks(node: &mut El, k: &Kit) {
    if node.key.as_deref() == Some("control")
        && node
            .children
            .first()
            .is_some_and(|c| c.key.as_deref() == Some("active"))
    {
        use std::f32::consts::{FRAC_PI_2, PI, TAU};
        const D: f32 = 16.0;
        let ink = k.c.text_accent;
        let arc_pts = |r: f32, to: f32| -> Vec<[f32; 2]> {
            const STEPS: usize = 24;
            (0..=STEPS)
                .map(|i| {
                    let a = -FRAC_PI_2 + to * (i as f32 / STEPS as f32);
                    [D * 0.5 + r * a.cos(), D * 0.5 + r * a.sin()]
                })
                .collect()
        };
        let shape = rune::Shape::new()
            .view_box(D, D)
            .stroke_with(arc_pts(6.75, TAU), true, 1.5, rune::LineCap::Round, ink)
            .fill(arc_pts(4.0, PI), ink);
        let cleared = std::mem::replace(node, el())
            .role("img")
            .border(0.0, Color::TRANSPARENT)
            .fill(Color::TRANSPARENT);
        *node = cleared;
        node.children = vec![rune::canvas(shape).key("active").size(D, D).a11y_hidden()];
        return;
    }
    for child in &mut node.children {
        patch_in_progress_task_marks(child, k);
    }
}

fn split_pipe_cells(line: &str) -> Option<Vec<&str>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = if inner.ends_with('|') && !inner.ends_with("\\|") {
        &inner[..inner.len() - 1]
    } else {
        inner
    };
    let bytes = inner.as_bytes();
    let mut cells = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut in_ticks = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let t0 = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let count = i - t0;
            if in_ticks == 0 {
                in_ticks = count;
            } else if in_ticks == count {
                in_ticks = 0;
            }
            continue;
        }
        if in_ticks == 0 && bytes[i] == b'|' {
            let slashes = i - inner[..i].trim_end_matches('\\').len();
            if slashes % 2 == 0 {
                cells.push(&inner[start..i]);
                start = i + 1;
            }
        }
        i += 1;
    }
    cells.push(&inner[start..]);
    Some(cells)
}

fn is_delimiter_row(cells: &[&str], raw_line: &str) -> bool {
    raw_line.contains('|')
        && !cells.is_empty()
        && cells.iter().all(|cell| {
            let c = cell.trim().trim_matches(':');
            !c.is_empty() && c.bytes().all(|b| b == b'-')
        })
}

fn fallback_table_header(col: usize, col_count: usize, body_rows: &[Vec<&str>]) -> String {
    if col == 0 && col_count > 1 {
        return tr("名称");
    }
    let mut non_empty = 0usize;
    let mut currency = 0usize;
    let mut numeric = 0usize;
    for row in body_rows {
        let Some(raw) = row.get(col).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        non_empty += 1;
        let value = raw
            .trim_matches(['*', '_', '`'])
            .trim_start_matches(['+', '-', '−', ' ', '\\']);
        let amount = value.trim_matches(['$', '¥', '￥', '€', '£', '₩', '₹', '元']);
        let number = |s: &str| {
            s.chars().any(|c| c.is_ascii_digit())
                && s.chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ' '))
        };
        if amount != value && number(amount.trim_start_matches(['+', '-', '−', ' '])) {
            currency += 1;
        } else if number(value.trim_end_matches('%')) {
            numeric += 1;
        }
    }
    if non_empty > 0 && currency == non_empty {
        tr("金额")
    } else if non_empty > 0 && numeric == non_empty {
        tr("数值")
    } else if col == 0 {
        tr("内容")
    } else {
        tr("说明")
    }
}

/// Fills blank table header cells with localized fallback names and pads empty/trailing body cells
/// with U+200B so `rune_kit` draws unbroken vertical column rules across every row.
fn normalize_markdown_tables(source: &str) -> std::borrow::Cow<'_, str> {
    if !source.contains('|') {
        return std::borrow::Cow::Borrowed(source);
    }
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    if lines.len() < 2 {
        return std::borrow::Cow::Borrowed(source);
    }
    let mut changed = false;
    let mut out = String::with_capacity(source.len() + 32);
    let mut idx = 0usize;
    let mut fence: Option<(char, usize)> = None;
    while idx < lines.len() {
        let line = lines[idx];
        if let Some(open) = fence {
            if fence_closes(line, open) {
                fence = None;
            }
            out.push_str(line);
            idx += 1;
            continue;
        }
        if let Some(open) = fence_opens(line) {
            fence = Some(open);
            out.push_str(line);
            idx += 1;
            continue;
        }
        if idx + 1 < lines.len()
            && let (Some(head_cells), Some(delim_cells)) =
                (split_pipe_cells(line), split_pipe_cells(lines[idx + 1]))
            && is_delimiter_row(&delim_cells, lines[idx + 1])
            && head_cells.len() == delim_cells.len()
        {
            let col_count = delim_cells.len();
            let mut end = idx + 2;
            let mut body_rows: Vec<(Vec<&str>, bool)> = Vec::new();
            while end < lines.len() {
                let row_line = lines[end];
                if row_line.trim().is_empty() || fence_opens(row_line).is_some() {
                    break;
                }
                let Some(cells) = split_pipe_cells(row_line) else {
                    break;
                };
                if !row_line.contains('|') {
                    break;
                }
                body_rows.push((cells, row_line.ends_with('\n')));
                end += 1;
            }
            let raw_only: Vec<Vec<&str>> = body_rows.iter().map(|(r, _)| r.clone()).collect();
            let needs_head_fix = head_cells.iter().any(|c| c.trim().is_empty());
            let needs_body_fix = body_rows.iter().any(|(r, _)| {
                r.len() < col_count || r.iter().take(col_count).any(|c| c.trim().is_empty())
            });
            if needs_head_fix || needs_body_fix {
                changed = true;
                let head_nl = if line.ends_with('\n') { "\n" } else { "" };
                let lead = &line[..line.len() - line.trim_start().len()];
                out.push_str(lead);
                out.push('|');
                for (c, raw_cell) in head_cells.iter().enumerate() {
                    let trimmed = raw_cell.trim();
                    let label = if trimmed.is_empty() {
                        fallback_table_header(c, col_count, &raw_only)
                    } else {
                        trimmed.to_owned()
                    };
                    out.push(' ');
                    out.push_str(&label);
                    out.push_str(" |");
                }
                out.push_str(head_nl);
                out.push_str(lines[idx + 1]);
                for (row_cells, has_nl) in &body_rows {
                    out.push_str(lead);
                    out.push('|');
                    for c in 0..col_count {
                        let trimmed = row_cells.get(c).map(|s| s.trim()).unwrap_or("");
                        out.push(' ');
                        if trimmed.is_empty() {
                            out.push('\u{200b}');
                        } else {
                            out.push_str(trimmed);
                        }
                        out.push_str(" |");
                    }
                    if *has_nl {
                        out.push('\n');
                    }
                }
                idx = end;
                continue;
            }
        }
        out.push_str(line);
        idx += 1;
    }
    if changed {
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(source)
    }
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

/// A heading's words as it is drawn, from what is written after its `#`s.
fn clean_heading_title(raw: &str) -> String {
    let unescaped = raw.trim().replace('\u{200b}', "").replace(r"\$", "$");
    let mut out = String::with_capacity(unescaped.len());
    for event in Parser::new_ext(&format!("# {unescaped}"), AS_DRAWN) {
        match event {
            Event::Text(part) | Event::Code(part) => out.push_str(&part),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => {}
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        unescaped
    } else {
        trimmed.to_owned()
    }
}

/// Offsets for Rune block keys are local to each non-quoted prose segment. Fenced code and
/// blockquotes have their own segments.
fn reply_headings(segments: &[Segment]) -> Vec<(usize, usize, String)> {
    let mut items = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        let Segment::Markdown {
            text: source,
            quote: false,
            ..
        } = segment
        else {
            continue;
        };
        let mut offset = 0;
        let mut fence = None;
        for line in source.split_inclusive('\n') {
            if let Some(open) = fence {
                if fence_closes(line, open) {
                    fence = None;
                }
                offset += line.len();
                continue;
            }
            if let Some(open) = fence_opens(line) {
                fence = Some(open);
                offset += line.len();
                continue;
            }
            let (start, indent) = spaced(line);
            if indent <= 3
                && let Some(title) = start
                    .strip_prefix("# ")
                    .or_else(|| start.strip_prefix("## "))
                    .or_else(|| start.strip_prefix("### "))
                && !title.trim().is_empty()
            {
                let cleaned = clean_heading_title(title);
                if !cleaned.is_empty() {
                    items.push((index, offset, cleaned));
                }
            }
            offset += line.len();
        }
    }
    items
}

/// Whether this part is a table and not words with one inside, as a list or a quote may have.
fn starts_with_table(source: &str) -> bool {
    matches!(
        Parser::new_ext(source, AS_DRAWN).next(),
        Some(Event::Start(Tag::Table(_)))
    )
}

/// The width a table needs before it reads badly: every column keeps short cells up to four
/// characters whole, while longer words and addresses wrap inside the bubble instead of forcing
/// horizontal scroll on narrow screens.
fn table_needs(source: &str, face: rune::TextStyle) -> f32 {
    let wide = |words: &str| rune::text::measure(words, &[], face, None).0;
    let floor = face.size * 4.0;
    let is_break = |c: char| {
        c.is_whitespace() || cjk(c) || matches!(c, '/' | '\\' | '-' | '_' | '.' | '?' | '&' | '=')
    };
    let mut columns: Vec<f32> = Vec::new();
    let (mut column, mut words, mut code, mut needs) = (0, String::new(), 0.0, 0.0_f32);
    for event in Parser::new_ext(source, AS_DRAWN) {
        match event {
            Event::Start(Tag::Table(align)) => columns = vec![0.0; align.len()],
            Event::Start(Tag::TableHead | Tag::TableRow) => column = 0,
            Event::Start(Tag::TableCell) => (words, code) = (String::new(), 0.0),
            Event::Text(part) => words.push_str(&part),
            Event::SoftBreak | Event::HardBreak | Event::Html(_) => words.push(' '),
            Event::Code(part) => {
                words.push_str(&part);
                code = 10.0;
            }
            Event::End(TagEnd::TableCell) => {
                let clean_cell = words.trim().trim_matches('\u{200b}');
                let base = if clean_cell.is_empty() {
                    0.0
                } else {
                    (wide(clean_cell) + code).min(floor)
                };
                // Natural prose words (including long German/Russian compounds) and URLs/paths
                // wrap inside the 4-character floor; truly unbreakable blobs (> 40 contiguous
                // chars with no punctuation or spaces, such as hashes) scroll the table sideways.
                let widest = clean_cell
                    .split(is_break)
                    .map(|tok| {
                        let tok = tok.trim_matches('\u{200b}');
                        if tok.chars().count() > 40 {
                            wide(tok) + code
                        } else {
                            (wide(tok) + code).min(floor)
                        }
                    })
                    .fold(base, f32::max);
                if let Some(width) = columns.get_mut(column) {
                    // The padding, and the rule beside the column.
                    *width = width.max(widest.ceil() + 25.0);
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
    const MAX_HEIGHT: f32 = 360.0;
    let max_h = MAX_HEIGHT - 2.0 * PAD;
    let lines = match source.rfind('\n') {
        Some(end) if arriving => &source[..end],
        _ => source,
    };
    let room = if room > 0.0 {
        (room - 2.0 * PAD).max(0.0)
    } else {
        640.0
    };
    let Some(mut drawn) = rune_kit::mermaid::drawing(lines, style, room) else {
        return (arriving && rune_kit::mermaid::may_draw(lines)).then(el);
    };
    if drawn.size[1] > max_h && drawn.size[1] > 0.0 {
        let cap_w = (drawn.size[0] * (max_h / drawn.size[1])).min(room);
        let uncapped = style.clone().diagram_min_scale(0.0);
        if let Some(shrunk) = rune_kit::mermaid::drawing(lines, &uncapped, cap_w) {
            drawn = shrunk;
        }
    }
    let (picture, drawn_w) = if drawn.size[1] > max_h && drawn.size[1] > 0.0 {
        let fit = max_h / drawn.size[1];
        let fit_w = drawn.size[0] * fit;
        (
            el().size(fit_w, max_h)
                .child(drawn.el.origin(0.0, 0.0).scale(fit)),
            fit_w,
        )
    } else {
        (drawn.el, drawn.size[0])
    };
    let wide = drawn_w > room;
    let block = crate::theme::inset(k).padding(PAD);
    let block = if wide {
        block.child(row().min_w(0.0).scroll_x().child(picture))
    } else {
        block.items_center().child(picture)
    };
    let menu_source = source.to_owned();
    let block = block.on_secondary_press(move |s: &mut State, at, _| {
        super::context_menu::open(
            s,
            super::context_menu::Target::Code(menu_source.clone()),
            at,
        )
    });
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let block = {
        let source = source.to_owned();
        let zoom_label = tr("放大预览");
        super::icon_key::keeps_typing(block, super::quota::PHONE)
            .role("button")
            .label(zoom_label.clone())
            .help(zoom_label)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .hover(crate::theme::hover_fill(k))
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut State| super::code_block::open_diagram(s, source.clone()))
    };
    Some(block)
}

#[allow(clippy::too_many_arguments)]
fn render_block_formula<F: Fn(El) -> El>(
    s: &State,
    k: &Kit,
    style: &rune_kit::markdown::MarkdownStyle,
    code: &CodeBlock,
    message_key: Option<&str>,
    streaming: bool,
    room: f32,
    whole_width: F,
) -> El {
    let raw = code.source().trim();
    if raw.is_empty() || raw.len() > 16 * 1024 {
        return code.markdown(s, k, message_key, streaming, room);
    }
    let id = (crate::fnv1a_64(raw.as_bytes()), raw.len());
    if FAILED_FORMULAS
        .lock()
        .is_ok_and(|failed| failed.contains(&id))
    {
        return code.markdown(s, k, message_key, streaming, room);
    }
    let tex = format!("```latex\n{}\n```", code.source());
    let formula_style = style
        .clone()
        .code_block(Color::TRANSPARENT, Color::TRANSPARENT);
    let formula_style = if room > 0.0 {
        formula_style.text_width((room - 24.0).max(0.0))
    } else {
        formula_style
    };
    let probe_key = format!("math-block:{:016x}:{}", id.0, id.1);
    let fell_through = std::rc::Rc::new(std::cell::Cell::new(false));
    let fell_flag = std::rc::Rc::clone(&fell_through);
    let ver_before = rune_kit::math::version(&probe_key);
    let set = rune_kit::math::collect(&probe_key, || {
        // Attach a no-op `on_link` so `Markdown::render` evaluates synchronously inside `collect`
        // instead of deferring `poll_or_enqueue` behind `rune::memo::cached`.
        Markdown::new(&tex)
            .scroll_wide(true)
            .selectable(true)
            .on_link(|_: &mut State, _: &str| {})
            .fence_placeholder("latex", move |_src, _style| {
                fell_flag.set(true);
                Some(el())
            })
            .render(&formula_style)
    });
    if !fell_through.get() {
        if let Ok(mut drawn) = DRAWN_FORMULAS.lock() {
            drawn.insert(id);
        }
        return whole_width(crate::theme::inset(k).px(12.0).py(4.0).child(set));
    }
    let done = ver_before > 0 || rune_kit::math::version(&probe_key) > 0;
    // Known limit: the first drawing of a formula, restyled before it is done, still counts as
    // failed until `release_formulas`; the library would have to say pending or failed to tell
    // them apart.
    if done && !DRAWN_FORMULAS.lock().is_ok_and(|drawn| drawn.contains(&id)) {
        if let Ok(mut failed) = FAILED_FORMULAS.lock() {
            if failed.len() >= 256 {
                failed.clear();
            }
            failed.insert(id);
        }
        return code.markdown(s, k, message_key, streaming, room);
    }
    whole_width(crate::theme::inset(k).min_h(36.0))
}

fn draw(s: &State, source: &str, streaming: bool, size: f32, k: &Kit, prose: Prose<'_>) -> El {
    let _ = poll_formulas();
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
    let (parsed, headings) = cached_segments_and_headings_for(source, streaming);
    let mut marks = HashMap::<usize, Vec<(usize, String)>>::new();
    if !streaming
        && let Some(id) = message_key
        && headings.len() >= 2
    {
        let key = format!("outline-{}-{id}", s.draft_key());
        let open = s.edits.contains_key(&key);
        let mut outline = col().w_full().gap(4.0).child(
            super::quiet_disclosure(k, key.clone(), tr("目录"), open)
                .self_start()
                .on_press(move |s: &mut State| {
                    s.toggle_edit_flag(&key);
                }),
        );
        let mut toc_rows = crate::theme::inset(k).padding(4.0);
        for (i, (segment, offset, title)) in headings.iter().enumerate() {
            let target = format!("section-{id}-{i}");
            marks
                .entry(*segment)
                .or_default()
                .push((*offset, target.clone()));
            if open {
                toc_rows = toc_rows.child(
                    super::list_row::pressable(k, false)
                        .key(format!("jump-{target}"))
                        .label(title.as_ref())
                        .min_h(28.0)
                        .child(
                            text(title.as_ref())
                                .font(font(k, 13.0, 500.0))
                                .color(k.c.text_accent)
                                .max_lines(1)
                                .truncate()
                                .min_w(0.0),
                        )
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                            tx.scroll_key_to(target.clone(), 8.0)
                        }),
                );
            }
        }
        if open {
            outline = outline.child(toc_rows);
        }
        body = body.child(outline);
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
                let in_bubble = reply || typed;
                let quote = *quote && in_bubble;
                // Words with a block after them have settled, though the reply goes on.
                let arriving = streaming && index + 1 == parsed.len();
                let reveal = reveal && arriving;
                let segment_room = if quote && room > 0.0 {
                    (room - 24.0).max(0.0)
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
                let table_room = if *has_table { segment_room } else { 0.0 };
                let seg_style_hash = if *has_table {
                    style_hash ^ hash_str(&tr("名称"))
                } else {
                    style_hash
                };
                let cache_key = RenderedCacheKey {
                    source_hash: *source_hash,
                    source_len: source.len(),
                    style_hash: seg_style_hash,
                    typed,
                    arriving,
                    reveal,
                    from_hash,
                    block_keys_hash,
                    room: table_room.to_bits(),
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
                    let normalized = if *has_table && !typed {
                        normalize_markdown_tables(source)
                    } else {
                        std::borrow::Cow::Borrowed(source)
                    };
                    let source = normalized.as_ref();
                    let hard_breaks;
                    let md_src = if typed && source.contains('\n') {
                        // Two spaces before a line's end are Markdown's hard break.
                        hard_breaks = source.replace('\n', "  \n");
                        hard_breaks.as_str()
                    } else {
                        source
                    };
                    let needs = if table_room > 0.0 {
                        table_needs(source, crate::theme::tnum(font(k, TABLE_SIZE, 600.0)))
                    } else {
                        0.0
                    };
                    let wide = table_room > 0.0 && needs > table_room;
                    // A table inside a list or a quote is pulled by itself, so that the words
                    // around it still wrap in the bubble.
                    let alone = wide && !quote && starts_with_table(source);
                    let mut style = style.clone();
                    if wide && !alone {
                        style = style.text_width(needs);
                    } else if alone {
                        // Its frame stays put around the rows that move: see below.
                        style =
                            style.table_frame(crate::theme::inset_fill(k), Color::TRANSPARENT, 0.0);
                    } else if table_room > 0.0 {
                        style = style.table_min_column(TABLE_SIZE * 4.0);
                    }
                    // Paint the incoming suffix in graphemes, including unspaced CJK and
                    // joined emoji. Layout and selection always see the entire message.
                    let md = Markdown::borrowed().streaming(arriving);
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
                        .link_pill_key((seg_style_hash, *source_hash))
                    } else {
                        md
                    };
                    let mut built = md
                        .link_targets(|url| !is_tone_url(url))
                        .highlights(if typed {
                            Vec::new()
                        } else {
                            collect_tone_highlights(k, md_src)
                        })
                        // Code in a list or a quote keeps wrapping.
                        .scroll_wide(wide && !alone)
                        .wrap_code(in_bubble)
                        // An address longer than the bubble breaks inside itself.
                        .wrap_anywhere(!wide)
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
                    if !typed && md_src.contains("[~]") {
                        patch_in_progress_task_marks(&mut built, k);
                    }
                    // A table that needs more than the bubble has keeps the width it needs and
                    // is pulled sideways: by the wheel, a finger, or the bar along its foot,
                    // which is always there to say that more lies to the side.
                    let built = if alone {
                        use rune_kit::ScrollBar;
                        let bar = rune_kit::ScrollBarStyle::table_overlay(
                            crate::theme::control_line(k, k.c.text_muted.alpha(0.28)),
                            crate::theme::accent_line(k, k.c.bg_accent),
                        )
                        .horizontal()
                        .always_visible();
                        col()
                            .w_full()
                            .radius(crate::theme::radius::SM)
                            .clip_rounded(crate::theme::radius::SM)
                            .border(0.5, crate::theme::separator(k))
                            // The bar has a lane of its own under the last row.
                            .fill(crate::theme::inset_fill(k))
                            .child(
                                col()
                                    .key("wide-table")
                                    .w_full()
                                    .scroll_x()
                                    .scroll_edge_fade(24.0)
                                    .child(
                                        // It has to be pulled anyway, so its cells are not
                                        // squeezed to the least they need: it is as wide as
                                        // its words ask, up to twice the bubble.
                                        col()
                                            .min_w(needs)
                                            .max_w((table_room * 2.0).max(needs))
                                            .pb(8.0)
                                            .child(built),
                                    )
                                    .scroll_bar_styled(bar),
                            )
                    } else {
                        built
                    };
                    render_cache.with(|cache| {
                        cache
                            .borrow_mut()
                            .insert(cache_key, written, from, block_keys, &built);
                    });
                    built
                };
                if quote {
                    let quoted = crate::theme::inset(k).px(12.0).py(8.0).child(words);
                    if *has_table {
                        whole_width(quoted)
                    } else {
                        quoted
                    }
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
                    crate::theme::inset(k)
                        .px(12.0)
                        .py(8.0)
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
                render_block_formula(
                    s,
                    k,
                    &style,
                    code,
                    message_key,
                    streaming,
                    room,
                    whole_width,
                )
            }
            Segment::Code(code)
                if code.language.eq_ignore_ascii_case("mermaid")
                    || code.language.eq_ignore_ascii_case("mmd") =>
            {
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

        let long_doc = format!(
            "# First Section\n\n{}\n\n## Second `Code` Section\n\n{}",
            "Paragraph body text. ".repeat(40),
            "More details follow here. ".repeat(30),
        );
        assert!(long_doc.len() >= 1200);
        let (_, headings_a) = cache.get_or_insert_entry(&long_doc);
        let (_, headings_b) = cache.get_or_insert_entry(&long_doc);
        assert!(Arc::ptr_eq(&headings_a, &headings_b));
        assert_eq!(headings_a.len(), 2);
        assert_eq!(headings_a[0].2.as_ref(), "First Section");
        assert_eq!(headings_a[1].2.as_ref(), "Second Code Section");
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
        // Long German/Russian words and URLs cap at the 4-char floor so narrow bubbles wrap,
        // while unbreakable >40-char blobs still trigger horizontal table scroll.
        assert!(needs("Verantwortlichkeiten") <= 15.0 * 4.0 + 28.0);
        assert!(needs("https://github.com/genmuon/genmubot/pull/29/files") <= 15.0 * 4.0 + 28.0);
        assert!(needs(&"x".repeat(80)) > 400.0);
    }

    #[test]
    fn blank_headers_match_whole_values() {
        for (value, header) in [
            ("单元测试", "说明"),
            ("第 2 单元", "说明"),
            ("2026-12-30", "说明"),
            ("2026/12/30", "说明"),
            ("12 元", "金额"),
            (r"\$1,200.50", "金额"),
            ("−8.5%", "数值"),
        ] {
            let table = format!("| A | |\n|---|---|\n| B | {value} |");
            assert_eq!(
                normalize_markdown_tables(&table),
                format!("| A | {} |\n|---|---|\n| B | {value} |", tr(header))
            );
        }
    }

    #[test]
    fn every_cell_starts_at_the_left_whatever_the_source_asks_for() {
        let x_positions = |rule: &str| -> Vec<f32> {
            let mut st = State::default();
            st.composer.text = format!("| At | Spend |\n{rule}\n| 9:30 | 80 |");
            let mut rt = rune::Runtime::new(
                st,
                |st, _| {
                    let k = crate::theme::kit(false);
                    let s = style(15.0, &k, true);
                    col()
                        .w(360.0)
                        .child(Markdown::new(&st.composer.text).render(&s))
                },
                (400.0, 200.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt.elements()
                .into_iter()
                .filter(|e| e.text.is_some())
                .map(|e| e.rect[0])
                .collect()
        };
        let baseline = x_positions("|---|---|");
        for rule in ["|---:|:---:|", "|:---|---|"] {
            assert_eq!(x_positions(rule), baseline);
        }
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
        // Right under its words too, as it is drawn.
        for table in ["| x |\n|---|\n| 1 |", "x | y\n---|---\n1 | 2"] {
            assert_eq!(kinds(&format!("a:\n{table}")), ["a:", table]);
        }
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
        for above in ["", "Files:\n"] {
            let table = "Name | File\n--- | ---\nApp | [plan](outputs/plan.md)";
            assert!(link_mark("outputs/plan.md", &format!("{above}{table}")).is_none());
        }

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

    #[test]
    fn richtext_audit_regressions_images_formulas_mermaid_tables_and_inline_code_pad() {
        use rune::{Env, Runtime};

        // 1. Markdown images rewrite to clickable links and file/app chips without dead boxes.
        let rewritten = with_images_as_links(
            "See ![Architecture](docs/arch.png), ![](https://github.com/org/repo/assets/1.png) and [![CI](https://img.shields.io/ci.svg)](https://github.com/org/repo/actions)".into(),
        );
        assert_eq!(
            rewritten,
            "See [Architecture](docs/arch.png), [1.png](https://github.com/org/repo/assets/1.png) and [CI](https://github.com/org/repo/actions)"
        );
        assert!(link_mark("docs/arch.png", &rewritten).is_some());

        // 2. Inline CJK math stays readable inline text, while ASCII math expressions are accepted
        // and price ranges stay escaped.
        assert_eq!(
            with_plain_dollars("所以 $总成本 = 单价 \\times 数量$.".into()),
            "所以 总成本 = 单价 × 数量."
        );
        // A command is its whole name: `\left` holds no `\le`.
        assert_eq!(
            humanize_cjk_tex(r"\text{面积} = \left(长 + 宽\right) \times 50\% \neg x"),
            r"面积 = (长 + 宽) × 50% \neg x"
        );
        let math = "check $2x + 1$, $1/2$, $dx/dt$, $sin(x)$ and $max(a, b)$";
        assert_eq!(with_plain_dollars(math.into()), math);
        for prices in [
            (
                "between $5 or 10$ per seat",
                r"between \$5 or 10\$ per seat",
            ),
            ("from $100 to 200$ monthly", r"from \$100 to 200\$ monthly"),
        ] {
            assert_eq!(with_plain_dollars(prices.0.into()), prices.1);
        }

        // 3. Streaming unclosed inline `\$` and `\(` hold back on the final incomplete line.
        assert_eq!(before_open_formula("Result: $E = mc"), "Result: ");
        assert_eq!(before_open_formula("Result: \\(a + b"), "Result: ");
        assert_eq!(before_open_formula("Result: $2x + "), "Result: ");
        assert_eq!(
            before_open_formula("Result: \\(a + b\\) done"),
            "Result: \\(a + b\\) done"
        );

        // 4. Mermaid height cap (`<= 360pt`), `mmd` fence support, diagram-kind a11y label,
        // and Pending/Failed block formulas (no 375pt overflow, fallback to CodeBlock on error).
        let tall_mmd = format!(
            "```mmd\nflowchart TD\n{}\n```",
            (0..22)
                .map(|i| format!("  N{i}[Step {i}] --> N{}", i + 1))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mut s = State::default();
        s.widgets.reply_room.set(320.0);
        s.composer.text = format!("{tall_mmd}\n\n```latex\n\\invalidUnknownCommand{{\n```");
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                col().w(320.0).child(reply(
                    s,
                    &s.composer.text,
                    false,
                    &k,
                    None,
                    false,
                    Some("m1"),
                ))
            },
            (375.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let diag = rt.presented("diagram-0").expect("mmd diagram rendered").0;
        assert!(
            diag[3] <= 360.5,
            "inline Mermaid diagram must cap height at 360pt: {diag:?}"
        );
        let els = rt.elements();
        assert!(
            els.iter()
                .any(|e| e.role == "figure" && e.label.as_deref() == Some("Flowchart")),
            "diagram must preserve rune_kit::mermaid diagram-kind label instead of generic overwrite"
        );
        for e in &els {
            assert!(
                e.rect[0] + e.rect[2] <= 375.5,
                "375pt viewport overflow while formula pending/failed: {:?} {:?}",
                e.key,
                e.rect
            );
        }
        // Wait briefly for the background RaTeX worker to mark the invalid block formula Failed,
        // then verify it falls back to CodeBlock with Copy & Preview controls.
        for _ in 0..80 {
            if poll_formulas() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        rt.update(|_, _| {});
        rt.frame(0.0);
        assert!(
            rt.elements().iter().any(|e| e
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("code-copy-"))),
            "failed LaTeX block must fall back to CodeBlock with Copy action"
        );

        // 5. Footnote `[^1]:First` space + blockquote safety, TOC quote skipping + Markdown
        // stripping, blank table header localization + trailing empty cell padding, and case-
        // insensitive `tone:`.
        assert_eq!(
            with_plain_notes("Ref[^1].\n\n[^1]:First."),
            "Ref¹.\n\n\n¹ First."
        );
        assert_eq!(
            with_plain_notes("> Quote[^1]\n>\n> [^1]:Note"),
            "> Quote¹\n>\n> \n> ¹ Note"
        );
        let norm_table = normalize_markdown_tables("| | 金额 |\n|---|---|\n| 订阅 | |\n");
        assert!(norm_table.contains(&tr("名称")), "{norm_table}");
        assert!(norm_table.contains('\u{200b}'), "{norm_table}");
        assert!(
            is_tone_url("TONE:danger") && tone_ink(&crate::theme::kit(false), "DANGER").is_some()
        );
        let toc_segs = segments(
            "> # Quoted heading\n\n# **Real** `Code` [Title](https://a.example)\n\n## Second \\$100",
        );
        let heads = reply_headings(&toc_segs);
        assert_eq!(heads.len(), 2);
        assert_eq!(heads[0].2, "Real Code Title");
        assert_eq!(heads[1].2, "Second $100");
        // As the heading itself is drawn.
        for (heading, title) in [
            ("## **结论：**可以上线", "结论：可以上线"),
            ("## ~~旧方案。~~新方案", "旧方案。新方案"),
            ("## 1. 用 C#", "1. 用 C#"),
        ] {
            assert_eq!(reply_headings(&segments(heading))[0].2, title);
        }

        // 6. LOW-13, in the language every other test reads.
        inline_code_fits_the_phone_bubble("zh");
    }

    /// LOW-13: 375x800 CJK inline code (`pomo start 25`) must not overflow the 263pt bubble text
    /// column. The gallery switches the whole process to its language.
    fn inline_code_fits_the_phone_bubble(lang: &str) {
        use rune::{Env, Runtime};
        let mut gallery = State {
            fixture: true,
            ready: true,
            language: lang.into(),
            ..State::default()
        };
        crate::fixtures::chat_gallery_page(&mut gallery, Some("0"));
        let mut grt = Runtime::new(
            gallery,
            crate::view::view,
            (375.0, 800.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            grt.frame(0.0);
        }
        grt.settle_all();
        grt.frame(0.0);
        let mut found_b0 = false;
        for e in grt.elements() {
            if e.key.as_deref() == Some("b0")
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("pomo start 25"))
            {
                found_b0 = true;
                assert!(
                    e.rect[2] <= 263.1,
                    "{lang}: inline code paragraph overflowed 263pt bubble text width: {:?}",
                    e.rect
                );
            }
        }
        assert!(found_b0, "{lang}: expected b0 paragraph with inline code");
    }

    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn localization_tests_inline_code_fits_the_phone_bubble_in_japanese() {
        inline_code_fits_the_phone_bubble("ja");
        genmubot_client_core::i18n::set_language("zh");
    }

    /// A formula is set again for every ink, size and scale it is drawn in, and after its picture
    /// is let go. Being on its way a second time is not a failure.
    #[test]
    fn a_formula_set_once_stays_a_formula_in_the_other_theme() {
        use rune::{Env, Runtime};
        let mut s = State::default();
        s.widgets.reply_room.set(320.0);
        s.composer.text = "```latex\ne^{i\\pi} + 1 = 0 + 0\n```".into();
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(s.dark);
                col().w(320.0).child(reply(
                    s,
                    &s.composer.text,
                    false,
                    &k,
                    None,
                    false,
                    Some("m1"),
                ))
            },
            (375.0, 600.0),
            Env::new(false, 1.0),
        );
        for dark in [false, true, false] {
            rt.update(|s, _| s.dark = dark);
            let mut drawn = false;
            for _ in 0..400 {
                rt.update(|_, _| {});
                rt.frame(0.0);
                let els = rt.elements();
                assert!(
                    !els.iter().any(|e| e
                        .key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("code-copy-"))),
                    "dark {dark}: a formula on its way was taken for a failed one"
                );
                drawn = els
                    .iter()
                    .any(|e| e.label.as_deref().is_some_and(|l| l.contains("pi")));
                if drawn {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            assert!(drawn, "dark {dark}: the formula never came");
        }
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
