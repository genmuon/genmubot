//! Local document content, using the same readers as the web baseline.
//! No backend session, API key, local path, account identity or write bridge enters the page.
use crate::content_host::CodePreviewKind;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use genmubot_client_core::{api::SandboxedPage, i18n::t, packed};
use serde_json::json;
use std::fmt::Write as _;
use std::sync::Mutex;

static ACTIVE_THEME: Mutex<Option<crate::theme::ThemeFingerprint>> = Mutex::new(None);

pub(crate) fn set_active_theme(s: &crate::model::State) {
    if let Ok(mut slot) = ACTIVE_THEME.lock() {
        *slot = Some(crate::theme::ThemeFingerprint::of(s));
    }
}

fn active_kit(dark: bool) -> rune_kit::Kit {
    let mut state = crate::model::State::default();
    if let Some(fp) = ACTIVE_THEME.lock().ok().and_then(|slot| slot.clone()) {
        fp.apply(&mut state);
    }
    state.dark = dark;
    state.theme_mode = if dark { "dark".into() } else { "light".into() };
    crate::theme::for_state(&state)
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let srgb = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

fn css_color(c: rune::Color) -> String {
    let r = linear_to_srgb_u8(c.r);
    let g = linear_to_srgb_u8(c.g);
    let b = linear_to_srgb_u8(c.b);
    let a = c.a.clamp(0.0, 1.0);
    if (a - 1.0).abs() < 0.001 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r},{g},{b},{a:.3})")
    }
}

fn mermaid_svg_for_preview(source: &str, k: &rune_kit::Kit) -> String {
    let md_style = rune_kit::markdown::MarkdownStyle::from_kit(k)
        .diagram(crate::theme::neutral_25(k), k.c.border_base, k.c.text_weak)
        .diagram_surface(
            crate::theme::inset_paper(k),
            rune::Color::TRANSPARENT,
            crate::theme::well_fill(k),
        )
        .diagram_font(rune::TextStyle::new(13.0, 500.0));
    rune_kit::mermaid::svg_bare(source, &md_style)
        .map(|raw| sanitize_svg(&raw))
        .unwrap_or_default()
}

const MAX_BYTES: usize = 25 * 1024 * 1024;
const MAX_CODE_PREVIEW_BYTES: usize = 512 * 1024;
const MAX_HTML_FILE_PREVIEW_BYTES: usize = 4 * 1024 * 1024;

fn viewer_js() -> String {
    packed!("viewer.js")
}

fn viewer_enhanced_js() -> String {
    packed!("viewer_enhanced.js")
}

// Both sandboxed viewers draw the same corners as the native controls around them.
fn corner_vars() -> String {
    use crate::theme::radius;
    format!(
        "--ui-radius-xs:{}px;--ui-radius-sm:{}px;--ui-radius-md:{}px;--ui-radius-lg:{}px;--ui-radius-pill:{}px;",
        radius::XS,
        radius::SM,
        radius::MD,
        radius::LG,
        radius::PILL
    )
}

fn viewer_css() -> String {
    packed!("viewer.css")
}

fn code_preview_js() -> String {
    packed!("code_preview.js")
}

fn code_preview_css() -> String {
    packed!("code_preview.css")
}

/// pdf.js with its worker and picture decoders. Decompressed on demand so ~2.2 MB does not
/// stay resident when no PDF is being opened.
fn pdf_js() -> String {
    packed!("pdf.js")
}

/// Adobe's predefined character maps by name, base64. Decompressed on demand (~1.5 MB).
fn pdf_cmaps() -> String {
    packed!("pdf.cmaps.json")
}

/// Escapes characters that could terminate or break out of an inline `<script>` JSON payload.
fn escape_script_json(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("\\u0026"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub dark: bool,
    pub font_size: f32,
    pub line: Option<(u32, u32)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dark: false,
            font_size: 14.0,
            line: None,
        }
    }
}

pub fn page(name: &str, bytes: &[u8], options: Options) -> Result<SandboxedPage, String> {
    if name.is_empty() || name.len() > 1024 || name.contains(['\0', '\r', '\n']) {
        return Err("文件名无效。".into());
    }
    if bytes.len() > MAX_BYTES {
        return Err(t("文件不能超过 25 MB", &[]));
    }
    let kind = crate::attachments::file_kind(name).ok_or_else(|| t("无法预览此文件", &[]))?;
    let mut random = [0; 24];
    getrandom::fill(&mut random).map_err(|_| "无法安全创建文件预览。".to_string())?;
    let nonce = STANDARD.encode(random);
    let policy = format!(
        "sandbox allow-scripts; default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; img-src data: blob:; media-src blob:; font-src 'none'; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
    );
    // Escape only the small metadata JSON; standard base64 (`A-Za-z0-9+/=`) contains none of
    // `&`, `<`, `>`, `"`, `\`, U+2028, or U+2029 and streams straight into the final HTML buffer.
    let target_line = options
        .line
        .filter(|&(start, _)| start >= 1)
        .map(|(start, end)| (start, end.max(start)));
    let mut meta_value = json!({
        "name": name,
        "kind": kind,
        "labels": {
            "failed": t("打不开这个文件", &[]),
            "empty": t("空表格", &[]),
            "rows": t("只显示前 {0} 行", &["{0}"]),
            "sheet": t("工作表", &[]),
            "noFiles": t("没有文件", &[]),
            "copy": t("复制", &[]),
            "copied": t("已复制", &[]),
            "copyFailed": t("复制失败", &[]),
            "fitWidth": t("适应宽度", &[]),
            "prevMatch": t("上一个", &[]),
            "nextMatch": t("下一个", &[]),
            "findPlaceholder": t("查找…", &[]),
            "closeSearch": t("关闭搜索", &[]),
            "toc": t("目录", &[]),
            "filterRows": t("筛选行…", &[]),
            "noMatches": t("无匹配", &[]),
            "pageIndicator": t("第 {0} / {1} 页", &["{0}", "{1}"]),
            "rendering": t("正在渲染…", &[]),
            "zoomIn": t("放大视图", &[]),
            "zoomOut": t("缩小视图", &[]),
        }
    });
    if let Some((start, end)) = target_line {
        meta_value["targetLine"] = json!([start, end]);
    }
    let meta = escape_script_json(&meta_value.to_string());
    let meta_prefix = meta
        .strip_suffix('}')
        .ok_or_else(|| "无法安全创建文件预览。".to_string())?;
    let font_size = if options.font_size.is_finite() {
        options.font_size.clamp(10.0, 24.0)
    } else {
        14.0
    };
    let palette = if options.dark {
        "--ui-ink:#f2f2f7;--ui-ink-2:#c5c5ce;--ui-ink-3:#aaaab7;--gm-raised-fill:#25252b;--gm-well-fill:#1e1e24;--gm-separator:#ffffff20;--gm-tint:#ffffff08;--ui-accent-ink:#a7b5ff;--ui-error:#ff6b6b;--ui-shimmer-base:#2a2a32;--ui-shimmer-hi:#34343f;--ui-glass:rgba(34,34,42,0.84);--ui-glass-border:rgba(255,255,255,0.12);--ui-glass-shadow:0 6px 22px rgba(0,0,0,0.38),0 1px 2px rgba(0,0,0,0.22);--ui-paper-shadow:0 4px 16px rgba(0,0,0,0.36),0 0 0 1px rgba(255,255,255,0.1);--ui-find-bg:rgba(250,204,21,0.34);--ui-find-active:rgba(249,115,22,0.78);--ui-zebra:rgba(255,255,255,0.03);"
    } else {
        "--ui-ink:#202026;--ui-ink-2:#62626b;--ui-ink-3:#85858e;--gm-raised-fill:#ffffff;--gm-well-fill:#f2f2f6;--gm-separator:#00000018;--gm-tint:#00000004;--ui-accent-ink:#4c5dd6;--ui-error:#c62828;--ui-shimmer-base:#f6f7fa;--ui-shimmer-hi:#eceff5;--ui-glass:rgba(255,255,255,0.82);--ui-glass-border:rgba(0,0,0,0.09);--ui-glass-shadow:0 4px 18px rgba(0,0,0,0.08),0 1px 2px rgba(0,0,0,0.04);--ui-paper-shadow:0 2px 10px rgba(0,0,0,0.07),0 0 0 1px rgba(0,0,0,0.06);--ui-find-bg:rgba(255,213,79,0.48);--ui-find-active:rgba(255,152,0,0.72);--ui-zebra:rgba(0,0,0,0.022);"
    };
    let css = viewer_css();
    let enhanced_script = viewer_enhanced_js();
    let viewer_script = (kind != "pdf").then(viewer_js);
    let base64_len = bytes.len().div_ceil(3).saturating_mul(4);
    let pdf_reserve = if kind == "pdf" { 4 * 1024 * 1024 } else { 0 };
    let script_reserve = viewer_script.as_ref().map_or(0, String::len) + enhanced_script.len();
    let mut html = String::with_capacity(
        2048 + policy.len()
            + palette.len()
            + css.len()
            + meta_prefix.len()
            + base64_len
            + pdf_reserve
            + script_reserve,
    );
    // The title and payload are text, never markup. The only executable source is bundled.
    let target_line_css = if target_line.is_some() {
        ".ui-code-line.is-target-line,.ui-sheet-table tr.is-target-line,.ui-markdown .is-target-line{background:var(--ui-find-bg);box-shadow:inset 3px 0 0 var(--ui-accent-ink);border-radius:var(--ui-radius-xs)}"
    } else {
        ""
    };
    let corners = corner_vars();
    let _ = write!(
        html,
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\"><meta name=\"referrer\" content=\"no-referrer\"><style>:root{{{palette}{corners}--ui-font-mono:ui-monospace,monospace;--gm-font-size-card-title:16px;--gm-font-size-control:13px;--gm-font-size-caption:12px;--ui-raise:0 1px 3px #0000000c;}}*{{box-sizing:border-box}}body{{margin:0;padding:20px 31px 32px;color:var(--ui-ink);background:transparent;font:{font_size}px/1.6 system-ui,'Noto Sans SC',sans-serif;overflow-wrap:anywhere}}button{{font:inherit;color:inherit;cursor:pointer;border:0;border-radius:var(--ui-radius-sm);background:var(--gm-well-fill);padding:4px 8px}}.ui-tabs{{display:flex;gap:4px;overflow-x:auto;margin-bottom:8px}}.ui-tabs [aria-selected=true]{{box-shadow:inset 0 0 0 1px var(--ui-accent-ink)}}.ui-note{{color:var(--ui-ink-3);font-size:12px}}.ui-error{{color:var(--ui-error)}}video,audio{{max-width:100%}}{css}{target_line_css}</style></head><body><main id=\"document\" aria-live=\"polite\" data-state=\"loading\"></main><script id=\"payload\" type=\"application/json\">{meta_prefix},\"data\":\""
    );
    STANDARD.encode_string(bytes, &mut html);
    html.push_str("\"}</script>");
    // Only a PDF reads these; every other page goes without their megabytes, and each
    // decompressed string drops right after appending.
    if kind == "pdf" {
        html.push_str("<script id=\"pdf-cmaps\" type=\"application/json\">");
        html.push_str(&pdf_cmaps());
        let _ = write!(html, "</script><script nonce=\"{nonce}\">");
        html.push_str(&pdf_js());
        html.push_str("</script>");
    }
    if let Some(script) = &viewer_script {
        let _ = write!(html, "<script nonce=\"{nonce}\">{script}</script>");
    }
    let _ = write!(html, "<script nonce=\"{nonce}\">{enhanced_script}</script>");
    if target_line.is_some() {
        let jump_script = r#"(()=>{let P=document.getElementById("payload"),R=document.getElementById("document");if(!P||!R)return;let H;try{H=JSON.parse(P.textContent||"{}")}catch{return}let T=H.targetLine;if(!Array.isArray(T)||T.length<2)return;let s=Math.max(1,Number(T[0])|0),e=Math.max(s,Number(T[1])|0),done=!1;function go(){if(done||R.dataset.state!=="ready")return;done=!0;let lines=R.querySelectorAll(".ui-code pre code > .ui-code-line");if(lines.length){let lo=Math.min(s,lines.length),hi=Math.min(e,lines.length),first=null;for(let i=lo;i<=hi;i++){let el=lines[i-1];if(el){el.classList.add("is-target-line");el.dataset.targetLine=String(i);if(!first)first=el}}if(first)requestAnimationFrame(()=>first.scrollIntoView({behavior:"auto",block:"center"}));return}let rows=R.querySelectorAll(".ui-sheet-table tbody > tr, table.ui-table tbody > tr");if(rows.length){let lo=Math.min(s,rows.length),hi=Math.min(e,rows.length),first=null;for(let i=lo;i<=hi;i++){let el=rows[i-1];if(el){el.classList.add("is-target-line");if(!first)first=el}}if(first)requestAnimationFrame(()=>first.scrollIntoView({behavior:"auto",block:"center"}));return}let md=R.querySelector(".ui-markdown");if(md&&typeof H.data==="string"&&H.data){try{let raw=new TextDecoder().decode(Uint8Array.from(atob(H.data),c=>c.charCodeAt(0))).split(/\r?\n/);let needle=(raw[Math.min(s,raw.length)-1]||"").replace(/^\s*(?:#{1,6}\s+|[-*+]\s+|\d+\.\s+|>\s+|`{3,}.*)/,"").trim();if(needle){for(let el of md.querySelectorAll("h1,h2,h3,h4,h5,h6,p,li,pre,blockquote,tr")){if((el.textContent||"").includes(needle)){el.classList.add("is-target-line");requestAnimationFrame(()=>el.scrollIntoView({behavior:"auto",block:"center"}));return}}}if(raw.length>1){let ratio=(Math.min(s,raw.length)-1)/(raw.length-1);requestAnimationFrame(()=>window.scrollTo(0,Math.max(0,(document.documentElement.scrollHeight-window.innerHeight)*ratio)))}}catch{}}}if(R.dataset.state==="ready")setTimeout(go,0);else{let mo=new MutationObserver(()=>{if(R.dataset.state==="ready"){mo.disconnect();setTimeout(go,0)}else if(R.dataset.state==="failed")mo.disconnect()});mo.observe(R,{attributes:!0,attributeFilter:["data-state"]})}})();"#;
        let _ = write!(html, "<script nonce=\"{nonce}\">{jump_script}</script>");
    }
    html.push_str("</body></html>");
    Ok(SandboxedPage {
        headers: vec![
            ("Content-Type".into(), "text/html; charset=utf-8".into()),
            ("Content-Security-Policy".into(), policy),
            ("Referrer-Policy".into(), "no-referrer".into()),
            ("X-Content-Type-Options".into(), "nosniff".into()),
            ("Cache-Control".into(), "no-store".into()),
        ],
        body: html.into_bytes(),
    })
}

