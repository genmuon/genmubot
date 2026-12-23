//! Selectable rich-text prompts with clickable `http://`/`https://` links and one-click copy.
use std::ops::Range;
use std::sync::OnceLock;
use std::time::Duration;

use rune::{Color, El, Link, Span, TextStyle, col, row, text};
use rune_kit::Kit;

use crate::model::State;
use crate::theme::{FocusHalo, font, tr};

const MAX_COPY_LINK_BUTTONS: usize = 3;

/// Extracts validated `http://` and `https://` URLs with their exact UTF-8 byte ranges in `text`.
///
/// Stops before whitespace, quotes, angle brackets, backticks, CJK ideographs, Kana, Hangul,
/// and fullwidth punctuation so prose glued directly to a URL does not corrupt it. Trims
/// trailing ASCII sentence punctuation while preserving balanced parentheses/brackets.
pub(crate) fn extract_urls(text: &str) -> Vec<(Range<usize>, String)> {
    static URLS: OnceLock<regex::Regex> = OnceLock::new();
    let urls = URLS.get_or_init(|| {
        regex::Regex::new(
            r#"https?://[^\s<>"'`\u{2018}-\u{201F}\u{3000}-\u{30FF}\u{3400}-\u{4DBF}\u{4E00}-\u{9FFF}\u{AC00}-\u{D7AF}\u{F900}-\u{FAFF}\u{FF00}-\u{FFEF}]+"#,
        )
        .unwrap()
    });
    let mut found = Vec::new();
    for m in urls.find_iter(text) {
        let raw = trim_trailing_url_punctuation(m.as_str());
        let Ok(parsed) = url::Url::parse(raw) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            continue;
        }
        let start = m.start();
        let end = start + raw.len();
        found.push((start..end, raw.to_owned()));
    }
    found
}

fn trim_trailing_url_punctuation(mut raw: &str) -> &str {
    while let Some(last) = raw.chars().next_back() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' => true,
            ')' => count_byte(raw, b')') > count_byte(raw, b'('),
            ']' => count_byte(raw, b']') > count_byte(raw, b'['),
            '}' => count_byte(raw, b'}') > count_byte(raw, b'{'),
            _ => false,
        };
        if !strip {
            break;
        }
        raw = &raw[..raw.len() - last.len_utf8()];
    }
    raw
}

fn count_byte(s: &str, needle: u8) -> usize {
    s.bytes().filter(|&b| b == needle).count()
}

