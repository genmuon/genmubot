//! Shared unified diff parsing, line-number gutter rendering, and diff-count badges.
use super::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// A diff longer than this shows its start; the whole one is in the file.
pub(super) const MAX_LINES: usize = 400;
const DIFF_CACHE_CAP: usize = 64;
const DIFF_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;
const DIFF_KEY_PREFIX_MAX_BYTES: usize = 128 * 1024;

pub(super) struct DiffLine<'a> {
    pub raw: &'a str,
    pub old_num: Option<u32>,
    pub new_num: Option<u32>,
    pub comment_target: Option<(u32, &'static str)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct OwnedDiffLine {
    pub raw: String,
    pub old_num: Option<u32>,
    pub new_num: Option<u32>,
    pub comment_target: Option<(u32, &'static str)>,
}

pub(super) struct ParsedDiff {
    pub lines: Arc<[OwnedDiffLine]>,
    pub clipped: bool,
    pub max_num: u32,
    pub new_nums: HashSet<u32>,
}

struct DiffCacheEntry {
    prefix: Arc<str>,
    parsed: Arc<ParsedDiff>,
    bytes: usize,
}

#[derive(Default)]
struct DiffCache {
    entries: HashMap<(u64, usize), DiffCacheEntry>,
    order: VecDeque<(u64, usize)>,
    total_bytes: usize,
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
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        patch.hash(&mut hasher);
        let key = (hasher.finish(), patch.len());
        let prefix = cache_prefix(patch);
        if let Some(entry) = self.entries.get(&key)
            && entry.prefix.as_ref() == prefix
        {
            let parsed = Arc::clone(&entry.parsed);
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key);
            return parsed;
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
        if bytes <= DIFF_CACHE_MAX_BYTES {
            if let Some(old) = self.entries.insert(
                key,
                DiffCacheEntry {
                    prefix: Arc::from(prefix),
                    parsed: Arc::clone(&parsed),
                    bytes,
                },
            ) {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
                if let Some(pos) = self.order.iter().position(|k| k == &key) {
                    self.order.remove(pos);
                }
            }
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.order.push_back(key);
            while self.entries.len() > DIFF_CACHE_CAP || self.total_bytes > DIFF_CACHE_MAX_BYTES {
                let Some(evict) = self.order.pop_front() else {
                    break;
                };
                if let Some(removed) = self.entries.remove(&evict) {
                    self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
                }
            }
        }
        parsed
    }
}

thread_local! {
    static DIFF_CACHE: RefCell<DiffCache> = RefCell::new(DiffCache::default());
}

pub(super) fn clear_cache() {
    DIFF_CACHE.with(|cache| *cache.borrow_mut() = DiffCache::default());
}

pub(super) fn parse_cached(patch: &str) -> Arc<ParsedDiff> {
    DIFF_CACHE.with(|cache| cache.borrow_mut().get_or_parse(patch))
}

/// `@@ -a,b +c,d @@`: where the hunk starts on the old side and on the new.
fn parse_hunk(line: &str) -> Option<(u32, u32)> {
    let mut sides = line.strip_prefix("@@ -")?.split_whitespace();
    let start = |side: &str| side.split(',').next()?.parse().ok();
    Some((
        start(sides.next()?)?,
        start(sides.next()?.strip_prefix('+')?)?,
    ))
}

pub(super) fn parse(patch: &str) -> (Vec<DiffLine<'_>>, bool) {
    let (mut old, mut new) = (0u32, 0u32);
    let mut out = Vec::new();
    for (idx, raw) in patch.lines().enumerate() {
        if idx >= MAX_LINES {
            return (out, true);
        }
        let (old_num, new_num, comment_target) = match raw.as_bytes().first() {
            Some(b'@') => {
                (old, new) = parse_hunk(raw).unwrap_or((old, new));
                (None, None, None)
            }
            Some(b'+') => {
                let n = new;
                new += 1;
                (None, Some(n), (n > 0).then_some((n, "RIGHT")))
            }
            Some(b'-') => {
                let o = old;
                old += 1;
                (Some(o), None, (o > 0).then_some((o, "LEFT")))
            }
            Some(b'\\') => (None, None, None),
            _ => {
                let (o, n) = (old, new);
                old += 1;
                new += 1;
                (Some(o), Some(n), (n > 0).then_some((n, "RIGHT")))
            }
        };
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
        .map(|l| l.raw.as_str())
        .filter(|raw| !skip_meta || !matches!(raw.as_bytes().first(), Some(b'@' | b'\\')))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn counts(k: &Kit, added: i64, removed: i64) -> El {
    row()
        .gap(6.0)
        .child(
            text(format!("+{added}"))
                .font(font(k, 12.0, 500.0))
                .color(k.c.success.fg),
        )
        .child(
            text(format!("−{removed}"))
                .font(font(k, 12.0, 500.0))
                .color(k.c.danger.fg),
        )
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
        row().w(gutter_w).pr(6.0).justify_end().child(
            text(n.map(|n| n.to_string()).unwrap_or_default())
                .font(mono)
                .color(k.c.text_muted),
        )
    };
    let mut rows = if wrap {
        col().w_full().py(4.0)
    } else {
        col().grow(1.0).py(4.0)
    };
    for (idx, line) in parsed.lines.iter().enumerate() {
        let (fill, ink) = match line.raw.as_bytes().first() {
            Some(b'+') => (Some(k.c.success.fg.alpha(0.12)), k.c.text_base),
            Some(b'-') => (Some(k.c.danger.fg.alpha(0.12)), k.c.text_base),
            Some(b'@') => (Some(k.c.text_base.alpha(0.04)), k.c.text_muted),
            Some(b'\\') => (None, k.c.text_muted),
            _ => (None, k.c.text_base),
        };
        let code = if wrap {
            text(line.raw.as_str())
                .font(mono)
                .color(ink)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0)
                .pr(10.0)
        } else {
            text(line.raw.as_str())
                .font(mono)
                .color(ink)
                .selectable(true)
                .pr(12.0)
        };
        let mut shown = row();
        if wrap {
            shown = shown.w_full().min_w(0.0);
        }
        shown = shown
            .child(gutter(line.old_num))
            .child(gutter(line.new_num))
            .child(code);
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

pub(super) fn wrap_card(k: &Kit, rows: El, wrap: bool) -> El {
    let card = crate::theme::card(k)
        .clip_rounded(crate::theme::radius::SM)
        .min_w(0.0);
    if wrap {
        card.w_full().child(rows)
    } else {
        card.child(row().min_w(0.0).scroll_x().child(rows))
    }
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
        assert_eq!(cache.entries.len(), 1);
        let stored_prefix = cache.entries.values().next().unwrap().prefix.len();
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
            assert!(cache.total_bytes <= DIFF_CACHE_MAX_BYTES);
            assert!(cache.entries.len() <= DIFF_CACHE_CAP);
        }
        assert!(cache.entries.len() < 40);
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
}