const FORBIDDEN_SVG_CONTAINERS: &[&str] = &[
    "script",
    "foreignobject",
    "iframe",
    "object",
    "applet",
    "style",
    "animate",
    "set",
    "animatemotion",
    "animatetransform",
    "animatecolor",
    "discard",
    "handler",
    "listener",
];
const FORBIDDEN_SVG_VOID: &[&str] = &["embed", "meta", "link", "base"];
const ALLOWED_SVG_TAGS: &[&str] = &[
    "a",
    "circle",
    "clippath",
    "defs",
    "desc",
    "ellipse",
    "feblend",
    "fecolormatrix",
    "fecomponenttransfer",
    "fecomposite",
    "feconvolvematrix",
    "fediffuselighting",
    "fedisplacementmap",
    "fedistantlight",
    "fedropshadow",
    "feflood",
    "fefunca",
    "fefuncb",
    "fefuncg",
    "fefuncr",
    "fegaussianblur",
    "femerge",
    "femergenode",
    "femorphology",
    "feoffset",
    "fepointlight",
    "fespecularlighting",
    "fespotlight",
    "fetile",
    "feturbulence",
    "filter",
    "g",
    "line",
    "lineargradient",
    "marker",
    "mask",
    "metadata",
    "path",
    "pattern",
    "polygon",
    "polyline",
    "radialgradient",
    "rect",
    "stop",
    "svg",
    "switch",
    "symbol",
    "text",
    "textpath",
    "title",
    "tspan",
    "use",
];

fn xml_local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

fn is_allowed_svg_tag(tag_lower: &str) -> bool {
    let (prefix, local) = match tag_lower.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, tag_lower),
    };
    if local.contains(':') || !matches!(prefix, None | Some("svg")) {
        return false;
    }
    ALLOWED_SVG_TAGS.contains(&local)
}

/// Decodes HTML/XML character entities (including arbitrary-length leading-zero numeric
/// entities) and strips ASCII control/whitespace bytes so obfuscated schemes like
/// `java&#00000000000009;script:` or `java\tscript:` are detected reliably.
fn normalize_attr_scheme(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if bytes.get(i + 1) == Some(&b'#') {
                let is_hex = matches!(bytes.get(i + 2), Some(b'x' | b'X'));
                let digit_start = i + if is_hex { 3 } else { 2 };
                let mut k = digit_start;
                while k < bytes.len()
                    && ((is_hex && bytes[k].is_ascii_hexdigit())
                        || (!is_hex && bytes[k].is_ascii_digit()))
                {
                    k += 1;
                }
                if k > digit_start {
                    let digits = &value[digit_start..k];
                    let trimmed = digits.trim_start_matches('0');
                    let code = if trimmed.is_empty() {
                        Some(0u32)
                    } else if is_hex && trimmed.len() <= 6 {
                        u32::from_str_radix(trimmed, 16).ok()
                    } else if !is_hex && trimmed.len() <= 7 {
                        trimmed.parse::<u32>().ok()
                    } else {
                        None
                    };
                    if let Some(ch) = code.and_then(char::from_u32) {
                        decoded.push(ch);
                    }
                    i = if bytes.get(k) == Some(&b';') {
                        k + 1
                    } else {
                        k
                    };
                    continue;
                }
            } else if let Some(semi) = bytes[i..].iter().position(|&b| b == b';')
                && semi <= 16
            {
                let entity = &value[i + 1..i + semi];
                if let Some(ch) = decode_named_entity(entity) {
                    decoded.push(ch);
                    i += semi + 1;
                    continue;
                }
            }
        }
        let ch = value[i..].chars().next().unwrap();
        decoded.push(ch);
        i += ch.len_utf8();
    }
    decoded
        .chars()
        .filter(|ch| !ch.is_ascii_control() && !ch.is_ascii_whitespace())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn decode_named_entity(entity: &str) -> Option<char> {
    if entity.eq_ignore_ascii_case("colon") {
        return Some(':');
    }
    if entity.eq_ignore_ascii_case("tab") {
        return Some('\t');
    }
    if entity.eq_ignore_ascii_case("newline") {
        return Some('\n');
    }
    if entity.eq_ignore_ascii_case("amp") {
        return Some('&');
    }
    if entity.eq_ignore_ascii_case("lt") {
        return Some('<');
    }
    if entity.eq_ignore_ascii_case("gt") {
        return Some('>');
    }
    if entity.eq_ignore_ascii_case("quot") {
        return Some('"');
    }
    if entity.eq_ignore_ascii_case("apos") {
        return Some('\'');
    }
    None
}

