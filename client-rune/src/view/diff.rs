//! Shared unified diff parsing, line-number gutter rendering, and diff-count badges.
use super::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

/// A diff longer than this shows its start; the whole one is in the file.
pub(super) const MAX_LINES: usize = 400;
const DIFF_CACHE_CAP: usize = 64;
const DIFF_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;
const DIFF_KEY_PREFIX_MAX_BYTES: usize = 128 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct DiffLine<S = String> {
    pub raw: S,
    pub old_num: Option<u32>,
    pub new_num: Option<u32>,
    pub comment_target: Option<(u32, &'static str)>,
}

pub(super) type OwnedDiffLine = DiffLine<String>;

pub(super) struct ParsedDiff {
    pub lines: Arc<[OwnedDiffLine]>,
    pub clipped: bool,
    pub max_num: u32,
    pub new_nums: HashSet<u32>,
}

struct DiffCache(StrCache<Arc<ParsedDiff>>);

impl Default for DiffCache {
    fn default() -> Self {
        Self(BoundedCache::new(DIFF_CACHE_CAP, DIFF_CACHE_MAX_BYTES))
    }
}

fn cache_prefix(patch: &str) -> &str {
    let mut newlines = 0usize;
    let mut end = patch.len();
    for (idx, byte) in patch.bytes().enumerate() {
        if byte == b'\n' {
            newlines += 1;
            if newlines > MAX_LINES {
                end = idx + 1;
                break;
            }
        }
        if idx >= DIFF_KEY_PREFIX_MAX_BYTES {
            end = DIFF_KEY_PREFIX_MAX_BYTES;
            break;
        }
    }
    clip_utf8(patch, end.min(DIFF_KEY_PREFIX_MAX_BYTES))
}

fn entry_bytes(prefix: &str, parsed: &ParsedDiff) -> usize {
    let lines_bytes: usize = parsed
        .lines
        .iter()
        .map(|l| std::mem::size_of::<OwnedDiffLine>() + l.raw.capacity())
        .sum();
    let set_bytes = parsed.new_nums.capacity() * std::mem::size_of::<u32>();
    prefix.len() + lines_bytes + set_bytes + std::mem::size_of::<ParsedDiff>()
}

impl DiffCache {
    fn get_or_parse(&mut self, patch: &str) -> Arc<ParsedDiff> {
        let key = str_cache_key(patch);
        let prefix = cache_prefix(patch);
        if let Some((cached_prefix, parsed)) = self.0.get(&key)
            && cached_prefix.as_ref() == prefix
        {
            return Arc::clone(parsed);
        }
        let (raw_lines, clipped) = parse(patch);
        let mut max_num = 1u32;
        let mut new_nums = HashSet::with_capacity(raw_lines.len());
        let owned: Vec<OwnedDiffLine> = raw_lines
            .into_iter()
            .map(|l| {
                if let Some(n) = l.old_num.max(l.new_num) {
                    max_num = max_num.max(n);
                }
                if let Some(n) = l.new_num {
                    new_nums.insert(n);
                }
                OwnedDiffLine {
                    raw: l.raw.to_owned(),
                    old_num: l.old_num,
                    new_num: l.new_num,
                    comment_target: l.comment_target,
                }
            })
            .collect();
        let parsed = Arc::new(ParsedDiff {
            lines: Arc::from(owned),
            clipped,
            max_num,
            new_nums,
        });
        let bytes = entry_bytes(prefix, &parsed);
        self.0
            .insert(key, (Arc::from(prefix), Arc::clone(&parsed)), bytes);
        parsed
    }
}

thread_local! {
    static DIFF_CACHE: RefCell<DiffCache> = RefCell::new(DiffCache::default());
}

pub(super) fn clear_cache() {
    DIFF_CACHE.with(|cache| cache.borrow_mut().0.clear());
}

pub(super) fn parse_cached(patch: &str) -> Arc<ParsedDiff> {
    DIFF_CACHE.with(|cache| cache.borrow_mut().get_or_parse(patch))
}

/// Only the lines covered by a hunk have file positions. A later file header
/// can start with exactly the same characters as an edit inside the hunk.
fn parse_hunk(line: &str) -> Option<(Range<u32>, Range<u32>)> {
    let mut sides = line.strip_prefix("@@ -")?.split_whitespace();
    let range = |side: &str| {
        let (first, count) = side.split_once(',').unwrap_or((side, "1"));
        let first: u32 = first.parse().ok()?;
        Some(first.max(1)..first.saturating_add(count.parse().ok()?))
    };
    Some((
        range(sides.next()?)?,
        range(sides.next()?.strip_prefix('+')?)?,
    ))
}

pub(super) fn parse(patch: &str) -> (Vec<DiffLine<&str>>, bool) {
    // Small reply snippets can contain just the edited lines, without headers.
    let unified = patch
        .lines()
        .take(MAX_LINES)
        .any(|s| s.starts_with("@@ -") || s.starts_with("diff --git "));
    let mut old = if unified { 0..0 } else { 1..u32::MAX };
    let mut new = old.clone();
    let mut out = Vec::new();
    for (idx, raw) in patch.lines().enumerate() {
        if idx >= MAX_LINES {
            return (out, true);
        }
        let (old_num, new_num) = match raw.as_bytes().first() {
            Some(b'@') => {
                (old, new) = parse_hunk(raw).unwrap_or_default();
                (None, None)
            }
            Some(b'+') => (None, new.next()),
            Some(b'-') => (old.next(), None),
            Some(b'\\') => (None, None),
            _ => (old.next(), new.next()),
        };
        let comment_target = new_num
            .map(|n| (n, "RIGHT"))
            .or_else(|| old_num.map(|n| (n, "LEFT")));
        out.push(DiffLine {
            raw,
            old_num,
            new_num,
            comment_target,
        });
    }
    (out, false)
}

pub(crate) fn clip_utf8(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    &input[..end]
}

pub(super) fn excerpt(
    lines: &[OwnedDiffLine],
    index: usize,
    before: usize,
    after: usize,
    skip_meta: bool,
) -> String {
    let start = index.saturating_sub(before);
    let end = (index + after + 1).min(lines.len());
    lines[start..end]
        .iter()
        .filter(|l| !skip_meta || l.comment_target.is_some())
        .map(|l| l.raw.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Lines added and removed. A side with none is left out.
pub(super) fn counts(k: &Kit, added: i64, removed: i64) -> El {
    row().gap(6.0).children(
        [(added, '+', k.c.success.fg), (removed, '−', k.c.danger.fg)]
            .into_iter()
            .filter(|(n, ..)| *n > 0)
            .map(|(n, sign, ink)| {
                text(format!("{sign}{n}"))
                    .font(font(k, 12.0, 500.0))
                    .color(ink)
            }),
    )
}

/// Whether all of `patch` is drawn, and not only its first lines.
pub(super) fn fits(patch: &str) -> bool {
    patch.len() <= DIFF_KEY_PREFIX_MAX_BYTES
        && patch.lines().take(MAX_LINES + 1).count() <= MAX_LINES
}

pub(super) fn render_body(
    k: &Kit,
    patch: &str,
    wrap: bool,
    mut decorate: impl FnMut(&Arc<ParsedDiff>, usize, &OwnedDiffLine, El) -> (El, Vec<El>),
) -> El {
    let mono = super::code_block::mono(k);
    let parsed = parse_cached(patch);
    let digits = (parsed.max_num.ilog10() + 1) as f32;
    let gutter_w = digits * 7.5 + 12.0;
    let gutter = |n: Option<u32>| {
        row()
            .w(gutter_w)
            .pr(6.0)
            .justify_end()
            .unselectable()
            .child(
                text(n.map(|n| n.to_string()).unwrap_or_default())
                    .font(mono)
                    .color(k.c.text_muted),
            )
    };
    let mut rows = col().py(4.0);
    rows = if wrap { rows.w_full() } else { rows.grow(1.0) };
    for (idx, line) in parsed.lines.iter().enumerate() {
        let (fill, ink) = match line.raw.as_bytes().first() {
            Some(b'@') => (Some(k.c.text_base.alpha(0.04)), k.c.text_muted),
            _ if line.old_num.is_none() && line.new_num.is_none() => (None, k.c.text_muted),
            Some(b'+') => (Some(k.c.success.fg.alpha(0.12)), k.c.text_base),
            Some(b'-') => (Some(k.c.danger.fg.alpha(0.12)), k.c.text_base),
            _ => (None, k.c.text_base),
        };
        let mut code = text(line.raw.as_str())
            .font(mono)
            .color(ink)
            .selectable(true);
        code = if wrap {
            code.wrap_anywhere().grow(1.0).min_w(0.0).pr(10.0)
        } else {
            code.pr(12.0)
        };
        let mut shown = row()
            .child(gutter(line.old_num))
            .child(gutter(line.new_num))
            .child(code);
        if wrap {
            shown = shown.w_full().min_w(0.0);
        }
        if let Some(fill) = fill {
            shown = shown.fill(fill);
        }
        let (shown, after) = decorate(&parsed, idx, line, shown);
        rows = rows.child(shown);
        for extra in after {
            rows = rows.child(extra);
        }
    }
    if parsed.clipped {
        let banner = text(tr("只显示前 400 行"))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .px(8.0);
        rows = rows.child(if wrap { banner.py(4.0) } else { banner });
    }
    rows
}

/// A wrapped diff is a page's own card; one that scrolls sideways stands inside a card, so it is
/// sunk into it.
pub(super) fn wrap_card(k: &Kit, rows: El, wrap: bool) -> El {
    if wrap {
        crate::theme::card(k)
            .clip_rounded(crate::theme::radius::MD)
            .min_w(0.0)
            .child(rows)
    } else {
        col()
            .w_full()
            .min_w(0.0)
            .radius(crate::theme::radius::SM)
            .clip_rounded(crate::theme::radius::SM)
            .fill(crate::theme::well_fill(k))
            .child(row().min_w(0.0).scroll_x().child(rows))
    }
}

/// Renders an interactive diff card where inline `after` blocks (such as open annotation editors)
/// sit outside `scroll_x()` so they remain bounded to the visible card width instead of stretching
/// to the widest unwrapped code line.
pub(super) fn render_card(
    k: &Kit,
    patch: &str,
    mut decorate: impl FnMut(&Arc<ParsedDiff>, usize, &OwnedDiffLine, El) -> (El, Vec<El>),
) -> El {
    let mono = super::code_block::mono(k);
    let parsed = parse_cached(patch);
    let digits = (parsed.max_num.ilog10() + 1) as f32;
    let gutter_w = digits * 7.5 + 12.0;
    let gutter = |n: Option<u32>| {
        row()
            .w(gutter_w)
            .pr(6.0)
            .justify_end()
            .unselectable()
            .child(
                text(n.map(|n| n.to_string()).unwrap_or_default())
                    .font(mono)
                    .color(k.c.text_muted),
            )
    };
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .fill(crate::theme::well_fill(k))
        .radius(crate::theme::radius::MD)
        .clip_rounded(crate::theme::radius::MD);
    let mut chunk: Vec<El> = Vec::new();
    let mut first_chunk = true;
    let flush_chunk = |card: El, chunk: &mut Vec<El>, first: &mut bool, last: bool| {
        if chunk.is_empty() {
            return card;
        }
        let mut rows = col().grow(1.0);
        if *first {
            rows = rows.pt(4.0);
            *first = false;
        }
        if last {
            rows = rows.pb(4.0);
        }
        rows = rows.children(std::mem::take(chunk));
        card.child(row().w_full().min_w(0.0).scroll_x().child(rows))
    };
    for (idx, line) in parsed.lines.iter().enumerate() {
        let (fill, ink) = match line.raw.as_bytes().first() {
            Some(b'@') => (Some(k.c.text_base.alpha(0.04)), k.c.text_muted),
            _ if line.old_num.is_none() && line.new_num.is_none() => (None, k.c.text_muted),
            Some(b'+') => (Some(k.c.success.fg.alpha(0.12)), k.c.text_base),
            Some(b'-') => (Some(k.c.danger.fg.alpha(0.12)), k.c.text_base),
            _ => (None, k.c.text_base),
        };
        let code = text(line.raw.as_str())
            .font(mono)
            .color(ink)
            .selectable(true)
            .pr(12.0);
        let mut shown = row()
            .child(gutter(line.old_num))
            .child(gutter(line.new_num))
            .child(code);
        if let Some(fill) = fill {
            shown = shown.fill(fill);
        }
        let (shown, after) = decorate(&parsed, idx, line, shown);
        chunk.push(shown);
        if !after.is_empty() {
            card = flush_chunk(card, &mut chunk, &mut first_chunk, false);
            for extra in after {
                card = card.child(extra);
            }
        }
    }
    if parsed.clipped {
        let banner = text(tr("只显示前 400 行"))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .px(8.0);
        chunk.push(banner);
    }
    flush_chunk(card, &mut chunk, &mut first_chunk, true)
}

/// A read-only unified diff with dual-gutter line numbers and horizontal scrolling.
pub(super) fn plain(k: &Kit, patch: &str) -> El {
    let rows = render_body(k, patch, false, |_, _, _, shown| (shown, Vec::new()));
    wrap_card(k, rows, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_headers_never_look_like_edits_or_receive_line_numbers() {
        let patch = "diff --git a/a b/a\nindex abc..def 100644\n--- a/a\n+++ b/a\n\
                     @@ -4 +7 @@\n--- old content\n+++ new content\n\
                     --- /dev/null\n+++ b/b\n@@ -0,0 +1 @@\n+new file\n";
        let parsed = parse_cached(patch);
        for i in [0, 1, 2, 3, 4, 7, 8, 9] {
            let line = &parsed.lines[i];
            assert_eq!(
                (line.old_num, line.new_num, line.comment_target),
                (None, None, None)
            );
        }
        assert_eq!(parsed.lines[5].comment_target, Some((4, "LEFT")));
        assert_eq!(parsed.lines[6].comment_target, Some((7, "RIGHT")));
        assert_eq!(parsed.lines[10].comment_target, Some((1, "RIGHT")));
        assert_eq!(
            excerpt(&parsed.lines, 6, 1, 3, true),
            "--- old content\n+++ new content"
        );
        assert_eq!(parsed.new_nums, HashSet::from([1, 7]));

        let snippet = parse_cached("-before\n+after");
        assert_eq!(snippet.lines[0].old_num, Some(1));
        assert_eq!(snippet.lines[1].new_num, Some(1));

        // Headerless snippets with `--- ` lines still number lines instead of suppressing gutters.
        let yaml_or_rule = parse_cached("--- removed frontmatter\n+title: Notes\n context");
        assert_eq!(yaml_or_rule.lines[0].old_num, Some(1));
        assert_eq!(yaml_or_rule.lines[0].new_num, None);
        assert_eq!(yaml_or_rule.lines[1].old_num, None);
        assert_eq!(yaml_or_rule.lines[1].new_num, Some(1));
        assert_eq!(yaml_or_rule.lines[2].old_num, Some(2));
        assert_eq!(yaml_or_rule.lines[2].new_num, Some(2));
    }

    #[test]
    fn diff_cache_reuses_arc_and_tracks_new_line_numbers() {
        let patch = "@@ -1,2 +1,2 @@\n-old\n+new\n ctx\n";
        let first = parse_cached(patch);
        let second = parse_cached(patch);
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.new_nums.contains(&1));
        assert!(first.new_nums.contains(&2));
        assert!(!first.new_nums.contains(&3));
    }

    #[test]
    fn diff_cache_stores_clipped_prefix_and_enforces_byte_budget() {
        let mut cache = DiffCache::default();
        // A 1200-line patch (~600 KiB) should only store a bounded prefix while parsing identically.
        let mut huge = String::from("@@ -1,1200 +1,1200 @@\n");
        for i in 0..1200 {
            huge.push_str(&format!("+line-{i:04}-{}\n", "x".repeat(500)));
        }
        let parsed = cache.get_or_parse(&huge);
        assert!(parsed.clipped);
        assert_eq!(parsed.lines.len(), MAX_LINES);
        assert_eq!(cache.0.len(), 1);
        let stored_prefix = cache.0.values().next().unwrap().0.len();
        assert!(stored_prefix <= DIFF_KEY_PREFIX_MAX_BYTES);
        assert!(stored_prefix < huge.len());
        // Cache hit reuses the exact Arc.
        let again = cache.get_or_parse(&huge);
        assert!(Arc::ptr_eq(&parsed, &again));

        // Filling past DIFF_CACHE_MAX_BYTES evicts oldest entries to stay within 2 MiB.
        for batch in 0..40 {
            let mut p = format!("@@ -1,300 +1,300 @@ batch-{batch}\n");
            for line in 0..300 {
                p.push_str(&format!("+{batch:02}-{line:03}-{}\n", "a".repeat(1000)));
            }
            let _ = cache.get_or_parse(&p);
            assert!(cache.0.total_bytes <= DIFF_CACHE_MAX_BYTES);
            assert!(cache.0.len() <= DIFF_CACHE_CAP);
        }
        assert!(cache.0.len() < 40);
    }

    #[test]
    fn cache_prefix_clips_multibyte_utf8_diffs_without_panicking() {
        // Construct a >128 KiB CJK diff where byte DIFF_KEY_PREFIX_MAX_BYTES lands mid-character.
        let mut patch = String::from("@@ -1,2 +1,2 @@\n+a");
        assert_eq!(patch.len(), 18);
        // Each CJK char is 3 bytes; (131072 - 18) % 3 == 2, so byte 131072 is mid-character.
        patch.push_str(&"中".repeat(DIFF_KEY_PREFIX_MAX_BYTES / 3 + 16));
        patch.push('\n');
        assert!(patch.len() > DIFF_KEY_PREFIX_MAX_BYTES);
        assert!(!patch.is_char_boundary(DIFF_KEY_PREFIX_MAX_BYTES));

        let prefix = cache_prefix(&patch);
        assert!(prefix.len() <= DIFF_KEY_PREFIX_MAX_BYTES);
        assert!(patch.starts_with(prefix));

        let mut cache = DiffCache::default();
        let first = cache.get_or_parse(&patch);
        let second = cache.get_or_parse(&patch);
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn wrapped_and_unwrapped_diff_views_render_selectable_lines() {
        use rune::{Env, Runtime};

        for wrap in [false, true] {
            let mut rt = Runtime::new(
                wrap,
                |wrap, _| {
                    let k = crate::theme::kit(false);
                    render_body(
                        &k,
                        "@@ -1,2 +1,2 @@\n-old_line\n+new_line\n",
                        *wrap,
                        |_, _, _, r| (r, Vec::new()),
                    )
                },
                (480.0, 200.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let texts: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    e.text
                        .as_deref()
                        .is_some_and(|t| t == "-old_line" || t == "+new_line")
                })
                .collect();
            assert_eq!(texts.len(), 2, "wrap={wrap}");
        }
    }
}