/// Deduplicates extracted URLs while preserving their first-seen order.
pub(crate) fn unique_urls(links: &[(Range<usize>, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (_, url) in links {
        if !out.iter().any(|seen| seen == url) {
            out.push(url.clone());
        }
    }
    out
}

/// Builds a selectable rich text element keeping full literal URLs visible, accented, underlined,
/// and wired with `rune::Link` hit spans. Callers attach state-specific `on_link` / `on_link_secondary`.
pub(crate) fn selectable_text(
    text_str: &str,
    face: TextStyle,
    color: Color,
    k: &Kit,
) -> (El, Vec<String>) {
    let links = extract_urls(text_str);
    let spans: Vec<Span> = links
        .iter()
        .map(|(range, _)| {
            Span::new(range.start, range.end)
                .color(k.c.text_accent)
                .underline(k.c.text_accent)
        })
        .collect();
    let el = rune::rich(text_str.to_owned(), spans)
        .font(face)
        .color(color)
        .wrap_anywhere()
        .selectable(true);
    let el = links.iter().fold(el, |el, (range, raw)| {
        el.link(Link::new(range.clone(), raw.clone()).help(raw.clone()))
    });
    let urls = unique_urls(&links);
    (el, urls)
}

/// Renders a selectable question prompt for the main workbench `State`:
/// - Full text is drag-selectable and copyable (`Cmd/Ctrl+C` or right-click Copy).
/// - Detected `http://`/`https://` URLs are directly clickable and support right-click Open/Copy Link.
/// - When one or more URLs are present, a compact quiet "Copy link" button row appears underneath.
pub(crate) fn prompt(
    s: &State,
    k: &Kit,
    text_key: impl Into<String>,
    copy_key_prefix: &str,
    content: &str,
    font_size: f32,
) -> El {
    let text_key = text_key.into();
    let (rich, urls) = selectable_text(content, font(k, font_size, 400.0), k.c.text_base, k);
    let rich = rich
        .key(text_key)
        .on_link(|s: &mut State, url, _| super::open_link_from(s, url, None))
        .on_link_secondary(|s: &mut State, url, at, _| {
            let target = super::context_menu::Target::Link(url.to_owned(), None);
            super::context_menu::open(s, target, at);
        });
    if urls.is_empty() {
        return rich;
    }
    let multi = urls.len() > 1;
    let mut actions = row().w_full().min_w(0.0).ml(-6.0).gap(6.0).flex_wrap();
    for (i, url) in urls.into_iter().take(MAX_COPY_LINK_BUTTONS).enumerate() {
        let copy_id = format!("prompt-link:{copy_key_prefix}:{i}");
        let copied = s.copied(&copy_id);
        let label = if copied {
            tr("已复制")
        } else if multi {
            format!("{} {}", tr("复制链接"), i + 1)
        } else {
            tr("复制链接")
        };
        let ink = if copied {
            k.c.text_accent
        } else {
            k.c.text_weak
        };
        let url_to_copy = url.clone();
        let mark_id = copy_id.clone();
        actions = actions.child(
            super::icon_key::keeps_typing(row(), super::quota::PHONE)
                .key(format!("{copy_key_prefix}-copy-link-{i}"))
                .role("button")
                .label(label.clone())
                .help(url)
                .focusable(true)
                .focus_halo(k, crate::theme::radius::SM)
                .min_h(24.0)
                .px(6.0)
                .py(2.0)
                .gap(6.0)
                .center_y()
                .radius(crate::theme::radius::SM)
                .hover(crate::theme::hover_fill(k))
                .press(k.c.pressed)
                .child(
                    rune::icon(
                        if copied {
                            &super::icons::CHECK
                        } else {
                            &super::icons::COPY
                        },
                        13.0,
                    )
                    .color(if copied { ink } else { k.c.icon_base })
                    .a11y_hidden(),
                )
                .child(text(label).font(font(k, 12.0, 400.0)).color(ink))
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    tx.copy(url_to_copy.clone());
                    s.mark_copied(&mark_id);
                    tx.wake_after(Duration::from_secs(2));
                }),
        );
    }
    col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(rich)
        .child(actions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_url_before_cjk_parenthesis_and_prose() {
        let prompt = "打开 https://cdn.example.com/assets/news-ja-sample-known-issues-20260101.js （刚上传的新文件）是什么结果？";
        let links = extract_urls(prompt);
        assert_eq!(links.len(), 1);
        let (range, url) = &links[0];
        assert_eq!(
            url,
            "https://cdn.example.com/assets/news-ja-sample-known-issues-20260101.js"
        );
        assert_eq!(&prompt[range.clone()], url);
    }

    #[test]
    fn extracts_url_glued_directly_to_cjk_punctuation_and_text() {
        let prompt = "请访问https://example.com/path/file.js（测试）或https://example.org/docsを確認してください。";
        let links = extract_urls(prompt);
        let urls: Vec<&str> = links.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/path/file.js",
                "https://example.org/docs"
            ]
        );
        for (range, url) in &links {
            assert_eq!(&prompt[range.clone()], url);
        }
    }

    #[test]
    fn trims_trailing_ascii_punctuation_while_keeping_balanced_parens() {
        let prompt = "Check (https://example.com/a.js), `https://example.com/b?x=1&y=2`, and https://en.wikipedia.org/wiki/Rust_(programming_language).";
        let links = extract_urls(prompt);
        let urls: Vec<&str> = links.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/a.js",
                "https://example.com/b?x=1&y=2",
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            ]
        );
    }

    #[test]
    fn rejects_non_http_and_userinfo_urls() {
        let prompt = "Ignore javascript:alert(1), file:///etc/passwd, and https://user:pass@evil.example/path.";
        assert!(extract_urls(prompt).is_empty());
    }

    #[test]
    fn unique_urls_preserves_order_and_deduplicates() {
        let prompt =
            "Compare https://a.example/1 with https://b.example/2 and https://a.example/1 again.";
        let urls = unique_urls(&extract_urls(prompt));
        assert_eq!(urls, vec!["https://a.example/1", "https://b.example/2"]);
    }
}