fn has_dangerous_uri(value: &str) -> bool {
    let norm = normalize_attr_scheme(value);
    norm.contains("javascript:") || norm.contains("vbscript:") || norm.contains("data:")
}

fn is_safe_svg_href(value: &str) -> bool {
    let norm = normalize_attr_scheme(value);
    if norm.is_empty() {
        return false;
    }
    if has_dangerous_uri(value) {
        return false;
    }
    // Only allow internal fragment links (#grad, #clip) — never http://, https://, //, file:, etc.
    norm.starts_with('#')
}

fn sanitize_svg_css(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    let bytes = css.as_bytes();
    while i < bytes.len() {
        let rest = &css[i..];
        let probe: String = rest
            .chars()
            .take(12)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if probe.starts_with("@import") {
            if let Some(end) = rest.find([';', '\n']) {
                i += end + 1;
            } else {
                break;
            }
            continue;
        }
        if probe.starts_with("expression(") {
            if let Some(end) = rest.find(')') {
                i += end + 1;
            } else {
                break;
            }
            continue;
        }
        if probe.starts_with("url(") {
            if let Some(end) = rest.find(')') {
                let inside = rest[4..end].trim().trim_matches(|c| c == '"' || c == '\'');
                if is_safe_svg_href(inside) {
                    out.push_str(&rest[..=end]);
                }
                i += end + 1;
                continue;
            } else {
                break;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    let out = strip_case_insensitive(&out, "javascript:");
    strip_case_insensitive(&out, "vbscript:")
}

fn strip_case_insensitive(input: &str, needle_lower: &str) -> String {
    let needle = needle_lower.as_bytes();
    if needle.is_empty() || input.len() < needle.len() {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + needle.len() <= bytes.len()
            && bytes[i..i + needle.len()]
                .iter()
                .zip(needle.iter())
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            i += needle.len();
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_closing_tag_end(input: &str, from: usize, local_lower: &str) -> usize {
    let bytes = input.as_bytes();
    let mut i = from;
    while i + 2 < bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' {
            let mut k = i + 2;
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            let name_start = k;
            while k < bytes.len()
                && (bytes[k].is_ascii_alphanumeric() || matches!(bytes[k], b':' | b'_' | b'-'))
            {
                k += 1;
            }
            let close_name = &input[name_start..k];
            if !close_name.is_empty()
                && xml_local_name(close_name).eq_ignore_ascii_case(local_lower)
                && (k == bytes.len()
                    || bytes[k].is_ascii_whitespace()
                    || matches!(bytes[k], b'>' | b'/'))
            {
                if let Some(rel) = bytes[k..].iter().position(|&b| b == b'>') {
                    return k + rel + 1;
                }
                return bytes.len();
            }
        }
        i += 1;
    }
    bytes.len()
}

fn escape_attr_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_svg_once(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // Strip XML/HTML comments.
        if input[i..].starts_with("<!--") {
            if let Some(rel) = input[i + 4..].find("-->") {
                i = i + 4 + rel + 3;
            } else {
                break;
            }
            continue;
        }

        // Strip processing instructions and DOCTYPE/CDATA declarations.
        if bytes.get(i + 1).is_some_and(|&b| b == b'?' || b == b'!') {
            if let Some(rel) = bytes[i + 2..].iter().position(|&b| b == b'>') {
                i = i + 2 + rel + 1;
            } else {
                break;
            }
            continue;
        }

        // Closing tag: </name...>
        if bytes.get(i + 1) == Some(&b'/') {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let name_start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b':' | b'_' | b'-'))
            {
                j += 1;
            }
            let name = &input[name_start..j];
            let lower = name.to_ascii_lowercase();
            let local = xml_local_name(&lower);
            let end = bytes[j..]
                .iter()
                .position(|&b| b == b'>')
                .map_or(bytes.len(), |rel| j + rel + 1);
            if !name.is_empty()
                && !FORBIDDEN_SVG_CONTAINERS.contains(&local)
                && !FORBIDDEN_SVG_VOID.contains(&local)
                && is_allowed_svg_tag(&lower)
            {
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            i = end;
            continue;
        }

        // Opening or self-closing tag: <name ...>
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let name_start = j;
        while j < bytes.len()
            && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b':' | b'_' | b'-'))
        {
            j += 1;
        }
        if j == name_start {
            // Bare `<` that does not begin a tag name: keep as literal `&lt;` so later passes
            // cannot combine it with following letters into a `<script` tag.
            out.push_str("&lt;");
            i += 1;
            continue;
        }
        let tag_name = &input[name_start..j];
        let tag_lower = tag_name.to_ascii_lowercase();

        // Parse attributes up to closing `>` (or EOF for unclosed tags).
        let mut attrs: Vec<(String, Option<String>)> = Vec::new();
        let mut self_closing = false;
        let mut closed = false;
        let mut malformed_nested = false;
        while j < bytes.len() {
            while j < bytes.len() && (bytes[j].is_ascii_whitespace() || bytes[j] == b'/') {
                if bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'>') {
                    self_closing = true;
                    j += 1;
                    break;
                }
                j += 1;
            }
            if j >= bytes.len() {
                break;
            }
            if bytes[j] == b'<' {
                // Encountered a nested `<` before closing `>` (e.g., `<scr<script>`):
                // abandon this malformed tag fragment so the inner `<` is parsed cleanly.
                malformed_nested = true;
                break;
            }
            if bytes[j] == b'>' {
                closed = true;
                j += 1;
                break;
            }
            let attr_start = j;
            while j < bytes.len()
                && !bytes[j].is_ascii_whitespace()
                && !matches!(bytes[j], b'=' | b'>' | b'/' | b'<')
            {
                j += 1;
            }
            if j == attr_start {
                let ch = input[j..].chars().next().unwrap();
                j += ch.len_utf8();
                continue;
            }
            let attr_name = &input[attr_start..j];
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let attr_val = if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    j += 1;
                    let val_start = j;
                    while j < bytes.len() && bytes[j] != quote {
                        j += 1;
                    }
                    let val = &input[val_start..j];
                    if j < bytes.len() && bytes[j] == quote {
                        j += 1;
                    }
                    Some(val.to_owned())
                } else {
                    let val_start = j;
                    while j < bytes.len()
                        && !bytes[j].is_ascii_whitespace()
                        && !matches!(bytes[j], b'>' | b'<')
                        && !(bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'>'))
                    {
                        j += 1;
                    }
                    Some(input[val_start..j].to_owned())
                }
            } else {
                None
            };
            if attr_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
                && !has_dangerous_uri(attr_name)
            {
                attrs.push((attr_name.to_owned(), attr_val));
            }
        }

        if malformed_nested {
            i = j;
            continue;
        }

        let tag_local = xml_local_name(&tag_lower);
        if FORBIDDEN_SVG_CONTAINERS.contains(&tag_local) {
            i = if self_closing || !closed {
                j
            } else {
                find_closing_tag_end(input, j, tag_local)
            };
            continue;
        }
        if FORBIDDEN_SVG_VOID.contains(&tag_local) {
            i = j;
            continue;
        }
        let has_foreign_xmlns = attrs.iter().any(|(name, val)| {
            name.eq_ignore_ascii_case("xmlns")
                && val.as_deref().is_some_and(|v| {
                    let trimmed = v.trim();
                    !trimmed.is_empty()
                        && !trimmed.eq_ignore_ascii_case("http://www.w3.org/2000/svg")
                })
        });
        if has_foreign_xmlns {
            i = if self_closing || !closed {
                j
            } else {
                find_closing_tag_end(input, j, tag_local)
            };
            continue;
        }
        if !is_allowed_svg_tag(&tag_lower) {
            i = j;
            continue;
        }

        // Emit sanitized opening/self-closing tag.
        out.push('<');
        out.push_str(tag_name);
        for (attr_name, attr_val) in attrs {
            let lower = attr_name.to_ascii_lowercase();
            let attr_local = xml_local_name(&lower);
            // Strip every inline on* event handler (with or without namespace prefix).
            if lower.starts_with("on") || attr_local.starts_with("on") {
                continue;
            }
            if let Some(val) = attr_val {
                if lower == "xmlns" {
                    if !val
                        .trim()
                        .eq_ignore_ascii_case("http://www.w3.org/2000/svg")
                    {
                        continue;
                    }
                } else if lower.starts_with("xmlns:") {
                    let trimmed = val.trim();
                    if !trimmed.eq_ignore_ascii_case("http://www.w3.org/2000/svg")
                        && !trimmed.eq_ignore_ascii_case("http://www.w3.org/1999/xlink")
                    {
                        continue;
                    }
                }
                if has_dangerous_uri(&val) {
                    continue;
                }
                if matches!(
                    attr_local,
                    "href" | "src" | "action" | "formaction" | "poster"
                ) && !is_safe_svg_href(&val)
                {
                    continue;
                }
                let final_val = if matches!(
                    attr_local,
                    "style"
                        | "fill"
                        | "stroke"
                        | "filter"
                        | "clip-path"
                        | "mask"
                        | "marker-start"
                        | "marker-mid"
                        | "marker-end"
                        | "cursor"
                ) {
                    sanitize_svg_css(&val)
                } else {
                    val
                };
                out.push(' ');
                out.push_str(&attr_name);
                out.push_str("=\"");
                out.push_str(&escape_attr_value(&final_val));
                out.push('"');
            } else if lower != "xmlns" && !lower.starts_with("xmlns:") {
                out.push(' ');
                out.push_str(&attr_name);
            }
        }
        if self_closing {
            out.push_str("/>");
        } else if closed {
            out.push('>');
        }
        i = j;
    }

    out
}

