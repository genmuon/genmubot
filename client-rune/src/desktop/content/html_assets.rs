//! Offline local relative asset inliner for previewing multi-file `.html`/`.htm` pages
//! (e.g. `index.html` + `style.css` + `main.js` + local images) inside the zero-network
//! sandboxed `CodePreview` iframe.
use base64::{Engine as _, engine::general_purpose::STANDARD};

pub(super) const MAX_HTML_SOURCE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SINGLE_ASSET_BYTES: usize = 1024 * 1024;
const MAX_TOTAL_INLINED_BYTES: usize = 3 * 1024 * 1024;
const MAX_LOCAL_ASSETS: usize = 24;

#[derive(Clone, Debug)]
pub(super) enum AssetBase {
    Space { file_path: String },
    Workspace { bot: String, file_path: String },
    None,
}

pub(super) fn is_html_filename(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("");
    name.contains('.') && (ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

pub(super) fn space_min_depth(file_path: &str) -> usize {
    if file_path.starts_with("bots/") { 2 } else { 1 }
}

/// Resolves a strictly local relative asset reference against `base_file` without allowing
/// traversal above `min_depth` leading path segments or any external URL scheme.
pub(super) fn resolve_relative_path(
    base_file: &str,
    reference: &str,
    min_depth: usize,
) -> Option<String> {
    let trimmed = reference.trim();
    let without_frag = trimmed.split('#').next().unwrap_or("");
    let path_part = without_frag.split('?').next().unwrap_or("").trim();
    if path_part.is_empty()
        || path_part.starts_with('/')
        || path_part.starts_with('\\')
        || path_part.chars().any(|c| c.is_control() || c == '\\')
    {
        return None;
    }
    let first_seg = path_part.split('/').next().unwrap_or("");
    if first_seg.contains(':') {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(path_part)
        .decode_utf8()
        .ok()?;
    if decoded.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }

    let base_clean = base_file.replace('\\', "/");
    let mut parts: Vec<&str> = base_clean
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    // Drop the filename itself so we resolve relative to its parent directory.
    parts.pop()?;
    if parts.len() < min_depth {
        return None;
    }
    for segment in decoded.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.len() <= min_depth {
                    return None;
                }
                parts.pop();
            }
            seg => parts.push(seg),
        }
    }
    if parts.len() <= min_depth {
        return None;
    }
    Some(parts.join("/"))
}

fn asset_mime(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => return None,
    })
}

fn image_mime(path: &str) -> Option<&'static str> {
    let mime = asset_mime(path)?;
    mime.starts_with("image/").then_some(mime)
}

/// Escapes `</style` (any ASCII case) inside an inlined `<style>` block.
fn escape_style_body(css: &str) -> String {
    let lower = css.to_ascii_lowercase();
    let needle = "</style";
    if !lower.contains(needle) {
        return css.to_owned();
    }
    let mut out = String::with_capacity(css.len() + 16);
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find(needle) {
        let pos = cursor + rel;
        out.push_str(&css[cursor..pos]);
        out.push_str("<\\/");
        out.push_str(&css[pos + 2..pos + needle.len()]);
        cursor = pos + needle.len();
    }
    out.push_str(&css[cursor..]);
    out
}

/// Escapes `</script` and `<!--` inside an inlined `<script>` block.
fn escape_script_body(js: &str) -> String {
    let lower = js.to_ascii_lowercase();
    if !lower.contains("</script") && !js.contains("<!--") {
        return js.to_owned();
    }
    let mut out = String::with_capacity(js.len() + 16);
    let bytes = js.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if lower[i..].starts_with("</script") {
            out.push_str("<\\/");
            out.push_str(&js[i + 2..i + 8]);
            i += 8;
        } else if js[i..].starts_with("<!--") {
            out.push_str("<\\!--");
            i += 4;
        } else {
            let ch = js[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[derive(Clone, Debug)]
struct HtmlAttr {
    name: String,
    value: Option<String>,
    val_start: usize,
    val_end: usize,
    full_start: usize,
    full_end: usize,
}

/// Parses attributes inside the interior slice of a single opening tag (after the tag name and
/// before the closing `>` or `/>`).
fn parse_attrs(inside: &str) -> Vec<HtmlAttr> {
    let mut attrs = Vec::new();
    let bytes = inside.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'/' {
            break;
        }
        let full_start = i;
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = inside[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let val_end = i;
                if i < bytes.len() {
                    i += 1;
                }
                attrs.push(HtmlAttr {
                    name,
                    value: Some(inside[val_start..val_end].to_owned()),
                    val_start,
                    val_end,
                    full_start,
                    full_end: i,
                });
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                let val_end = i;
                attrs.push(HtmlAttr {
                    name,
                    value: Some(inside[val_start..val_end].to_owned()),
                    val_start,
                    val_end,
                    full_start,
                    full_end: i,
                });
            }
        } else {
            attrs.push(HtmlAttr {
                name,
                value: None,
                val_start: i,
                val_end: i,
                full_start,
                full_end: i,
            });
        }
    }
    attrs
}

/// Finds the closing `>` of an opening HTML tag starting at `start`, respecting quoted attributes.
fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

struct Budget<'a> {
    remaining_bytes: usize,
    remaining_fetches: usize,
    fetch: &'a mut dyn FnMut(&str) -> Option<Vec<u8>>,
}

impl<'a> Budget<'a> {
    fn load(&mut self, resolved_path: &str) -> Option<Vec<u8>> {
        if self.remaining_fetches == 0 || self.remaining_bytes == 0 {
            return None;
        }
        self.remaining_fetches -= 1;
        let bytes = (self.fetch)(resolved_path)?;
        if bytes.len() > MAX_SINGLE_ASSET_BYTES || bytes.len() > self.remaining_bytes {
            return None;
        }
        self.remaining_bytes -= bytes.len();
        Some(bytes)
    }

    fn load_data_uri(&mut self, resolved_path: &str, mime: &str) -> Option<String> {
        let bytes = self.load(resolved_path)?;
        let encoded_len = bytes.len().div_ceil(3).saturating_mul(4);
        if encoded_len > self.remaining_bytes + bytes.len() {
            return None;
        }
        let mut uri = String::with_capacity(mime.len() + 14 + encoded_len);
        uri.push_str("data:");
        uri.push_str(mime);
        uri.push_str(";base64,");
        STANDARD.encode_string(&bytes, &mut uri);
        Some(uri)
    }
}

fn inline_css_urls(css: &str, css_path: &str, min_depth: usize, budget: &mut Budget<'_>) -> String {
    let lower = css.to_ascii_lowercase();
    if !lower.contains("url(") {
        return css.to_owned();
    }
    let mut out = String::with_capacity(css.len());
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find("url(") {
        let start = cursor + rel;
        out.push_str(&css[cursor..start]);
        let arg_start = start + 4;
        let Some(end_rel) = css[arg_start..].find(')') else {
            out.push_str(&css[start..]);
            return out;
        };
        let arg_end = arg_start + end_rel;
        let raw_arg = css[arg_start..arg_end].trim();
        let unquoted = raw_arg
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                raw_arg
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(raw_arg);
        if let Some(resolved) = resolve_relative_path(css_path, unquoted, min_depth)
            && let Some(mime) = asset_mime(&resolved)
            && let Some(uri) = budget.load_data_uri(&resolved, mime)
        {
            out.push_str("url(\"");
            out.push_str(&uri);
            out.push_str("\")");
        } else {
            out.push_str(&css[start..=arg_end]);
        }
        cursor = arg_end + 1;
    }
    out.push_str(&css[cursor..]);
    out
}