/// Sanitizes untrusted SVG markup before embedding it in the offline SVG preview page.
/// Strips `<script>`, `<foreignObject>`, `<iframe/object/embed/meta/link/base>`, all `on*`
/// event handlers, `javascript:`/`vbscript:` URIs, and external `http://`/`https://` `href`
/// references while preserving safe SVG shapes and internal `#id` fragment links.
pub fn sanitize_svg(raw: &str) -> String {
    let mut current = raw.to_owned();
    for _ in 0..8 {
        let next = sanitize_svg_once(&current);
        if next == current {
            return next;
        }
        current = next;
    }
    // Every pass still joined something new: nested to outlast them, so none of it is shown.
    String::new()
}

// Use the same sanitizer for code and diagrams. An image needs a namespace and, when
// only a viewBox is supplied, dimensions. Never reinterpret malformed XML as HTML.
fn svg_image(mut xml: String) -> String {
    const SVG: &str = "http://www.w3.org/2000/svg";
    let Ok(doc) = resvg::usvg::roxmltree::Document::parse(&xml) else {
        return String::new();
    };
    let root = doc.root_element();
    let tag = root.tag_name();
    if tag.name() != "svg" || !matches!(tag.namespace(), None | Some(SVG)) {
        return String::new();
    }

    let mut extra = String::new();
    if tag.namespace().is_none() {
        extra.push_str(&format!(" xmlns=\"{SVG}\""));
    }
    if root.attribute("width").is_none()
        && root.attribute("height").is_none()
        && let Some(view) = root.attribute("viewBox")
    {
        let mut parts = view
            .split([',', ' ', '\t', '\r', '\n'])
            .filter(|s| !s.is_empty());
        let numbers = [(); 4].map(|_| parts.next()?.parse::<f64>().ok());
        if let [Some(_), Some(_), Some(w), Some(h)] = numbers
            && parts.next().is_none()
            && w.is_finite()
            && h.is_finite()
            && w > 0.
            && h > 0.
        {
            extra.push_str(&format!(
                " width=\"{}\" height=\"{}\"",
                w.clamp(120., 960.),
                h.clamp(80., 720.)
            ));
        }
    }
    if !extra.is_empty() {
        let start = root.range().start;
        let end = xml[start..]
            .find([' ', '\t', '\r', '\n', '/', '>'])
            .unwrap();
        xml.insert_str(start + end, &extra);
    }
    xml
}

/// Builds a 100% offline, zero-network sandboxed preview page for HTML, SVG, Mermaid, or LaTeX
/// code blocks inside the isolated content WebView host.
pub fn code_preview(
    kind: CodePreviewKind,
    source: &str,
    title: &str,
    options: Options,
) -> Result<SandboxedPage, String> {
    if source.len() > MAX_CODE_PREVIEW_BYTES {
        return Err(t("文件太大，打不开", &[]));
    }
    build_code_preview(
        kind,
        source,
        None,
        title,
        &t("预览", &[]),
        &t("源码", &[]),
        options,
    )
}

/// Builds a 100% offline, zero-network sandboxed preview page for an opened `.html`/`.htm` file
/// with a Webpage / Code toggle. `source` is the original unmodified file shown in the Code tab,
/// while `rendered_html` may inline sibling local CSS/JS/images for the sandboxed Webpage iframe.
pub fn html_file_preview(
    source: &str,
    rendered_html: &str,
    title: &str,
    options: Options,
) -> Result<SandboxedPage, String> {
    if source.len() > MAX_HTML_FILE_PREVIEW_BYTES
        || rendered_html.len() > MAX_HTML_FILE_PREVIEW_BYTES
    {
        return Err(t("文件太大，打不开", &[]));
    }
    let rendered = (rendered_html != source).then_some(rendered_html);
    build_code_preview(
        CodePreviewKind::Html,
        source,
        rendered,
        title,
        &t("网页", &[]),
        &t("代码", &[]),
        options,
    )
}