/// Inlines local relative stylesheets, scripts, and images referenced by `html` using `fetch`.
/// External URLs, absolute paths, and directory-escape references are left untouched.
pub(super) fn inline_html_assets(
    html: &str,
    base_file: &str,
    min_depth: usize,
    fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> String {
    let mut budget = Budget {
        remaining_bytes: MAX_TOTAL_INLINED_BYTES,
        remaining_fetches: MAX_LOCAL_ASSETS,
        fetch,
    };
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut deferred_scripts: Vec<String> = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let Some(rel_lt) = html[i..].find('<') else {
            out.push_str(&html[i..]);
            break;
        };
        let lt = i + rel_lt;
        out.push_str(&html[i..lt]);

        if html[lt..].starts_with("<!--") {
            if let Some(end_rel) = html[lt + 4..].find("-->") {
                let end = lt + 4 + end_rel + 3;
                out.push_str(&html[lt..end]);
                i = end;
            } else {
                out.push_str(&html[lt..]);
                break;
            }
            continue;
        }

        let Some(gt) = find_tag_end(html, lt) else {
            out.push_str(&html[lt..]);
            break;
        };
        let tag_slice = &html[lt..=gt];
        let tag_start = lt + 1;
        let mut name_end = tag_start;
        while name_end < gt && !bytes[name_end].is_ascii_whitespace() && bytes[name_end] != b'/' {
            name_end += 1;
        }
        let tag_name = &lower[tag_start..name_end];
        let inside_end = if gt > name_end && bytes[gt - 1] == b'/' {
            gt - 1
        } else {
            gt
        };
        let inside = &html[name_end..inside_end];

        match tag_name {
            "link" => {
                let attrs = parse_attrs(inside);
                let rel_val = attrs
                    .iter()
                    .find(|a| a.name == "rel")
                    .and_then(|a| a.value.as_deref())
                    .unwrap_or("");
                let is_stylesheet = rel_val
                    .split_ascii_whitespace()
                    .any(|token| token.eq_ignore_ascii_case("stylesheet"));
                let is_icon = rel_val
                    .split_ascii_whitespace()
                    .any(|token| token.eq_ignore_ascii_case("icon"));
                let href_attr = attrs.iter().find(|a| a.name == "href");

                if is_stylesheet
                    && let Some(href) = href_attr.and_then(|a| a.value.as_deref())
                    && let Some(resolved) = resolve_relative_path(base_file, href, min_depth)
                    && let Some(raw_css) = budget.load(&resolved)
                    && let Ok(css_text) = std::str::from_utf8(&raw_css)
                {
                    let with_urls = inline_css_urls(css_text, &resolved, min_depth, &mut budget);
                    out.push_str("<style>\n");
                    out.push_str(&escape_style_body(&with_urls));
                    out.push_str("\n</style>");
                    i = gt + 1;
                    continue;
                }
                if is_icon
                    && let Some(href_attr) = href_attr
                    && let Some(href) = href_attr.value.as_deref()
                    && let Some(resolved) = resolve_relative_path(base_file, href, min_depth)
                    && let Some(mime) = image_mime(&resolved)
                    && let Some(uri) = budget.load_data_uri(&resolved, mime)
                {
                    out.push_str(&html[lt..name_end]);
                    out.push_str(&inside[..href_attr.val_start]);
                    out.push_str(&uri);
                    out.push_str(&inside[href_attr.val_end..]);
                    out.push_str(&html[inside_end..=gt]);
                    i = gt + 1;
                    continue;
                }
                out.push_str(tag_slice);
                i = gt + 1;
            }
            "script" => {
                let attrs = parse_attrs(inside);
                let src_attr = attrs.iter().find(|a| a.name == "src");
                let close_pos = lower[gt + 1..].find("</script").map(|rel| gt + 1 + rel);
                if let Some(src_attr) = src_attr
                    && let Some(src) = src_attr.value.as_deref()
                    && let Some(close_start) = close_pos
                    && let Some(close_gt) = find_tag_end(html, close_start)
                    && html[gt + 1..close_start].trim().is_empty()
                    && let Some(resolved) = resolve_relative_path(base_file, src, min_depth)
                    && let Some(raw_js) = budget.load(&resolved)
                    && let Ok(js_text) = std::str::from_utf8(&raw_js)
                {
                    let is_module = attrs.iter().any(|a| {
                        a.name == "type"
                            && a.value
                                .as_deref()
                                .is_some_and(|v| v.trim().eq_ignore_ascii_case("module"))
                    });
                    let has_defer = !is_module && attrs.iter().any(|a| a.name == "defer");
                    let mut tag = String::with_capacity(js_text.len() + 32);
                    tag.push_str("<script");
                    tag.push_str(&inside[..src_attr.full_start]);
                    tag.push_str(&inside[src_attr.full_end..]);
                    tag.push_str(">\n");
                    tag.push_str(&escape_script_body(js_text));
                    tag.push_str("\n</script>");
                    if has_defer {
                        deferred_scripts.push(tag);
                    } else {
                        out.push_str(&tag);
                    }
                    i = close_gt + 1;
                    continue;
                }
                // Copy inline <script> body verbatim so `<` inside JS is not misparsed as HTML.
                if let Some(close_start) = close_pos
                    && let Some(close_gt) = find_tag_end(html, close_start)
                {
                    out.push_str(&html[lt..=close_gt]);
                    i = close_gt + 1;
                    continue;
                }
                out.push_str(tag_slice);
                i = gt + 1;
            }
            "style" => {
                if let Some(rel_close) = lower[gt + 1..].find("</style")
                    && let Some(close_gt) = find_tag_end(html, gt + 1 + rel_close)
                {
                    let css_body = &html[gt + 1..gt + 1 + rel_close];
                    let with_urls = inline_css_urls(css_body, base_file, min_depth, &mut budget);
                    out.push_str(tag_slice);
                    out.push_str(&escape_style_body(&with_urls));
                    out.push_str(&html[gt + 1 + rel_close..=close_gt]);
                    i = close_gt + 1;
                    continue;
                }
                out.push_str(tag_slice);
                i = gt + 1;
            }
            "img" | "source" => {
                let attrs = parse_attrs(inside);
                if let Some(src_attr) = attrs.iter().find(|a| a.name == "src")
                    && let Some(src) = src_attr.value.as_deref()
                    && let Some(resolved) = resolve_relative_path(base_file, src, min_depth)
                    && let Some(mime) = image_mime(&resolved)
                    && let Some(uri) = budget.load_data_uri(&resolved, mime)
                {
                    out.push_str(&html[lt..name_end]);
                    out.push_str(&inside[..src_attr.val_start]);
                    out.push_str(&uri);
                    out.push_str(&inside[src_attr.val_end..]);
                    out.push_str(&html[inside_end..=gt]);
                    i = gt + 1;
                    continue;
                }
                out.push_str(tag_slice);
                i = gt + 1;
            }
            _ => {
                if !deferred_scripts.is_empty()
                    && tag_slice.starts_with("</")
                    && lower[lt + 2..gt].trim() == "body"
                {
                    for script in deferred_scripts.drain(..) {
                        out.push_str(&script);
                        out.push('\n');
                    }
                }
                out.push_str(tag_slice);
                i = gt + 1;
            }
        }
    }

    for script in deferred_scripts {
        out.push('\n');
        out.push_str(&script);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn is_html_filename_matches_html_and_htm_case_insensitively() {
        assert!(is_html_filename("index.html"));
        assert!(is_html_filename("PRIVACY.HTM"));
        assert!(is_html_filename("zh/index.Html"));
        assert!(!is_html_filename("html"));
        assert!(!is_html_filename("style.css"));
        assert!(!is_html_filename("main.js"));
    }

    #[test]
    fn relative_path_resolution_enforces_root_boundaries_and_blocks_external_urls() {
        assert_eq!(
            resolve_relative_path("bots/main/outputs/zh/index.html", "../style.css?v=2#top", 2)
                .as_deref(),
            Some("bots/main/outputs/style.css")
        );
        assert_eq!(
            resolve_relative_path("bots/main/outputs/index.html", "./main.js", 2).as_deref(),
            Some("bots/main/outputs/main.js")
        );
        // Must not escape bots/<bot_id>/
        assert_eq!(
            resolve_relative_path("bots/main/outputs/index.html", "../../other/secret.js", 2),
            None
        );
        assert_eq!(
            resolve_relative_path("mine/site/index.html", "../../etc/passwd", 1),
            None
        );
        // Must reject external schemes and root-relative URLs
        for blocked in [
            "https://cdn.example.com/a.css",
            "http://example.com/a.js",
            "//cdn.example.com/a.js",
            "/etc/passwd",
            "data:text/css,body{}",
            "javascript:alert(1)",
        ] {
            assert_eq!(
                resolve_relative_path("bots/main/outputs/index.html", blocked, 2),
                None,
                "must block {blocked}"
            );
        }
    }

    #[test]
    fn an_unquoted_path_is_read_to_its_end() {
        let html = "<link href=css/app.css rel=stylesheet><script src=js/app.js></script>\
                    <img src=img/a.png><img src=img/a.png/>";
        let mut asked = Vec::new();
        let bundled = inline_html_assets(html, "bots/main/outputs/index.html", 2, &mut |path| {
            asked.push(path.to_owned());
            Some(b"/* found */".to_vec())
        });
        assert_eq!(
            asked,
            ["css/app.css", "js/app.js", "img/a.png", "img/a.png"]
                .map(|path| format!("bots/main/outputs/{path}")),
            "{bundled}"
        );
        assert!(!bundled.contains("src=img/a.png"), "{bundled}");
    }

    #[test]
    fn inline_html_assets_inlines_relative_css_js_images_and_escapes_closing_tags() {
        let mut files: HashMap<&str, Vec<u8>> = HashMap::new();
        files.insert(
            "bots/main/outputs/style.css",
            b"body { background: url('img/bg.png'); } /* </style> */".to_vec(),
        );
        files.insert(
            "bots/main/outputs/main.js",
            b"console.log('</script><!-- ok');".to_vec(),
        );
        files.insert("bots/main/outputs/img/bg.png", vec![0x89, 0x50, 0x4E, 0x47]);
        files.insert(
            "bots/main/outputs/logo.svg",
            b"<svg xmlns='http://www.w3.org/2000/svg'></svg>".to_vec(),
        );

        let html = r#"<!doctype html>
<html>
<head>
  <link rel="stylesheet" href="../style.css">
  <link rel="stylesheet" href="https://evil.example/a.css">
  <script defer src="../main.js"></script>
</head>
<body>
  <img src="../logo.svg" alt="logo">
</body>
</html>"#;

        let bundled = inline_html_assets(
            html,
            "bots/main/outputs/zh/index.html",
            space_min_depth("bots/main/outputs/zh/index.html"),
            &mut |path| files.get(path).cloned(),
        );

        assert!(bundled.contains("<style>\nbody { background: url(\"data:image/png;base64,iVBORw==\"); } /* <\\/style> */\n</style>"));
        assert!(bundled.contains("href=\"https://evil.example/a.css\""));
        assert!(bundled.contains("src=\"data:image/svg+xml;base64,"));
        let script_pos = bundled
            .find("<script defer >\nconsole.log('<\\/script><\\!-- ok');\n</script>")
            .expect("inlined deferred script");
        let img_pos = bundled
            .find("<img src=\"data:image/svg+xml;base64,")
            .unwrap();
        let body_end = bundled.find("</body>").unwrap();
        assert!(
            script_pos > img_pos && script_pos < body_end,
            "deferred script in <head> should relocate before </body> so DOM is parsed first"
        );
    }
}