fn build_code_preview(
    kind: CodePreviewKind,
    source: &str,
    rendered_html: Option<&str>,
    title: &str,
    preview_label: &str,
    source_label: &str,
    options: Options,
) -> Result<SandboxedPage, String> {
    let mut random = [0; 24];
    getrandom::fill(&mut random).map_err(|_| t("无法安全创建文件预览。", &[]))?;
    let nonce = STANDARD.encode(random);
    let frame_src = if kind == CodePreviewKind::Html {
        "'self' about:"
    } else {
        "'none'"
    };
    let policy = format!(
        "sandbox allow-scripts; default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src {frame_src}; object-src 'none'; base-uri 'none'; form-action 'none'"
    );
    let k = active_kit(options.dark);
    let (kind_str, sanitized_svg) = match kind {
        CodePreviewKind::Html => ("html", String::new()),
        CodePreviewKind::Svg => ("svg", svg_image(sanitize_svg(source))),
        CodePreviewKind::Mermaid => ("svg", svg_image(mermaid_svg_for_preview(source, &k))),
        CodePreviewKind::Latex => ("latex", String::new()),
    };
    let mut payload_obj = json!({
        "kind": kind_str,
        "title": title,
        "source": source,
        "sanitizedSvg": sanitized_svg,
        "labels": {
            "preview": preview_label,
            "source": source_label,
            "copy": t("复制", &[]),
            "copied": t("已复制", &[]),
            "zoomIn": t("放大预览", &[]),
            "zoomOut": t("缩小预览", &[]),
            "zoomReset": t("重置缩放", &[]),
            "previewFailed": t("预览失败", &[]),
        }
    });
    if let Some(rendered) = rendered_html
        && let Some(map) = payload_obj.as_object_mut()
    {
        map.insert("renderedHtml".into(), json!(rendered));
    }
    let payload = escape_script_json(&payload_obj.to_string());
    let font_size = if options.font_size.is_finite() {
        options.font_size.clamp(10.0, 24.0)
    } else {
        14.0
    };
    let palette = format!(
        "--ui-ink:{};--ui-ink-2:{};--ui-ink-3:{};--gm-raised-fill:{};--gm-well-fill:{};--gm-separator:{};--gm-tint:{};--ui-accent-ink:{};",
        css_color(k.c.text_base),
        css_color(k.c.text_weak),
        css_color(k.c.text_muted),
        css_color(crate::theme::raised_fill(&k)),
        css_color(crate::theme::well_fill(&k)),
        css_color(crate::theme::separator(&k)),
        css_color(k.c.text_base.alpha(if options.dark { 0.035 } else { 0.02 })),
        css_color(k.c.text_accent),
    );
    let html_frame = if kind == CodePreviewKind::Html {
        "<iframe id=\"html-frame\" class=\"cp-frame\" sandbox=\"allow-scripts\" referrerpolicy=\"no-referrer\"></iframe>"
    } else {
        ""
    };
    let mermaid_stage_css = if kind == CodePreviewKind::Mermaid {
        ".cp-stage.cp-bg-light,.cp-stage.cp-bg-dark{background:transparent;color:var(--ui-ink)}"
    } else {
        ""
    };
    let css = code_preview_css();
    let script = code_preview_js();
    let mut html = String::with_capacity(
        2048 + policy.len()
            + palette.len()
            + css.len()
            + mermaid_stage_css.len()
            + payload.len()
            + script.len(),
    );
    let corners = corner_vars();
    let _ = write!(
        html,
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\"><meta name=\"referrer\" content=\"no-referrer\"><style>:root{{{palette}{corners}}}*{{box-sizing:border-box}}body{{margin:0;color:var(--ui-ink);background:transparent;font:{font_size}px/1.6 system-ui,'Noto Sans SC',sans-serif}}{css}{mermaid_stage_css}</style></head><body><main id=\"preview-root\" class=\"cp-shell\">{html_frame}</main><script id=\"preview-payload\" type=\"application/json\">{payload}</script><script nonce=\"{nonce}\">{script}</script></body></html>"
    );
    Ok(SandboxedPage {
        headers: vec![
            ("Content-Type".into(), "text/html; charset=utf-8".into()),
            ("Content-Security-Policy".into(), policy),
            ("Referrer-Policy".into(), "no-referrer".into()),
            ("X-Content-Type-Options".into(), "nosniff".into()),
            ("Cache-Control".into(), "no-store".into()),
        ],
        body: html.into_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_html_attachment_remains_base64_text() {
        let marker = "<script>fetch('https://example.invalid/leak')</script>";
        let page = page(
            "</script><script>alert(1)</script>.html",
            marker.as_bytes(),
            Options::default(),
        )
        .unwrap();
        let html = String::from_utf8(page.body).unwrap();
        assert!(!html.contains(marker));
        assert!(!html.contains("\"name\":\"</script>"));
        assert!(html.contains("\\u003c/script\\u003e"));
        assert!(html.contains("\"kind\":\"text\""));
        assert!(html.contains(&STANDARD.encode(marker)));
    }

    #[test]
    fn every_page_uses_new_nonce_and_zero_network_or_write_permissions() {
        let first = page("a.txt", b"test", Options::default()).unwrap();
        let second = page("a.txt", b"test", Options::default()).unwrap();
        let csp = |page: &SandboxedPage| {
            page.headers
                .iter()
                .find(|(key, _)| key == "Content-Security-Policy")
                .unwrap()
                .1
                .clone()
        };
        assert_ne!(csp(&first), csp(&second));
        let csp = csp(&first);
        for rule in [
            "default-src 'none'",
            "connect-src 'none'",
            "frame-src 'none'",
            "form-action 'none'",
            "base-uri 'none'",
            "object-src 'none'",
        ] {
            assert!(csp.contains(rule));
        }
        assert!(!csp.contains("unsafe-eval"));
        assert!(!csp.contains("http:"));
        let body = String::from_utf8(first.body).unwrap();
        assert!(!body.contains("window.ipc"));
        assert!(!body.contains("GENMUBOT_PORT"));
    }

    #[test]
    fn packed_pdf_reader_opens_as_the_files_it_was() {
        assert!(pdf_js() == include_str!("../assets/documents/pdf.js"));
        assert!(pdf_cmaps() == include_str!("../assets/documents/pdf.cmaps.json"));
        assert!(viewer_js() == include_str!("../assets/documents/viewer.js"));
        assert!(viewer_enhanced_js() == include_str!("../assets/documents/viewer_enhanced.js"));
        assert!(viewer_css() == include_str!("../assets/documents/viewer.css"));
        assert!(code_preview_js() == include_str!("../assets/documents/code_preview.js"));
        assert!(code_preview_css() == include_str!("../assets/documents/code_preview.css"));
    }

    #[test]
    fn single_pass_html_builder_produces_valid_json_and_base64_without_double_escaping() {
        let name = "a&b<c>\"d\"\u{2028}\u{2029}.txt";
        // Include bytes that produce `+`, `/`, and `=` in standard base64.
        let data: Vec<u8> = (0u8..=255).chain([0xfb, 0xff, 0xfe]).collect();
        let built = page(name, &data, Options::default()).unwrap();
        let html = String::from_utf8(built.body).unwrap();
        let start = html
            .find("<script id=\"payload\" type=\"application/json\">")
            .unwrap()
            + "<script id=\"payload\" type=\"application/json\">".len();
        let end = start + html[start..].find("</script>").unwrap();
        let raw_json = &html[start..end];
        assert!(!raw_json.contains('<'));
        assert!(!raw_json.contains('>'));
        assert!(!raw_json.contains('&'));
        assert!(!raw_json.contains('\u{2028}'));
        assert!(!raw_json.contains('\u{2029}'));
        assert!(!html.contains("id=\"pdf-cmaps\""));

        let parsed: serde_json::Value = serde_json::from_str(raw_json).unwrap();
        assert_eq!(parsed["name"].as_str(), Some(name));
        assert_eq!(parsed["kind"].as_str(), Some("text"));
        let decoded = STANDARD.decode(parsed["data"].as_str().unwrap()).unwrap();
        assert_eq!(decoded, data);

        let pdf_page = page("report.pdf", b"%PDF-1.4\n", Options::default()).unwrap();
        let pdf_html = String::from_utf8(pdf_page.body).unwrap();
        assert!(pdf_html.contains("id=\"pdf-cmaps\""));
    }

    #[test]
    fn rejects_unknown_and_invalid_names() {
        for name in ["x.exe", "", "x\n.txt"] {
            assert!(page(name, b"x", Options::default()).is_err());
        }
        assert!(page("x.txt", &vec![0; MAX_BYTES + 1], Options::default()).is_err());
    }

    fn extract_csp_nonce(page: &SandboxedPage) -> (String, String) {
        let csp = page
            .headers
            .iter()
            .find(|(key, _)| key == "Content-Security-Policy")
            .unwrap()
            .1
            .clone();
        let marker = "script-src 'nonce-";
        let start = csp.find(marker).unwrap() + marker.len();
        let end = start + csp[start..].find('\'').unwrap();
        (csp.clone(), csp[start..end].to_owned())
    }

    fn extract_payload_json(html: &str) -> serde_json::Value {
        let marker = "<script id=\"payload\" type=\"application/json\">";
        let start = html.find(marker).unwrap() + marker.len();
        let end = start + html[start..].find("</script>").unwrap();
        serde_json::from_str(&html[start..end]).unwrap()
    }

    #[test]
    fn full_pdf_preview_uses_enhanced_reader_with_same_nonce_and_strict_csp() {
        let built = page("report.pdf", b"%PDF-1.4\n", Options::default()).unwrap();
        let (csp, nonce) = extract_csp_nonce(&built);
        for rule in [
            "sandbox allow-scripts",
            "default-src 'none'",
            "connect-src 'none'",
            "font-src 'none'",
            "frame-src 'none'",
        ] {
            assert!(csp.contains(rule), "missing CSP rule: {rule}");
        }
        let html = String::from_utf8(built.body).unwrap();
        let enhanced = viewer_enhanced_js();
        let script = viewer_js();
        assert!(html.contains("id=\"pdf-cmaps\""));
        assert!(html.contains("pdfjsWorker"));
        assert!(html.contains(&format!("<script nonce=\"{nonce}\">{enhanced}</script>")));
        // Full PDF view runs viewer_enhanced.js directly without viewer.js's bare canvas stack.
        assert!(!html.contains(&script));

        let payload = extract_payload_json(&html);
        assert_eq!(payload["kind"].as_str(), Some("pdf"));
        assert!(payload.get("peek").is_none());
        let labels = payload["labels"].as_object().unwrap();
        for key in [
            "fitWidth",
            "prevMatch",
            "nextMatch",
            "findPlaceholder",
            "noMatches",
            "pageIndicator",
            "rendering",
            "zoomIn",
            "zoomOut",
        ] {
            assert!(
                labels
                    .get(key)
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.is_empty()),
                "missing label {key}"
            );
        }
    }

    #[test]
    fn full_non_pdf_previews_include_enhanced_script_and_localized_labels() {
        let script = viewer_js();
        let enhanced = viewer_enhanced_js();
        let cases = [
            ("doc.docx", "word"),
            ("sheet.xlsx", "sheet"),
            ("deck.pptx", "slides"),
            ("book.epub", "book"),
            ("logo.svg", "picture"),
            ("readme.md", "text"),
            ("config.json", "text"),
        ];
        for (name, expected_kind) in cases {
            let built = page(name, b"{}", Options::default()).unwrap();
            let (csp, nonce) = extract_csp_nonce(&built);
            assert!(csp.contains("connect-src 'none'"));
            assert!(csp.contains("default-src 'none'"));
            let html = String::from_utf8(built.body).unwrap();
            assert!(
                html.contains(&format!(
                    "<script nonce=\"{nonce}\">{script}</script><script nonce=\"{nonce}\">{enhanced}</script>"
                )),
                "expected viewer.js + viewer_enhanced.js for {name}"
            );
            let payload = extract_payload_json(&html);
            assert_eq!(payload["kind"].as_str(), Some(expected_kind));
            let labels = payload["labels"].as_object().unwrap();
            for key in ["toc", "filterRows", "copy", "noFiles"] {
                assert!(
                    labels
                        .get(key)
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| !s.is_empty()),
                    "{name}: missing label {key}"
                );
            }
        }
    }

    #[test]
    fn sanitize_svg_strips_dangerous_markup_and_preserves_safe_shapes() {
        let dirty = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\" onload=\"alert(1)\">",
            "<defs><linearGradient id=\"g1\"><stop offset=\"0%\" stop-color=\"#4c5dd6\"/></linearGradient></defs>",
            "<script>fetch('https://evil.invalid')</script>",
            "<FOREIGNOBJECT><body><img src=x onerror=alert(2)></body></FOREIGNOBJECT>",
            "<scr<script></script>ipt>alert(3)</script>",
            "<a href=\"javascript:alert(4)\" xlink:href=\"https://evil.invalid/track\"><circle cx=\"50\" cy=\"50\" r=\"40\" fill=\"url(#g1)\" onclick=\"steal()\"/></a>",
            "<use href=\"#g1\" xlink:href=\"http://evil.invalid/x.svg#a\"/>",
            "<rect/onmouseover=alert(5) width=\"10\" height=\"10\"/>",
            "</svg>"
        );
        let clean = sanitize_svg(dirty);
        let lower = clean.to_ascii_lowercase();
        assert!(!lower.contains("<script"));
        assert!(!lower.contains("<foreignobject"));
        assert!(!lower.contains("javascript:"));
        assert!(!lower.contains("onload="));
        assert!(!lower.contains("onclick="));
        assert!(!lower.contains("onerror="));
        assert!(!lower.contains("onmouseover="));
        assert!(!lower.contains("https://evil.invalid"));
        assert!(!lower.contains("http://evil.invalid"));
        // Safe SVG shapes and internal #id references survive.
        assert!(clean.contains("<circle"));
        assert!(clean.contains("fill=\"url(#g1)\""));
        assert!(clean.contains("href=\"#g1\""));
    }

    #[test]
    fn sanitize_svg_blocks_entity_padding_namespaces_smil_style_and_xhtml() {
        let dirty = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:x=\"http://www.w3.org/1999/xlink\">",
            "<svg:script>alert(1)</svg:script>",
            "<svg:foreignObject><div xmlns=\"http://www.w3.org/1999/xhtml\"><img src=x onerror=alert(2)></div></svg:foreignObject>",
            "<style>.cp-bar{display:none!important}</style>",
            "<set attributeName=\"href\" to=\"javascript:alert(3)\"/>",
            "<animate attributeName=\"href\" values=\"javascript:alert(4)\"/>",
            "<animateMotion path=\"M0,0\"/><animateTransform type=\"rotate\"/><discard begin=\"0s\"/>",
            "<a href=\"java&#00000000000009;script:alert(5)\" x:href=\"java\tscript:alert(6)\">",
            "<use x:href=\"https://evil.invalid/x.svg#a\" xlink:href=\"data:text/html,<script>alert(7)</script>\"/>",
            "<circle cx=\"10\" cy=\"10\" r=\"8\" fill=\"#4c5dd6\"/>",
            "</a>",
            "<a xmlns=\"http://www.w3.org/1999/xhtml\" href=\"https://evil.invalid\">spoof</a>",
            "<div xmlns=\"http://www.w3.org/1999/xhtml\">hidden</div>",
            "</svg>"
        );
        let clean = sanitize_svg(dirty);
        let lower = clean.to_ascii_lowercase();
        for forbidden in [
            "script",
            "foreignobject",
            "<style",
            "cp-bar",
            "<set",
            "<animate",
            "<discard",
            "javascript:",
            "data:text/html",
            "https://evil.invalid",
            "x:href",
            "http://www.w3.org/1999/xhtml",
            "<div",
            "spoof",
            "hidden",
        ] {
            assert!(
                !lower.contains(forbidden),
                "unexpected `{forbidden}` survived in: {clean}"
            );
        }
        assert!(clean.contains("<circle"));
    }

    #[test]
    fn sanitize_svg_leaves_a_label_that_names_a_scheme_and_no_such_attribute() {
        let chart =
            "<svg><text x=\"4\" y=\"20\">JavaScript: 62%</text><text>VBScript: 4%</text></svg>";
        assert_eq!(sanitize_svg(chart), chart);
        assert_eq!(
            sanitize_svg(
                "<svg><rect javascript:x vbscript:y=\"1\" fill=\"javascript:z\" width=\"5\"/></svg>"
            ),
            "<svg><rect width=\"5\"/></svg>"
        );
    }

    #[test]
    fn sanitize_svg_keeps_no_address_from_a_style_nested_deeper_than_its_passes() {
        let mut nested = "@import;".to_owned();
        for depth in 1..12 {
            for style in [
                format!("javajava{nested}script:script:"),
                format!("fill:url{nested}(https://evil.test/x)"),
            ] {
                let clean = sanitize_svg(&format!("<svg><rect style=\"{style}\"/></svg>"));
                assert!(
                    !clean.contains("script:") && !clean.contains("evil.test"),
                    "{depth} deep: {clean}"
                );
            }
            nested = format!("@imp{nested}ort;");
        }
    }

    #[test]
    fn svg_images_are_standalone_and_only_well_formed_svg_is_drawn() {
        let chart = svg_image(sanitize_svg(r#"<svg viewBox="0 0,1000,40"><path/></svg>"#));
        assert!(chart.contains(r#"xmlns="http://www.w3.org/2000/svg""#));
        assert!(chart.contains(r#"width="960" height="80""#));
        let multiline = svg_image("<svg\nviewBox=\"0 0 280 135\"/>".into());
        assert!(multiline.starts_with("<svg xmlns="));
        assert!(resvg::usvg::roxmltree::Document::parse(&multiline).is_ok());
        let sized = r#"<svg xmlns="http://www.w3.org/2000/svg" width="72" viewBox="0 0 90 100"/>"#;
        assert_eq!(svg_image(sized.into()), sized);
        for invalid in ["", "<svg><g></svg>", "<g><svg/></g>", "<svg/><svg/>"] {
            assert!(svg_image(sanitize_svg(invalid)).is_empty());
        }
    }

    #[test]
    fn code_preview_enforces_offline_csp_and_isolation_for_all_kinds() {
        let html_source = "<h1>Hello</h1><script>document.title='</script><script>pwn()'</script>";
        for (kind, src) in [
            (CodePreviewKind::Html, html_source),
            (
                CodePreviewKind::Svg,
                "<svg onload=\"alert(1)\"><script>x()</script><circle r=\"10\"/></svg>",
            ),
            (
                CodePreviewKind::Mermaid,
                "flowchart TD\nA[Start] --> B[End]",
            ),
            (CodePreviewKind::Latex, "$$\\frac{a}{b} + \\sqrt{x}$$"),
        ] {
            let built = code_preview(kind, src, "Preview Title", Options::default()).unwrap();
            let second = code_preview(kind, src, "Preview Title", Options::default()).unwrap();
            let csp_of = |page: &SandboxedPage| {
                page.headers
                    .iter()
                    .find(|(k, _)| k == "Content-Security-Policy")
                    .unwrap()
                    .1
                    .clone()
            };
            let csp = csp_of(&built);
            assert_ne!(
                csp,
                csp_of(&second),
                "each code preview needs a fresh nonce"
            );
            assert!(csp.contains("default-src 'none'"));
            assert!(csp.contains("connect-src 'none'"));
            assert!(csp.contains("object-src 'none'"));
            assert!(csp.contains("base-uri 'none'"));
            assert!(csp.contains("form-action 'none'"));
            assert!(csp.contains("script-src 'nonce-"));
            assert!(!csp.contains("script-src 'unsafe-inline'"));
            assert!(!csp.contains("http:"));
            assert!(!csp.contains("https:"));
            assert!(!csp.contains("unsafe-eval"));
            assert!(!csp.contains("allow-same-origin"));
            if kind == CodePreviewKind::Html {
                assert!(csp.contains("frame-src 'self' about:"));
                assert!(!csp.contains("frame-src 'self' data:"));
                assert!(!csp.contains("frame-src 'self' blob:"));
            } else {
                assert!(csp.contains("frame-src 'none'"));
            }

            // Must satisfy the native WebView code-preview document policy.
            let body = String::from_utf8(built.body.clone()).unwrap();
            assert!(crate::content_host::Document::from_code_preview(built).is_ok());
            assert!(body.contains("<script nonce=\""));
            let payload_start = body
                .find("<script id=\"preview-payload\" type=\"application/json\">")
                .unwrap()
                + "<script id=\"preview-payload\" type=\"application/json\">".len();
            let payload_end = payload_start + body[payload_start..].find("</script>").unwrap();
            let raw_payload = &body[payload_start..payload_end];
            assert!(!raw_payload.contains("</script>"));
            assert!(!raw_payload.contains('<'));
            let parsed: serde_json::Value = serde_json::from_str(raw_payload).unwrap();
            assert_eq!(parsed["source"].as_str(), Some(src));

            if kind == CodePreviewKind::Html {
                assert!(body.contains("sandbox=\"allow-scripts\""));
                assert!(!body.contains("allow-same-origin"));
                assert!(!body.contains("allow-top-navigation"));
                assert!(!body.contains("allow-popups"));
                assert!(body.contains("referrerpolicy=\"no-referrer\""));
            }
            if kind == CodePreviewKind::Svg {
                let sanitized = parsed["sanitizedSvg"]
                    .as_str()
                    .unwrap()
                    .to_ascii_lowercase();
                assert!(!sanitized.contains("<script"));
                assert!(!sanitized.contains("onload="));
                assert!(sanitized.contains("<circle"));
            }
            // The bundled offline renderer is present without any external CDN URL
            // (only standard W3C XML namespace URIs for SVG and MathML are allowed).
            assert!(body.contains("latexToMathML"));
            let without_xmlns = body
                .replace("http://www.w3.org/2000/svg", "")
                .replace("http://www.w3.org/1998/Math/MathML", "");
            assert!(!without_xmlns.contains("https://"));
            assert!(!without_xmlns.contains("http://"));
        }

        // Oversized code blocks are rejected before synchronous sanitization.
        let huge = "a".repeat(MAX_CODE_PREVIEW_BYTES + 1);
        assert!(code_preview(CodePreviewKind::Svg, &huge, "Huge", Options::default()).is_err());
    }

    #[test]
    fn mermaid_code_preview_renders_all_supported_diagram_types_via_sanitized_svg() {
        let diagrams = [
            "flowchart TD\nA[Start] --> B[End]",
            "sequenceDiagram\nAlice->>Bob: Hello",
            "stateDiagram-v2\n[*] --> Idle\nIdle --> Active",
            "classDiagram\nclass Order {\n+int id\n}",
            "erDiagram\nUSER ||--o{ ORDER : places",
            "gantt\ntitle Plan\ndateFormat YYYY-MM-DD\nsection A\nTask :a1, 2026-01-01, 3d",
            "pie title Mix\n\"A\" : 60\n\"B\" : 40",
            "mindmap\n  root((App))\n    Chat\n    Space",
            "timeline\n  title History\n  2025 : Alpha\n  2026 : Beta",
            "gitGraph\n  commit\n  branch dev\n  checkout dev\n  commit",
            "journey\n  title Onboarding\n  section Sign in\n    Open app: 5: Owner",
            "quadrantChart\n  title Priority\n  x-axis Low --> High\n  y-axis Low --> High\n  Item: [0.7, 0.8]",
            "sankey-beta\nSource,Target,12",
            "xychart-beta\n  title \"Trend\"\n  x-axis [Q1, Q2]\n  y-axis \"Count\" 0 --> 20\n  bar [8, 16]",
            "block-beta\n  columns 2\n  A B",
            "requirementDiagram\n  requirement test_req {\n  id: 1\n  text: Verify\n  risk: low\n  verifymethod: test\n  }",
            "C4Context\n  Person(user, \"Owner\")\n  System(app, \"Genmubot\")\n  Rel(user, app, \"Uses\")",
        ];
        for dark in [false, true] {
            for src in diagrams {
                assert!(
                    rune_kit::mermaid::supported(src),
                    "expected supported: {src}"
                );
                let built = code_preview(
                    CodePreviewKind::Mermaid,
                    src,
                    "Mermaid",
                    Options {
                        dark,
                        ..Options::default()
                    },
                )
                .unwrap();
                let body = String::from_utf8(built.body).unwrap();
                assert!(
                    body.contains(
                        ".cp-stage.cp-bg-light,.cp-stage.cp-bg-dark{background:transparent"
                    ),
                    "mermaid stage must keep themed transparent ground"
                );
                let marker = "<script id=\"preview-payload\" type=\"application/json\">";
                let start = body.find(marker).unwrap() + marker.len();
                let end = start + body[start..].find("</script>").unwrap();
                let parsed: serde_json::Value = serde_json::from_str(&body[start..end]).unwrap();
                assert_eq!(parsed["kind"].as_str(), Some("svg"));
                assert_eq!(parsed["source"].as_str(), Some(src));
                let svg = parsed["sanitizedSvg"].as_str().unwrap();
                assert!(svg.contains("<svg"), "missing svg for {src}");
                assert!(!svg.to_ascii_lowercase().contains("<script"));
            }
        }
    }

    #[test]
    fn html_file_preview_supports_webpage_and_code_toggle_with_inlined_render() {
        let source = "<!doctype html><link rel=\"stylesheet\" href=\"style.css\"><h1>Hi</h1>";
        let rendered = "<!doctype html><style>h1{color:red}</style><h1>Hi</h1><script></script>";
        let built = html_file_preview(source, rendered, "index.html", Options::default())
            .expect("html_file_preview builds");
        let csp = built
            .headers
            .iter()
            .find(|(k, _)| k == "Content-Security-Policy")
            .unwrap()
            .1
            .clone();
        assert!(csp.contains("frame-src 'self' about:"));
        assert!(csp.contains("connect-src 'none'"));
        assert!(csp.contains("default-src 'none'"));
        assert!(!csp.contains("allow-same-origin"));

        let body = String::from_utf8(built.body.clone()).unwrap();
        assert!(crate::content_host::Document::from_code_preview(built).is_ok());

        let payload_start = body
            .find("<script id=\"preview-payload\" type=\"application/json\">")
            .unwrap()
            + "<script id=\"preview-payload\" type=\"application/json\">".len();
        let payload_end = payload_start + body[payload_start..].find("</script>").unwrap();
        let raw_payload = &body[payload_start..payload_end];
        assert!(!raw_payload.contains("</script>"));
        assert!(!raw_payload.contains('<'));
        let parsed: serde_json::Value = serde_json::from_str(raw_payload).unwrap();
        assert_eq!(parsed["kind"].as_str(), Some("html"));
        assert_eq!(parsed["source"].as_str(), Some(source));
        assert_eq!(parsed["renderedHtml"].as_str(), Some(rendered));
        assert_eq!(parsed["labels"]["preview"].as_str(), Some("网页"));
        assert_eq!(parsed["labels"]["source"].as_str(), Some("代码"));
        assert_eq!(parsed["labels"]["copy"].as_str(), Some("复制"));

        // When rendered_html matches source, renderedHtml is omitted to avoid duplicating payload.
        let same = html_file_preview(source, source, "index.html", Options::default()).unwrap();
        let same_body = String::from_utf8(same.body).unwrap();
        let start = same_body
            .find("<script id=\"preview-payload\" type=\"application/json\">")
            .unwrap()
            + "<script id=\"preview-payload\" type=\"application/json\">".len();
        let end = start + same_body[start..].find("</script>").unwrap();
        let same_parsed: serde_json::Value = serde_json::from_str(&same_body[start..end]).unwrap();
        assert!(same_parsed.get("renderedHtml").is_none());

        // Oversized rendered bundles are rejected cleanly.
        let huge = "a".repeat(MAX_HTML_FILE_PREVIEW_BYTES + 1);
        assert!(html_file_preview("<p>ok</p>", &huge, "huge.html", Options::default()).is_err());
    }

    #[test]
    fn dark_and_light_palettes_emit_theme_aware_error_shimmer_and_preview_tokens() {
        let light_doc = String::from_utf8(
            page(
                "notes.md",
                b"# Hi\n",
                Options {
                    dark: false,
                    ..Options::default()
                },
            )
            .unwrap()
            .body,
        )
        .unwrap();
        let dark_doc = String::from_utf8(
            page(
                "notes.md",
                b"# Hi\n",
                Options {
                    dark: true,
                    ..Options::default()
                },
            )
            .unwrap()
            .body,
        )
        .unwrap();
        for token in ["--ui-error:", "--ui-shimmer-base:", "--ui-shimmer-hi:"] {
            assert!(light_doc.contains(token), "light doc missing {token}");
            assert!(dark_doc.contains(token), "dark doc missing {token}");
        }
        assert!(light_doc.contains("--ui-error:#c62828;"));
        assert!(dark_doc.contains("--ui-error:#ff6b6b;"));
        assert!(light_doc.contains("--ui-shimmer-base:#f6f7fa;"));
        assert!(dark_doc.contains("--ui-shimmer-base:#2a2a32;"));

        let dark_cp = String::from_utf8(
            code_preview(
                CodePreviewKind::Html,
                "<p>hi</p>",
                "HTML",
                Options {
                    dark: true,
                    ..Options::default()
                },
            )
            .unwrap()
            .body,
        )
        .unwrap();
        let css = code_preview_css();
        let frame_rule = css
            .split(".cp-frame")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect(".cp-frame rule");
        assert!(frame_rule.contains("background: #ffffff;"));
        assert!(!dark_cp.contains("--cp-frame-bg"));
    }

    /// The on* attribute names left in sanitized markup. The sanitizer writes every value in
    /// double quotes with `"`, `<` and `>` escaped, so what sits between two quotes is a value
    /// and never an attribute: `a="&quot; onclick="` is one attribute named `a`.
    fn event_handlers(clean: &str) -> Vec<String> {
        let mut found = Vec::new();
        for segment in clean.split('<').skip(1) {
            let tag = segment.split('>').next().unwrap_or(segment);
            // Odd pieces are the quoted values.
            let names = tag.split('"').step_by(2).collect::<Vec<_>>().join(" ");
            for name in names.split_whitespace().skip(1) {
                let name = name.trim_end_matches(['=', '/']).to_ascii_lowercase();
                if name.starts_with("on") || name.rsplit(':').next().unwrap().starts_with("on") {
                    found.push(name);
                }
            }
        }
        found
    }

    /// The property test's own counterexample (prefix "", payload `"a='`, suffix ""): the quote
    /// in the payload closes `onload` early and leaves `a='" onclick='`, one attribute whose
    /// value holds the text ` onclick=`. Nothing is leaked: the value is written back escaped,
    /// and the old check that searched the tag's text for `onclick=` was wrong.
    #[test]
    fn sanitize_svg_keeps_handler_text_inside_an_attribute_value() {
        let clean = sanitize_svg(
            "<svg onload=\"\"a='\" onclick=''><rect onload=\"x\" ev:onclick=\"y\" width=\"5\"/></svg>",
        );
        assert_eq!(
            clean,
            "<svg a=\"&quot; onclick=\"><rect width=\"5\"/></svg>"
        );
        assert!(event_handlers(&clean).is_empty());
        // The check itself still sees a handler that is a real attribute.
        assert_eq!(
            event_handlers("<svg a=\"1\" onclick=\"x\"><rect ev:onLoad=\"y\" onfocus/></svg>"),
            ["onclick", "ev:onload", "onfocus"]
        );
    }

    /// What is written inside tags. The words between them are text and may name a scheme.
    fn tags(clean: &str) -> String {
        let tag = |rest: &str| rest.split('>').next().unwrap_or(rest).to_owned();
        clean.split('<').skip(1).map(tag).collect()
    }

    mod proptests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(96))]

            #[test]
            fn sanitize_svg_never_panics_and_strips_dangerous_constructs(
                prefix in any::<String>(),
                payload in any::<String>(),
                suffix in any::<String>(),
            ) {
                let arbitrary = sanitize_svg(&prefix);
                let arb_lower = arbitrary.to_ascii_lowercase();
                prop_assert!(!arb_lower.contains("<script"));
                prop_assert!(!arb_lower.contains("<foreignobject"));
                prop_assert!(!tags(&arb_lower).contains("javascript:"));

                let adversarial = format!(
                    "<svg onload=\"{payload}\" onclick='{prefix}'><script>{payload}</script><foreignObject>{suffix}</foreignObject><a href=\"javascript:{payload}\" xlink:href=\"https://evil.test/{payload}\"><rect/onload=1 width=\"5\"/></a>{prefix}</svg>"
                );
                let clean = sanitize_svg(&adversarial);
                let lower = clean.to_ascii_lowercase();
                prop_assert!(!lower.contains("<script"));
                prop_assert!(!lower.contains("<foreignobject"));
                prop_assert!(!tags(&lower).contains("javascript:"));
                // No tag keeps an on* attribute.
                let handlers = event_handlers(&clean);
                prop_assert!(handlers.is_empty(), "leaked {handlers:?} in {clean}");
            }
        }
    }

    /// The separate browser suite requires these exact production-generated pages.
    /// Normal unit tests do not open a browser or write outside their temporary fixtures.
    #[test]
    fn emit_browser_fixtures_when_requested() {
        let Some(directory) = std::env::var_os("RUNE_DOCUMENT_FIXTURES") else {
            return;
        };
        let directory = std::path::PathBuf::from(directory);
        assert!(directory.is_absolute());
        std::fs::create_dir_all(&directory).unwrap();
        for (name, kind, source) in [
            (
                "chart.svg",
                CodePreviewKind::Svg,
                r#"<svg viewBox="0 0 280 135"><rect width="75" height="56"/></svg>"#,
            ),
            (
                "chart.mermaid",
                CodePreviewKind::Mermaid,
                "flowchart TD\nA[Start] --> B[End]",
            ),
        ] {
            let preview = code_preview(kind, source, name, Options::default()).unwrap();
            std::fs::write(
                directory.join(format!("{name}.headers.json")),
                serde_json::to_vec(&preview.headers).unwrap(),
            )
            .unwrap();
            std::fs::write(directory.join(format!("{name}.html")), preview.body).unwrap();
        }
        let cases: &[(&str, &[u8])] = &[
            ("word.docx", include_bytes!("../tests/office/libreoffice.docx")),
            ("sheet.xlsx", include_bytes!("../tests/office/libreoffice.xlsx")),
            ("slides.pptx", include_bytes!("../tests/office/libreoffice.pptx")),
            ("crowded.pptx", include_bytes!("../tests/office/crowded.pptx")),
            ("table.csv", "名称,值\n中文,3\n\"多行\n内容\",4\n".as_bytes()),
            ("unsafe.html", b"<script>window.documentPwned=true;fetch('https://example.invalid/leak')</script><iframe src='file:///etc/passwd'></iframe>"),
            ("links.md", b"# Safe heading\n\n[unsafe](javascript:alert(1)) ![remote image](https://example.invalid/tracker.png)\n\n<script>window.documentPwned=true</script>\n\n| A | B |\n| - | - |\n| 1 | 2 |"),
            ("invalid.docx", b"not a zip"),
            ("old.doc", include_bytes!("../tests/office/old.doc")),
            ("old.xls", include_bytes!("../tests/office/old.xls")),
            ("old.ppt", include_bytes!("../tests/office/old.ppt")),
            ("open.odt", include_bytes!("../tests/office/open.odt")),
            // Any zip lists its files; this one happens to be a document.
            ("files.zip", include_bytes!("../tests/office/libreoffice.docx")),
            ("notes.ipynb", br##"{"nbformat":4,"cells":[{"cell_type":"markdown","source":["# Sales"]},{"cell_type":"code","source":"df","outputs":[{"output_type":"execute_result","data":{"text/html":"<table><tr><td>1</td></tr></table><script>window.documentPwned=true</script><img src=x onerror='window.documentPwned=true'>"}}]}]}"##),
            ("dark.svg", b"<svg xmlns='http://www.w3.org/2000/svg' width='90' height='60'><script>window.documentPwned=true</script><circle cx='30' cy='30' r='20' fill='#111'/><image href='https://example.invalid/leak.png' width='9' height='9'/></svg>"),
            ("sjis.csv", b"\x82\xb2\x90\xbf\x8b\x81\x8f\x91,\x8b\xe0\x8a\x7a\r\n\x83\x65\x83\x58\x83\x67,100"),
            ("taiwan.csv", b"\xb5\x6f\xb2\xbc\xaa\xf7\xc3\x42\xa6\x58\xad\x70,1"),
            ("bom.txt", b"\xff\xfe\x0d\x54\x4d\x52\x09\x00\x24\x50"),
        ];
        for (name, data) in cases {
            let page = page(name, data, Options::default()).unwrap();
            std::fs::write(
                directory.join(format!("{name}.headers.json")),
                serde_json::to_vec(&page.headers).unwrap(),
            )
            .unwrap();
            std::fs::write(directory.join(format!("{name}.html")), page.body).unwrap();
        }
        let rows = (0..2002)
            .map(|index| format!("row{index},value\n"))
            .collect::<String>();
        let headings = (0..40)
            .map(|index| format!("## Part {index}\n\ntext\n\n"))
            .collect::<String>();
        // JSON on one line that ends too early, and one with a number no float holds.
        let broken = r#"{"a": 1,"b":[tru e,  2],"c":"x"#.to_string();
        let exact = r#"{"id":12345678901234567890,"list":[1.10,{}]}"#.to_string();
        let deep = "[".repeat(3000) + &"]".repeat(3000);
        for (name, text) in [
            ("long.csv", rows),
            ("long.md", headings),
            ("broken.json", broken),
            ("exact.json", exact),
            ("deep.json", deep),
        ] {
            let long = page(name, text.as_bytes(), Options::default()).unwrap();
            std::fs::write(
                directory.join(format!("{name}.headers.json")),
                serde_json::to_vec(&long.headers).unwrap(),
            )
            .unwrap();
            std::fs::write(directory.join(format!("{name}.html")), long.body).unwrap();
        }
        let shape = pdf_file(&[
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Resources << >> /Contents 4 0 R >>",
            "<< /Length 24 >>\nstream\n0.2 0.3 0.8 rg 10 10 80 50 re f\nendstream",
        ]);
        // Japanese in a font the file names but does not carry, as office suites and invoice
        // generators write it: keyed by Unicode, by Shift_JIS and by the registry's character ids.
        let japanese = |encoding: &str, text: &str| {
            let stream = format!("BT /F1 24 Tf 20 120 Td <{text}> Tj ET");
            pdf_file(&[
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
                &format!(
                    "<< /Length {} >>\nstream\n{stream}\nendstream",
                    stream.len()
                ),
                &format!(
                    "<< /Type /Font /Subtype /Type0 /BaseFont /MS-Mincho /Encoding /{encoding} /DescendantFonts [6 0 R] >>"
                ),
                "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /MS-Mincho /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> /FontDescriptor 7 0 R /DW 1000 >>",
                "<< /Type /FontDescriptor /FontName /MS-Mincho /Flags 6 /FontBBox [0 -141 1000 859] /ItalicAngle 0 /Ascent 859 /Descent -141 /CapHeight 700 /StemV 80 >>",
            ])
        };
        let words = |rotate: u32, stream: &str| {
            [
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Rotate {rotate} /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> /Contents "
                ),
                format!(
                    "<< /Length {} >>\nstream\n{stream}\nendstream",
                    stream.len()
                ),
            ]
        };
        // Two columns whose lines sit side by side, a word broken over two lines, a last line that
        // stops short, and a second page.
        let left = "BT /F1 10 Tf 14 TL 30 260 Td (The left column starts with a) Tj T* (sentence that wraps and hyphen-) Tj T* (ates one word before it ends.) Tj T* (Short.) Tj ET";
        let right = "BT /F1 10 Tf 14 TL 220 260 Td (The right column is a separate) Tj T* (text and must stay out of the) Tj T* (selection on its left side.) Tj ET";
        let [front, front_text] = words(0, &format!("{left}\n{right}"));
        let [back, back_text] = words(0, "BT /F1 10 Tf 30 260 Td (Second page.) Tj ET");
        let columns = pdf_file(&[
            &format!("{front}5 0 R >>"),
            &format!("{back}6 0 R >>"),
            &front_text,
            &back_text,
        ]);
        let [turned, turned_text] = words(
            90,
            "BT /F1 10 Tf 14 TL 30 260 Td (Turned text wraps onto) Tj T* (a second line.) Tj ET",
        );
        let turned = pdf_file(&[&format!("{turned}4 0 R >>"), &turned_text]);
        // "Invoice 123" in an embedded TrueType subset (Liberation Sans, printed by Chromium).
        let embedded = include_bytes!("../tests/office/embedded-font.pdf").to_vec();
        // Three squares in the picture codings scanners write: JPEG 2000, fax (CCITT) and JBIG2.
        let scanned = include_bytes!("../tests/office/scanned.pdf").to_vec();
        for (name, data) in [
            ("page.pdf", shape),
            ("columns.pdf", columns),
            ("turned.pdf", turned),
            // One Japanese sentence that wraps onto a second line.
            (
                "wrapped.pdf",
                japanese(
                    "UniJIS-UCS2-H",
                    "8ACB6C4266F8306E65E54ED8306F> Tj 0 -30 Td <53414E8C6708306730593002",
                ),
            ),
            ("font.pdf", embedded),
            ("scanned.pdf", scanned),
            (
                "unicode.pdf",
                japanese("UniJIS-UCS2-H", "8ACB6C4266F8002065E5672C8A9E"),
            ),
            (
                "sjis.pdf",
                japanese("90ms-RKSJ-H", "90BF8B818F912093FA967B8CEA"),
            ),
            // あいうえお as Adobe-Japan1 character ids: only the registry's own table says
            // which characters these are.
            (
                "identity.pdf",
                japanese("Identity-H", "034B034D034F03510353"),
            ),
        ] {
            let page = page(name, &data, Options::default()).unwrap();
            std::fs::write(
                directory.join(format!("{name}.headers.json")),
                serde_json::to_vec(&page.headers).unwrap(),
            )
            .unwrap();
            std::fs::write(directory.join(format!("{name}.html")), page.body).unwrap();
        }
    }

    /// A complete PDF of a catalog, one page tree and these objects (numbered from 3, pages
    /// first), with offsets computed rather than relying on recovery.
    fn pdf_file(objects: &[&str]) -> Vec<u8> {
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![];
        let pages = objects
            .iter()
            .take_while(|object| object.starts_with("<< /Type /Page "))
            .count();
        let kids: String = (3..3 + pages).map(|page| format!("{page} 0 R ")).collect();
        let tree = format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>");
        let all = ["<< /Type /Catalog /Pages 2 0 R >>", &tree]
            .into_iter()
            .chain(objects.iter().copied());
        for (index, content) in all.enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{content}\nendobj\n", index + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
        );
        for offset in &offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Root 1 0 R /Size {} >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn page_with_target_line_embeds_payload_range_and_csp_safe_jump_script() {
        let built = page(
            "src/main.rs",
            b"fn first() {}\nfn second() {}\nfn third() {}\n",
            Options {
                dark: true,
                font_size: 14.0,
                line: Some((2, 3)),
            },
        )
        .unwrap();
        let (_, nonce) = extract_csp_nonce(&built);
        let html = String::from_utf8(built.body.clone()).unwrap();
        assert!(crate::content_host::Document::from_local(built).is_ok());
        let payload = extract_payload_json(&html);
        assert_eq!(payload["targetLine"], json!([2, 3]));
        assert!(html.contains(".ui-code-line.is-target-line"));
        assert!(html.contains(&format!(
            "<script nonce=\"{nonce}\">(()=>{{let P=document.getElementById(\"payload\")"
        )));
    }
}
