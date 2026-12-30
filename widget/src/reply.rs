//! A reply uses plain data, even when it contains controls. Never evaluate its contents as
//! a widget program. Both the desktop and history readers use this same bounded projection.
use serde_json::{json, Map, Value};
use std::{borrow::Cow, collections::HashSet, ops::Range};

/// A fenced block in a Bot's reply with this language is drawn as a card of widget parts.
pub const REPLY_CARD: &str = "genmubot-card";
/// Clickable guide action pills emitted at the end of a Cat assistant reply.
pub const CAT_ACTIONS: &str = "genmubot-cat-actions";
/// Room coordination plan blocks rendered as structured cards in the app.
pub const PLAN_FENCE: &str = "genmubot-plan";
// No reply part can register a script handler, URL or remote resource. The host binds
// controls by local field name, never by a program's handler ID.
const SHOWN: &[&str] = &[
    "card", "text", "rows", "row", "pairs", "steps", "badge", "icon", "stat", "stack", "columns",
    "spread", "grid", "spacer", "bars", "line", "ring", "progress", "empty", "diff", "draw",
];
const FIELDS: &[&str] = &[
    "slider", "check", "toggle", "input", "filter", "select", "details",
];
const TONES: &[&str] = &[
    "accent", "success", "warning", "danger", "info", "muted", "iris", "strong",
];
const GEOMETRY: &[&str] = &["rect", "circle", "arc", "line", "polygon", "label"];
const TEXT_PROPS: &[&str] = &[
    "title",
    "hero",
    "source",
    "label",
    "meta",
    "tag",
    "center",
    "placeholder",
    "caption",
    "alt",
];
const STRIPPED_PROPS: &[&str] = &[
    "press", "open", "fold", "folded", "cover", "logo", "image", "selected", "change", "submit",
    "move", "url", "src", "$h",
];
const DRAW_COLORS: &[&str] = &[
    "text", "muted", "accent", "surface", "success", "warning", "danger", "iris",
];
const REPLY_PARTS: usize = 400;
pub const REPLY_DEPTH: usize = 12;
pub const MAX_FIELDS: usize = 64;
pub const INPUT_BYTES: usize = 4096;
/// Keep the same per-card memory budget as a widget program, including incomplete replies.
pub const MAX_BYTES: usize = crate::CODE_LIMIT;
pub const RECENT_CARDS: usize = 5;

fn decolor(s: String) -> String {
    match toneless(Cow::Borrowed(&s)) {
        Cow::Borrowed(_) => s,
        Cow::Owned(clean) => clean,
    }
}

fn clean_val(v: &mut Value) {
    if v.is_number() {
        *v = Value::String(words(v));
    } else if let Some(s) = v.as_str() {
        if let Cow::Owned(clean) = toneless(Cow::Borrowed(s)) {
            *v = Value::String(clean);
        }
    }
}

fn find_tone(raw: &str) -> Option<&'static str> {
    let t = raw.trim();
    TONES.iter().copied().find(|n| n.eq_ignore_ascii_case(t))
}

#[derive(Default)]
struct ParseCtx {
    seen_keys: HashSet<String>,
    field_keys: HashSet<String>,
    when_fields: HashSet<String>,
    buttons: u8,
    has_when: bool,
    has_check: bool,
}

/// Keep native parts, local controls and host commands. Never propagate a script handler.
fn sanitize(node: &Value, depth: usize, left: &mut usize, ctx: &mut ParseCtx) -> Option<Value> {
    if depth > REPLY_DEPTH || *left == 0 {
        return None;
    }
    *left -= 1;
    if node.is_string() || node.is_number() {
        return Some(json!({"t":"text","p":{"value":decolor(words(node))}}));
    }
    let kind = node["t"].as_str()?;
    let mut props = node["p"].as_object().cloned().unwrap_or_default();
    let clean_val_prop = matches!(kind, "stat" | "text" | "badge" | "row" | "empty");
    for &name in TEXT_PROPS.iter().chain(clean_val_prop.then_some(&"value")) {
        if let Some(v) = props.get_mut(name) {
            clean_val(v);
        }
    }
    if let Some(s) = props.get_mut("value").and_then(|v| v.get_mut("suffix")) {
        clean_val(s);
    }
    if kind == "row" {
        match props.get_mut("notes").and_then(Value::as_array_mut) {
            Some(items) => {
                items.truncate(128);
                *items = items
                    .iter()
                    .filter_map(|item| {
                        let (first, tone) = match item {
                            Value::String(_) | Value::Number(_) => (item, None),
                            Value::Array(a) => (a.first()?, a.get(1).and_then(Value::as_str)),
                            Value::Object(o) => {
                                (o.get("text")?, o.get("tone").and_then(Value::as_str))
                            }
                            _ => return None,
                        };
                        (first.is_string() || first.is_number()).then(|| {
                            json!([
                                decolor(words(first)),
                                tone.and_then(find_tone).unwrap_or("")
                            ])
                        })
                    })
                    .collect();
            }
            None => {
                props.remove("notes");
            }
        }
    }
    // The names of a table's columns: a list for `pairs`, by field for `rows`.
    match props.get_mut("heads") {
        Some(Value::Object(names)) => names.values_mut().for_each(clean_val),
        Some(Value::Array(_)) | None => {}
        Some(_) => {
            props.remove("heads");
        }
    }
    for name in ["pairs", "items", "labels", "heads"] {
        if let Some(items) = props.get_mut(name).and_then(Value::as_array_mut) {
            items.truncate(128);
            for item in items {
                match item.as_array_mut() {
                    Some(pair) => pair.iter_mut().for_each(clean_val),
                    None => clean_val(item),
                }
            }
        }
    }
    if kind == "draw" {
        for shape in props
            .get_mut("shapes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(w) = shape.get_mut("label").and_then(|l| l.get_mut(2)) {
                clean_val(w);
            }
        }
    }
    if kind == "details" && !props.get("key").is_some_and(field_key) {
        props.insert(
            "key".into(),
            format!("_details_{}", REPLY_PARTS.saturating_sub(*left)).into(),
        );
    }
    let bad_diff = kind == "diff"
        && node["p"]["patch"]
            .as_str()
            .is_none_or(|s| s.len() > 32768 || s.lines().count() > 400);
    if (!SHOWN.contains(&kind) && !control(kind, &mut props))
        || (kind == "draw" && !valid_drawing(&props))
        || bad_diff
    {
        return None;
    }
    props.retain(|k, v| !STRIPPED_PROPS.contains(&k.as_str()) && v.get("$h").is_none());
    if !props.get("key").is_some_and(field_key) {
        props.remove("key");
    }
    if kind == "button" {
        if ctx.buttons >= 2 {
            return None;
        }
        props.insert("secondary".into(), Value::Bool(ctx.buttons > 0));
        ctx.buttons += 1;
    }
    if let Some(key) = props.get("key").and_then(Value::as_str) {
        if ctx.seen_keys.len() >= MAX_FIELDS || !ctx.seen_keys.insert(key.to_owned()) {
            return None;
        }
        if FIELDS.contains(&kind) {
            ctx.field_keys.insert(key.to_owned());
        }
    }
    ctx.has_check |= kind == "check";
    if let Some(when) = props.get("when") {
        ctx.has_when = true;
        ctx.when_fields
            .extend(when["field"].as_str().map(str::to_owned));
    }
    let parts: Vec<Value> = list(&node["c"])
        .iter()
        .filter_map(|p| sanitize(p, depth + 1, left, ctx))
        .collect();
    Some(json!({"t": kind, "p": props, "c": parts}))
}

/// A line without its line break, and the same without up to its leading spaces, and how many.
pub fn spaced(line: &str) -> (&str, usize) {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let start = trimmed.trim_start_matches(' ');
    (start, trimmed.len() - start.len())
}

/// The fence this line opens a code block with: its character and how many.
pub fn fence_opens(line: &str) -> Option<(char, usize)> {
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
pub fn fence_closes(line: &str, (marker, count): (char, usize)) -> bool {
    let (start, indent) = spaced(line);
    let closing = start.chars().take_while(|c| *c == marker).count();
    indent <= 3 && closing >= count && start[closing..].trim().is_empty()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn non_empty<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().filter(|s| !s.is_empty())
}

fn words(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0. && f.abs() < 1e15 => format!("{f:.0}"),
            _ => n.to_string(),
        },
        _ => String::new(),
    }
}

/// A point has to fit the plot, even when it is copied at its original precision.
pub fn chart_value(v: &Value) -> Option<f64> {
    v.as_f64().filter(|v| (*v as f32).is_finite())
}

/// Only an omitted scale means a percentage. An explicit scale must be positive.
pub fn share_values(p: &Value) -> Option<(f64, f64)> {
    let max = match p.get("max") {
        None => 100.0,
        Some(v) => v.as_f64().filter(|m| *m > 0.0)?,
    };
    Some((p["value"].as_f64()?, max))
}

/// The same human-readable representation used when carrying a widget into chat.
pub fn markdown(node: &Value) -> String {
    let mut lines = Vec::new();
    md(node, &mut lines, false);
    lines.join("\n")
}

fn md(node: &Value, out: &mut Vec<String>, choices: bool) {
    let start = out.len();
    md_part(node, out, choices);
    let when = &node["p"]["when"];
    let choice = match (&when["eq"], when["field"].as_str()) {
        (Value::Bool(false), Some(f)) => format!("{f} ✗"),
        (Value::Null | Value::Bool(true), Some(f)) => format!("{f} ✓"),
        (eq, _) => words(eq),
    };
    if choices && !choice.is_empty() && out.len() > start {
        out.insert(start, format!("[{choice}]"));
    }
}

fn md_part(node: &Value, out: &mut Vec<String>, choices: bool) {
    let p = &node["p"];
    let s = |k: &str| non_empty(p, k);
    let kids = |out: &mut Vec<String>| list(&node["c"]).iter().for_each(|c| md(c, out, choices));
    let pre = |k: &str| s(k).map_or(String::new(), |l| format!("{l}: "));
    match node["t"].as_str().unwrap_or_default() {
        "card" => {
            out.extend(
                s("cover")
                    .filter(|u| u.starts_with("https://"))
                    .map(|u| format!("![]({u})")),
            );
            out.extend(s("source").map(str::to_owned));
            out.extend(s("title").map(|t| format!("**{t}**")));
            out.extend(s("hero").map(|h| format!("# {h}")));
            kids(out);
        }
        "text" | "badge" | "empty" => out.extend(s("value").map(str::to_owned)),
        "draw" => out.extend(s("label").map(str::to_owned)),
        "details" => {
            out.extend(s("label").map(|v| format!("**{v}**")));
            kids(out);
        }
        "bars" | "line" => {
            let title = s("label").or_else(|| s("title"));
            let unit = s("unit").map(str::trim).filter(|u| !u.is_empty());
            match (title, unit) {
                (Some(t), Some(u)) => out.push(format!("**{t} ({u})**")),
                (Some(t), None) | (None, Some(t)) => out.push(format!("**{t}**")),
                _ => {}
            }
            let (labels, raw) = (list(&p["labels"]), list(&p["values"]));
            let observation = |v: &Value| {
                if chart_value(v).is_some() {
                    words(v)
                } else {
                    "—".into()
                }
            };
            let series = raw.first().is_some_and(Value::is_array);
            let values = if series {
                &raw[..raw.len().min(8)]
            } else {
                raw
            };
            let count = if series {
                values.iter().map(|v| list(v).len()).max().unwrap_or(0)
            } else {
                values.len()
            };
            for i in 0..count {
                let name = labels
                    .get(i)
                    .and_then(Value::as_str)
                    .map_or(String::new(), |n| format!("{n}: "));
                let nums = if series {
                    values
                        .iter()
                        .map(|v| observation(&v[i]))
                        .collect::<Vec<_>>()
                        .join(" / ")
                } else {
                    observation(&values[i])
                };
                out.push(format!("- {name}{nums}"));
            }
        }
        "row" => {
            let title = s("title").unwrap_or_default();
            let mut line =
                s("open").map_or_else(|| format!("- {title}"), |u| format!("- [{title}]({u})"));
            let notes = list(&p["notes"]).iter().filter_map(|n| {
                n.as_str()
                    .or_else(|| n.get(0).and_then(Value::as_str))
                    .or_else(|| n.get("text").and_then(Value::as_str))
                    .filter(|t| !t.is_empty())
            });
            for w in s("tag").into_iter().chain(s("meta")).chain(notes) {
                line.push_str(&format!(" · {w}"));
            }
            for v in s("value").into_iter().chain(
                list(&node["c"])
                    .iter()
                    .filter_map(|c| c["p"]["value"].as_str()),
            ) {
                line.push_str(&format!(" — {v}"));
            }
            out.push(line);
        }
        "pairs" => {
            out.extend(
                s("title")
                    .or_else(|| s("label"))
                    .map(|t| format!("**{t}**")),
            );
            for pair in list(&p["items"]) {
                out.push(format!(
                    "- {}: {}",
                    pair[0].as_str().unwrap_or_default(),
                    words(&pair[1])
                ));
            }
        }
        "steps" => {
            let cur = p["current"].as_u64().unwrap_or(0) as usize;
            let items: Vec<_> = list(&p["items"])
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let n = v.as_str().unwrap_or_default();
                    if i == cur {
                        format!("**{n}**")
                    } else {
                        n.to_owned()
                    }
                })
                .collect();
            out.push(items.join(" → "));
        }
        "stat" => out.push(format!("{}{}", pre("label"), words(&p["value"]))),
        "ring" | "progress" => {
            let share = share_values(p).map_or_else(
                || "—".to_owned(),
                |(n, max)| format!("{}/{max}", amount(n, None)),
            );
            out.push(format!("{}{share}", pre("label")));
        }
        "slider" | "input" | "filter" | "select" => {
            let lbl = s("label")
                .or_else(|| s("placeholder"))
                .or_else(|| s("key"))
                .unwrap_or_default();
            let shown = list(&p["options"])
                .iter()
                .find(|o| o["value"] == p["value"])
                .map_or(&p["value"], |o| &o["label"]);
            out.push(format!("{lbl}: {}", words(shown)));
        }
        "link" => {
            let url = s("url").unwrap_or_default();
            out.push(format!("[{}]({url})", s("label").unwrap_or(url)));
        }
        "image" => {
            out.extend(
                s("src")
                    .filter(|u| u.starts_with("https://"))
                    .map(|u| format!("![{}]({u})", s("alt").unwrap_or_default())),
            );
            out.extend(s("caption").map(str::to_owned));
        }
        "diff" => out.extend(s("patch").map(|patch| {
            let f = if patch.contains("```") { "~~~~" } else { "```" };
            format!("{f}diff\n{}\n{f}", patch.trim_end())
        })),
        "toggle" | "check" => out.push(format!(
            "- [{}] {}",
            if p["value"] == true { "x" } else { " " },
            s("label").unwrap_or_default()
        )),
        _ => kids(out),
    }
}

/// Find the end of the last complete immediate child, ignoring punctuation inside JSON strings.
fn prefix(source: &str) -> Option<Value> {
    let source = source.trim_start();
    let array = source.starts_with('[');
    if !array && !source.starts_with('{') {
        return None;
    }
    let (mut depth, mut string, mut esc, mut kids, mut last) = (0usize, false, false, false, None);
    let target = if array { 1 } else { 2 };
    for (i, b) in source.bytes().enumerate() {
        if string {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                string = false;
                if kids && depth == target {
                    last = Some(i + 1);
                }
            }
            continue;
        }
        match b {
            b'"' => string = true,
            b'{' | b'[' => {
                if b == b'['
                    && ((array && depth == 0)
                        || (!array
                            && depth == 1
                            && source[..i]
                                .trim_end()
                                .strip_suffix(':')
                                .is_some_and(|p| p.trim_end().ends_with("\"c\""))))
                {
                    kids = true;
                    last = Some(i + 1);
                }
                depth += 1;
            }
            b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if kids && depth < target {
                    break;
                }
                if depth == 0 {
                    return None;
                }
                if kids && depth == target {
                    last = Some(i + 1);
                }
            }
            b',' if kids && depth == target => last = Some(i),
            _ => {}
        }
    }
    let mut json = source[..last?].to_owned();
    json.push_str(if array { "]" } else { "]}" });
    serde_json::from_str(&json).ok()
}

/// Second pass of [`parse`]: adopt orphan `when` branches once whole, and mark `check.option`.
fn finalize_tree(
    node: &mut Value,
    whole: bool,
    field_keys: &HashSet<String>,
    when_fields: &HashSet<String>,
) {
    if whole
        && !node["p"]["when"]["field"]
            .as_str()
            .is_some_and(|f| field_keys.contains(f))
    {
        if let Some(p) = node["p"].as_object_mut() {
            p.remove("when");
        }
    }
    if node["t"] == "check" {
        node["p"]["option"] = Value::Bool(
            node["p"]["key"]
                .as_str()
                .is_some_and(|k| when_fields.contains(k)),
        );
    }
    if let Some(parts) = node["c"].as_array_mut() {
        parts
            .iter_mut()
            .for_each(|c| finalize_tree(c, whole, field_keys, when_fields));
    }
}

/// A card that is still arriving, was stopped or cut short, or ends in a stray comma keeps
/// the parts that are complete, and says so in `p.partial`.
pub fn parse(source: &str) -> Option<Value> {
    if source.len() > MAX_BYTES {
        return None;
    }
    let mut values = serde_json::Deserializer::from_str(source).into_iter::<Value>();
    let spare = |c: char| c.is_whitespace() || matches!(c, ']' | '}' | ',' | '`' | '~');
    let (node, whole) = match values.next() {
        Some(Ok(v)) => {
            let whole = source[values.byte_offset()..].chars().all(spare);
            if !whole && !v.is_object() && !v.is_array() {
                return None;
            }
            (v, whole)
        }
        _ => (prefix(source)?, false),
    };
    let node = match node {
        Value::Array(parts) => json!({"t": "stack", "c": parts}),
        node => node,
    };
    let (mut remaining, mut ctx) = (REPLY_PARTS, ParseCtx::default());
    let mut tree = sanitize(&node, 0, &mut remaining, &mut ctx)?;
    if (whole && ctx.has_when) || ctx.has_check {
        finalize_tree(&mut tree, whole, &ctx.field_keys, &ctx.when_fields);
    }
    if let Some(p) = tree["p"].as_object_mut() {
        p.remove("partial");
        if !whole {
            p.insert("partial".into(), Value::Bool(true));
        }
    }
    let container = matches!(
        tree["t"].as_str(),
        Some("stack" | "card" | "grid" | "columns" | "rows" | "spread")
    );
    if container
        && list(&tree["c"]).is_empty()
        && ["title", "hero", "source"]
            .iter()
            .all(|k| non_empty(&tree["p"], k).is_none())
    {
        return None;
    }
    Some(tree)
}

/// Salvage the author-provided conclusion even if this client doesn't know a newer kind.
pub fn fallback(source: &str) -> Option<String> {
    if source.len() > MAX_BYTES {
        return None;
    }
    let node = serde_json::Deserializer::from_str(source)
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
        .or_else(|| prefix(source))?;
    for v in [
        &node["fallback"],
        &node["p"]["summary"],
        &node["p"]["title"],
    ] {
        if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_owned());
        }
    }
    None
}

/// Project only Bot-written card fences. Keep ordinary Markdown, literal examples in other
/// code fences, and especially user messages unchanged. No allocation on plain replies.
pub fn readable(text: &str) -> Cow<'_, str> {
    toneless(walk(text, false))
}

/// Words a Bot coloured, written `[down 40%](tone:danger)`: a link's shape, so a reader that
/// knows no tones still shows the words.
#[derive(Debug, PartialEq)]
pub struct Tone<'a> {
    pub whole: Range<usize>,
    pub words: Range<usize>,
    pub name: &'a str,
}

const TONE: &str = "](tone:";

fn scan_brackets(
    text: &str,
    skip_images: bool,
    mut on_close: impl FnMut(usize, usize) -> Option<usize>,
) {
    let (bytes, mut fence, mut open, mut at, mut line_start) =
        (text.as_bytes(), None, Vec::new(), 0, 0);
    for line in text.split_inclusive('\n') {
        let line_end = line_start + line.len();
        if at <= line_start {
            at = line_start;
            if let Some(opened) = fence {
                if fence_closes(line, opened) {
                    fence = None;
                }
                at = line_end;
            } else if let Some(opened) = fence_opens(line) {
                fence = Some(opened);
                at = line_end;
            }
            if fence.is_some() || line.trim().is_empty() {
                open.clear();
            }
        }
        while at < line_end {
            match bytes[at] {
                b'\\' => at += 1,
                b'`' => {
                    let run = |i: usize| bytes[i..].iter().take_while(|b| **b == b'`').count();
                    let count = run(at);
                    at += count;
                    let end = text[at..].find("\n\n").map_or(text.len(), |e| at + e);
                    let mut close = at;
                    while close < end {
                        let ticks = run(close);
                        if ticks == count {
                            at = close + ticks;
                            break;
                        }
                        close += ticks.max(1);
                    }
                    continue;
                }
                b'[' if !(skip_images
                    && at > 0
                    && bytes[at - 1] == b'!'
                    && (at < 2 || bytes[at - 2] != b'\\')) =>
                {
                    open.push(at);
                }
                b']' => {
                    if let Some(next) = open
                        .pop()
                        .filter(|s| s + 1 < at)
                        .and_then(|s| on_close(s, at))
                    {
                        at = next;
                        continue;
                    }
                }
                _ => {}
            }
            at += 1;
        }
        line_start = line_end;
    }
}

/// The coloured words of a reply, in order. What is written in code is not one.
pub fn tones(text: &str) -> Vec<Tone<'_>> {
    let mut found = Vec::new();
    if !text
        .as_bytes()
        .windows(TONE.len())
        .any(|w| w.eq_ignore_ascii_case(TONE.as_bytes()))
    {
        return found;
    }
    scan_brackets(text, false, |start, at| {
        let prefix = text.get(at..at + TONE.len())?;
        if !prefix.eq_ignore_ascii_case(TONE) {
            return None;
        }
        let raw = text[at + TONE.len()..].split_once(')')?.0;
        let trimmed = raw.trim_matches([' ', '\t']);
        if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let end = at + TONE.len() + raw.len() + 1;
        found.push(Tone {
            whole: start..end,
            words: start + 1..at,
            name: find_tone(trimmed).unwrap_or(trimmed),
        });
        Some(end)
    });
    found
}

fn replace_ranges<'a, S: AsRef<str>>(
    text: Cow<'a, str>,
    ranges: impl IntoIterator<Item = (Range<usize>, S)>,
) -> Cow<'a, str> {
    let mut iter = ranges.into_iter().peekable();
    if iter.peek().is_none() {
        return text;
    }
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    for (whole, replacement) in iter {
        // One mark inside another: the inner one comes first and the outer stays as written.
        if whole.start < from {
            continue;
        }
        out.push_str(&text[from..whole.start]);
        out.push_str(replacement.as_ref());
        from = whole.end;
    }
    out.push_str(&text[from..]);
    Cow::Owned(out)
}

/// A reply without its colours, for a place that keeps or shows it as text.
pub fn toneless(text: Cow<'_, str>) -> Cow<'_, str> {
    let spans: Vec<_> = tones(&text)
        .into_iter()
        .map(|t| (t.whole, text[t.words].to_owned()))
        .collect();
    replace_ranges(text, spans)
}

/// Projects valid cards, strips internal fences, and unwraps internal/workspace links.
pub fn sendable(text: &str) -> Cow<'_, str> {
    unwrap_internal_links(noted(text))
}

/// As [`sendable`], for a note the chat itself draws: its links to files and pages still open.
pub fn noted(text: &str) -> Cow<'_, str> {
    let walked = walk(text, true);
    let base =
        if walked.trim().is_empty() && !text.contains(CAT_ACTIONS) && !text.contains(PLAN_FENCE) {
            Cow::Borrowed(text)
        } else {
            walked
        };
    toneless(base)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpecialFence {
    Card,
    Stripped,
}

fn walk(text: &str, for_send: bool) -> Cow<'_, str> {
    if !text.contains(REPLY_CARD) && !text.contains(CAT_ACTIONS) && !text.contains(PLAN_FENCE) {
        return Cow::Borrowed(text);
    }
    let blocks = special_blocks(text);
    if blocks.is_empty() {
        return Cow::Borrowed(text);
    }
    let (mut out, mut copied) = (String::new(), 0);
    for (kind, range, source) in blocks {
        if range.start < copied {
            continue;
        }
        out.push_str(&text[copied..range.start]);
        match kind {
            SpecialFence::Card => {
                if let Some(words) = plain(source) {
                    out.push_str(&words);
                } else if for_send && !matches!(source.trim(), "" | "{}") {
                    out.push_str(&text[range.clone()]);
                }
                copied = range.end;
            }
            SpecialFence::Stripped if text[range.end..].trim().is_empty() => {
                out.truncate(out.trim_end_matches([' ', '\t', '\r', '\n']).len());
                copied = text.len();
            }
            SpecialFence::Stripped => {
                let mut next = range.end;
                if out.ends_with("\n\n") {
                    while next < text.len() && matches!(text.as_bytes()[next], b'\r' | b'\n') {
                        next += 1;
                    }
                } else if out.ends_with('\n') && text[next..].starts_with('\n') {
                    next += 1;
                }
                copied = next;
            }
        }
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

fn special_blocks(text: &str) -> Vec<(SpecialFence, Range<usize>, &str)> {
    let (mut blocks, mut open, mut special, mut pos) = (Vec::new(), None, None, 0);
    for line in text.split_inclusive('\n') {
        let end = pos + line.len();
        if let Some(fence) = open {
            if fence_closes(line, fence) {
                open = None;
                if let Some((kind, start, body)) = special.take() {
                    blocks.push((
                        kind,
                        start..end - usize::from(line.ends_with('\n')),
                        &text[body..pos],
                    ));
                }
            }
        } else if let Some(fence) = fence_opens(line) {
            open = Some(fence);
            special = match spaced(line).0[fence.1..].split_whitespace().next() {
                Some(REPLY_CARD) => Some((SpecialFence::Card, pos, end)),
                Some(CAT_ACTIONS | PLAN_FENCE) => Some((SpecialFence::Stripped, pos, end)),
                _ => None,
            };
        }
        pos = end;
    }
    if let Some((kind, start, body)) = special {
        blocks.push((kind, start..text.len(), &text[body..]));
    }
    blocks
}

fn parse_title_close(rest: &str) -> Option<usize> {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    let lead = rest.len() - trimmed.len();
    if trimmed.starts_with(')') {
        return Some(lead + 1);
    }
    let rb = trimmed.as_bytes();
    let quote = *rb.first().filter(|b| matches!(b, b'"' | b'\''))?;
    let mut j = 1;
    while j < rb.len() {
        match rb[j] {
            b'\\' => j += 2,
            b'\n' | b'\r' => return None,
            b if b == quote => {
                let tail = trimmed[j + 1..].trim_start_matches([' ', '\t']);
                return tail
                    .starts_with(')')
                    .then(|| lead + (trimmed.len() - tail.len()) + 1);
            }
            _ => j += 1,
        }
    }
    None
}

fn parse_link_destination(after_bracket: &str) -> Option<(&str, usize, bool)> {
    let inner = after_bracket.strip_prefix('(')?;
    let trimmed = inner.trim_start_matches([' ', '\t']);
    let lead_ws = inner.len() - trimmed.len();
    if let Some(after_lt) = trimmed.strip_prefix('<') {
        let (bytes, mut i) = (after_lt.as_bytes(), 0);
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'\n' | b'\r' | b'<' => return None,
                b'>' => {
                    return Some((
                        &after_lt[..i],
                        2 + lead_ws + i + 1 + parse_title_close(&after_lt[i + 1..])?,
                        true,
                    ))
                }
                _ => i += 1,
            }
        }
        return None;
    }
    let (bytes, mut i, mut depth) = (trimmed.as_bytes(), 0, 1usize);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' | b'\r' => return None,
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&trimmed[..i], 1 + lead_ws + i + 1, false));
                }
                i += 1;
            }
            b' ' | b'\t' if depth == 1 => {
                return Some((
                    &trimmed[..i],
                    1 + lead_ws + i + parse_title_close(&trimmed[i..])?,
                    false,
                ))
            }
            b' ' | b'\t' => return None,
            _ => i += 1,
        }
    }
    None
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_web_host(target: &str) -> bool {
    const DOMAINS: &[&str] = &[
        "com", "org", "net", "edu", "gov", "io", "dev", "app", "ai", "co", "me", "jp", "cn", "tw",
        "hk", "kr", "uk", "de", "fr", "eu", "us",
    ];
    let (host, page) = target.split_once('/').unwrap_or((target, ""));
    let name = host
        .rsplit_once(':')
        .filter(|(_, p)| is_digits(p))
        .map_or(host, |(n, _)| n);
    let Some((site, domain)) = name.rsplit_once('.') else {
        return false;
    };
    let plain = |l: &str| {
        !l.is_empty()
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    site.split('.').all(plain)
        && DOMAINS.contains(&domain)
        && (target.len() > host.len()
            || site.starts_with("www.")
            || matches!(domain, "com" | "net"))
        && !page.rsplit_once(':').is_some_and(|(_, l)| is_digits(l))
}

fn is_internal_link_target(target: &str, angle_bracketed: bool) -> bool {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if t.is_empty()
        || ["http://", "https://", "mailto:", "tel:"]
            .iter()
            .any(|p| lower.starts_with(p))
    {
        return false;
    }
    if lower.starts_with("genmubot-") || lower.starts_with("file:") || t.starts_with('#') {
        return true;
    }
    if t.contains("://") {
        return false;
    }
    if angle_bracketed {
        return true;
    }
    let mut path = t.split('#').next().unwrap_or(t);
    while let Some((head, _)) = path.rsplit_once(':').filter(|(_, tail)| is_digits(tail)) {
        path = head;
    }
    !path.is_empty()
        && (path.contains(['/', '\\'])
            || path.rsplit_once('.').is_some_and(|(stem, ext)| {
                !stem.is_empty()
                    && (1..=12).contains(&ext.len())
                    && ext.bytes().all(|b| b.is_ascii_alphanumeric())
            }))
}

fn unwrap_internal_links(text: Cow<'_, str>) -> Cow<'_, str> {
    if !text.contains("](") {
        return text;
    }
    let mut reps = Vec::new();
    scan_brackets(&text, true, |start, at| {
        let (target, consumed, angle) = parse_link_destination(&text[at + 1..])?;
        let words = &text[start + 1..at];
        let shown = if is_web_host(target) {
            format!("[{words}](https://{target})")
        } else if is_internal_link_target(target, angle) {
            words.to_owned()
        } else {
            return None;
        };
        let end = at + 1 + consumed;
        reps.push((start..end, shown));
        Some(end)
    });
    replace_ranges(text, reps)
}

/// The overview and pinned snapshots identify the same card without using local edits.
pub fn card_name(root: &Value) -> String {
    fn first(node: &Value) -> Option<String> {
        let p = &node["p"];
        if let Some(lbl) = ["title", "label", "placeholder", "hero"]
            .iter()
            .find_map(|k| p[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
        {
            return Some(lbl.to_owned());
        }
        let kids = list(&node["c"]);
        if !kids.is_empty() {
            return kids.iter().find_map(first);
        }
        let kind = node["t"].as_str().unwrap_or_default();
        if FIELDS.contains(&kind) || matches!(kind, "link" | "image") {
            return None;
        }
        markdown(node)
            .lines()
            .filter(|l| !l.starts_with("```") && !l.starts_with("~~~"))
            .map(|l| {
                ["- [x] ", "- [ ] ", "- ", "# "]
                    .iter()
                    .find_map(|m| l.strip_prefix(m))
                    .unwrap_or(l)
                    .trim()
            })
            .find(|l| !l.is_empty())
            .map(str::to_owned)
    }
    first(root)
        .unwrap_or_default()
        .replace("**", "")
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect()
}

/// Latest first within one Bot message. The ordinal addresses the original interactive card.
pub fn card_titles(text: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    let mut blocks = special_blocks(text);
    blocks.retain(|(kind, _, _)| *kind == SpecialFence::Card);
    blocks
        .into_iter()
        .enumerate()
        .rev()
        .filter_map(|(i, (_, _, src))| {
            Some((i, card_name(&parse(src.strip_suffix('\n').unwrap_or(src))?)))
        })
}

fn plain(source: &str) -> Option<String> {
    let card = parse(source);
    let read = card.is_some();
    card.map(|node| {
        let mut lines = Vec::new();
        md(&resolve(&node, None, true), &mut lines, true);
        lines.join("\n")
    })
    .filter(|s| !s.trim().is_empty())
    .or_else(|| fallback(source))
    .or_else(|| read.then(String::new))
}

pub fn field_key(key: &Value) -> bool {
    key.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 64
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    })
}

/// A select's option as its value and the words shown for it; either may stand for both.
fn choice(option: &Value) -> Option<(String, String)> {
    let (value, label) = match option {
        Value::Object(o) => (
            o.get("value").map_or(String::new(), words),
            o.get("label").map_or(String::new(), words),
        ),
        plain => (words(plain), String::new()),
    };
    let label = decolor(if label.is_empty() {
        value.clone()
    } else {
        label
    });
    let value = if value.is_empty() {
        label.clone()
    } else {
        value
    };
    (!value.is_empty() && value.len() <= 128 && label.len() <= 128).then_some((value, label))
}

fn control(kind: &str, p: &mut Map<String, Value>) -> bool {
    let get = |k: &str| p.get(k).unwrap_or(&Value::Null);
    if kind == "button" {
        let named = |k: &str| {
            get(k).as_str().is_some_and(|s| {
                !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
            })
        };
        return match get("action").as_str() {
            Some("copy" | "reset") => true,
            Some("github") => named("repo") && get("number").as_u64().is_some_and(|n| n > 0),
            Some("mail" | "reply") => ["mailbox", "address", "folder", "id"]
                .into_iter()
                .all(named),
            Some("widget") => named("widget"),
            _ => false,
        };
    }
    if !FIELDS.contains(&kind) || !field_key(get("key")) {
        return false;
    }
    let value = get("value");
    let initial = match kind {
        "slider" => {
            let (min, max, step) = (
                get("min").as_f64().unwrap_or(0.0),
                get("max").as_f64().unwrap_or(100.0),
                get("step").as_f64().unwrap_or(1.0),
            );
            if min < -1e9
                || max > 1e9
                || min >= max
                || !(0.0001..=1e9).contains(&step)
                || min as f32 >= max as f32
            {
                return false;
            }
            json!(value.as_f64().unwrap_or(min).clamp(min, max))
        }
        "filter" => {
            let options = list(get("items"));
            if !(1..=12).contains(&options.len())
                || !options
                    .iter()
                    .all(|s| s.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 128))
            {
                return false;
            }
            let chosen = Value::String(words(value));
            if options.contains(&chosen) {
                chosen
            } else {
                options[0].clone()
            }
        }
        "select" => {
            let Some(options) = list(get("options"))
                .iter()
                .map(choice)
                .collect::<Option<Vec<_>>>()
                .filter(|o| (1..=64).contains(&o.len()))
            else {
                return false;
            };
            let chosen = words(value);
            let chosen = options
                .iter()
                .find(|(v, l)| *v == chosen || *l == chosen)
                .map_or_else(|| options[0].0.clone(), |(v, _)| v.clone());
            let options = options
                .into_iter()
                .map(|(value, label)| json!({"value": value, "label": label}))
                .collect();
            p.insert("options".into(), options);
            Value::String(chosen)
        }
        "input" => {
            let text = words(value);
            if !matches!(
                get("kind").as_str(),
                None | Some("text" | "number" | "multiline")
            ) || text.len() > INPUT_BYTES
            {
                return false;
            }
            Value::String(text)
        }
        _ => Value::Bool(value == true),
    };
    p.insert("value".into(), initial);
    true
}

fn fields(node: &Value, edits: &Value, values: &mut Map<String, Value>) -> bool {
    let (p, kind) = (&node["p"], node["t"].as_str().unwrap_or_default());
    let mut dynamic = p.get("when").is_some()
        || p["value"].is_object()
        || kind == "draw"
        || (matches!(kind, "line" | "bars")
            && list(&p["values"])
                .iter()
                .any(|v| v.is_object() || list(v).iter().any(Value::is_object)));
    if FIELDS.contains(&kind) {
        let key = p["key"].as_str().unwrap_or_default();
        let edit = &edits[key];
        let valid = match kind {
            "input" => {
                edit.as_str().is_some_and(|s| s.len() <= INPUT_BYTES)
                    || (p["kind"] == "number" && edit.is_number())
            }
            "filter" => list(&p["items"]).contains(edit),
            "select" => list(&p["options"]).iter().any(|o| o["value"] == *edit),
            "slider" => false,
            _ => edit.is_boolean(),
        };
        let stop = edit.as_f64().filter(|_| kind == "slider").and_then(|n| {
            let (min, max, step) = (
                p["min"].as_f64().unwrap_or(0.),
                p["max"].as_f64().unwrap_or(100.),
                p["step"].as_f64().unwrap_or(1.),
            );
            (min - step / 2.0..=max + step / 2.0).contains(&n).then(|| {
                let n = (min + ((n - min) / step).round() * step).clamp(min, max);
                json!((n * 1e4).round() / 1e4 + 0.0)
            })
        });
        values.insert(
            key.into(),
            stop.unwrap_or_else(|| if valid { edit } else { &p["value"] }.clone()),
        );
        dynamic = true;
    }
    list(&node["c"])
        .iter()
        .fold(dynamic, |d, c| d | fields(c, edits, values))
}

fn calculate(value: &Value, fields: &Map<String, Value>) -> Option<f64> {
    let number = |v: &Value| v.as_f64().or_else(|| typed(v.as_str()?));
    let term = |k: &str, d: f64| match value.get(k) {
        None | Some(Value::Null) => Some(d),
        Some(v) => v.as_f64().or_else(|| number(fields.get(v.as_str()?)?)),
    };
    let n = number(fields.get(value["field"].as_str()?)?)? * term("mul", 1.)? + term("add", 0.)?;
    (n.abs() <= 1e12).then_some(n)
}

fn typed(text: &str) -> Option<f64> {
    let text: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            '．' => '.',
            '－' | '−' => '-',
            '，' => ',',
            c => c,
        })
        .collect();
    let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
    let ok = whole
        .split(',')
        .skip(1)
        .all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()));
    (ok && !part.contains(','))
        .then(|| {
            text.replace(',', "")
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
        })
        .flatten()
}

fn amount(n: f64, digits: Option<usize>) -> String {
    let text = match digits {
        Some(d) => format!("{n:.d$}"),
        None => format!("{n:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
    };
    let (sign, body) = match text.strip_prefix('-') {
        Some(rest) if rest.bytes().any(|b| b.is_ascii_digit() && b != b'0') => ("-", rest),
        Some(rest) => ("", rest),
        None => ("", text.as_str()),
    };
    let (whole, part) = body.split_once('.').unwrap_or((body, ""));
    let mut out = String::with_capacity(sign.len() + body.len() + whole.len() / 3);
    out.push_str(sign);
    for (i, d) in whole.bytes().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(d as char);
    }
    if !part.is_empty() {
        out.push('.');
        out.push_str(part);
    }
    out
}

fn valid_drawing(p: &Map<String, Value>) -> bool {
    let get = |k: &str| p.get(k).unwrap_or(&Value::Null);
    let (w, h, shapes) = (
        get("width").as_f64().unwrap_or(100.),
        get("height").as_f64().unwrap_or(100.),
        list(get("shapes")),
    );
    if !(1.0..=4096.).contains(&w)
        || !(1.0..=4096.).contains(&h)
        || !(0.05..=2.0).contains(&(h / w))
        || !(1..=128).contains(&shapes.len())
        || get("label").as_str().is_none_or(|s| s.trim().is_empty())
    {
        return false;
    }
    let mut points = 0;
    let coord = |v: &Value| v.as_f64().is_some_and(|n| n.abs() <= 10000.) || field_key(&v["field"]);
    shapes.iter().all(|item| {
        let ok = ["fill", "stroke"].into_iter().all(|k| {
            item.get(k)
                .is_none_or(|v| v.as_str().is_some_and(|c| DRAW_COLORS.contains(&c)))
        }) && ["radius", "width", "size"].into_iter().all(|k| {
            item.get(k)
                .is_none_or(|v| v.as_f64().is_some_and(|n| (0.0..=128.).contains(&n)))
        });
        let Some(&key) = GEOMETRY.iter().find(|k| item.get(**k).is_some()) else {
            return false;
        };
        let a = list(&item[key]);
        ok && match key {
            "label" => {
                a.len() == 3
                    && a[2].as_str().is_some_and(|v| v.len() <= 128)
                    && a[..2].iter().all(coord)
            }
            "line" | "polygon" => {
                points += a.len();
                points <= 512
                    && a.len() >= 2
                    && a.iter()
                        .all(|pt| list(pt).len() == 2 && list(pt).iter().all(coord))
            }
            "circle" | "rect" | "arc" => {
                let want = match key {
                    "circle" => 3,
                    "rect" => 4,
                    _ => 5,
                };
                a.len() == want && a.iter().all(coord)
            }
            _ => false,
        }
    })
}

/// Charts keep every slot, including gaps. A shape needs all its coordinates.
fn project_numbers(v: &mut Value, fields: &Map<String, Value>, limit: f64) -> bool {
    if let Some(a) = v.as_array_mut() {
        let mut complete = true;
        for n in a {
            complete &= project_numbers(n, fields, limit);
        }
        complete
    } else if v.is_object() {
        *v = json!(calculate(v, fields).map(|n| n.clamp(-limit, limit)));
        v.is_number()
    } else {
        true
    }
}

fn project(node: &mut Value, fields: &Map<String, Value>, history: bool) {
    let Some(kind) = node["t"].as_str() else {
        return;
    };
    let (ctrl, numeric, display, detail, draw, chart) = (
        FIELDS.contains(&kind),
        matches!(kind, "progress" | "ring"),
        matches!(kind, "stat" | "text" | "badge" | "row"),
        kind == "details",
        kind == "draw",
        matches!(kind, "bars" | "line"),
    );
    let p = &mut node["p"];
    if ctrl {
        if let Some(v) = p["key"].as_str().and_then(|k| fields.get(k)) {
            p["value"] = v.clone();
        }
    } else if draw {
        if let Some(shapes) = p["shapes"].as_array_mut() {
            shapes.retain_mut(|item| {
                let Some(&key) = GEOMETRY.iter().find(|k| item.get(**k).is_some()) else {
                    return false;
                };
                if !project_numbers(&mut item[key], fields, 10000.) {
                    return false;
                }
                let sizes = match key {
                    "rect" => 2,
                    "circle" | "arc" => 1,
                    _ => 0,
                };
                for i in 2..2 + sizes {
                    if item[key][i].as_f64().is_some_and(|n| n < 0.) {
                        item[key][i] = json!(0);
                    }
                }
                true
            });
        }
    } else if chart {
        project_numbers(&mut p["values"], fields, 1e12);
    } else if (display || numeric) && p["value"].is_object() {
        let n = calculate(&p["value"], fields);
        p["value"] = if numeric {
            json!(n)
        } else {
            let digits = p["value"]["digits"].as_u64().map(|d| d.min(6) as usize);
            let suffix = p["value"]["suffix"].as_str().unwrap_or_default();
            Value::String(
                n.map_or_else(|| "—".into(), |n| format!("{}{suffix}", amount(n, digits))),
            )
        };
    }
    let hidden = !history && detail && p["value"] != true;
    if let Some(children) = node["c"].as_array_mut() {
        if hidden {
            children.clear();
        }
        children.retain_mut(|child| {
            let when = &child["p"]["when"];
            if !history && !when.is_null() {
                let chosen = |v: &Value| match when.get("eq") {
                    None => v == true,
                    Some(eq) => v == eq || (!words(eq).is_empty() && words(v) == words(eq)),
                };
                if !when["field"]
                    .as_str()
                    .and_then(|k| fields.get(k))
                    .is_some_and(chosen)
                {
                    return false;
                }
            }
            project(child, fields, history);
            true
        });
    }
}

/// Skip materializing a second tree for static cards.
pub fn resolve<'a>(root: &'a Value, edits: Option<&Value>, history: bool) -> Cow<'a, Value> {
    let mut defaults = Map::new();
    if !fields(
        root,
        edits.filter(|_| !history).unwrap_or(&Value::Null),
        &mut defaults,
    ) {
        return Cow::Borrowed(root);
    }
    let mut tree = root.clone();
    project(&mut tree, &defaults, history);
    Cow::Owned(tree)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_a_tables_columns_are_kept_as_plain_words() {
        let heads = |raw: &str| parse(raw).unwrap()["p"]["heads"].clone();
        let pairs = r#"{"t":"pairs","p":{"heads":["Item","[Cost](tone:danger)",2026],"items":[["a","1"]]}}"#;
        assert_eq!(heads(pairs), json!(["Item", "Cost", "2026"]));
        let rows = r#"{"t":"rows","p":{"heads":{"title":"[Task](tone:info)","meta":"Due"}},"c":[{"t":"row","p":{"title":"a"}}]}"#;
        assert_eq!(heads(rows), json!({"title": "Task", "meta": "Due"}));
        let odd = r#"{"t":"pairs","p":{"heads":"Item","items":[["a","1"]]}}"#;
        assert_eq!(heads(odd), Value::Null);
    }

    #[test]
    fn named_pairs_keep_their_name_in_words() {
        let card = parse(r#"{"t":"pairs","p":{"title":"Android","items":[["Installs",52]]}}"#);
        assert_eq!(markdown(&card.unwrap()), "**Android**\n- Installs: 52");
    }

    #[test]
    fn partial_children_are_real_json_and_unchanged_by_the_next_token() {
        let value = r#"{"t":"card","p":{"title":"Costs"},"c":[{"t":"row","p":{"title":"\"],}","value":"3"}}, "ok", {"t":"text","p":{"value":"next"}}]}"#;
        let first = value.find(", \"ok").unwrap();
        let second = value.find(", {\"t\":\"text").unwrap();
        for end in first..value.len() {
            let partial = parse(&value[..end]).unwrap();
            assert_eq!(partial["c"][0]["p"]["value"], "3");
            if end >= second {
                assert_eq!(partial["c"][1]["p"]["value"], "ok");
            }
            assert_eq!(partial["p"]["partial"], true);
        }
        assert_eq!(
            parse(r#"["a",234"#).unwrap()["c"].as_array().unwrap().len(),
            1
        );
        assert!(parse(r#"[broken"#).is_none());
        // A bracket too many, or half of the closing fence, does not lose the card.
        for junk in ["}", "]}", "\n``"] {
            let card = parse(&format!("{value}{junk}")).unwrap();
            assert!(card["p"].get("partial").is_none(), "{junk}");
        }
        assert!(parse(&" ".repeat(MAX_BYTES + 1)).is_none());
    }

    #[test]
    fn a_reply_that_stops_mid_card_keeps_the_parts_that_arrived() {
        let done = r#"{"t":"stat","p":{"label":"A","value":"1"}}"#;
        let open = format!(r#"{{"t":"card","p":{{"title":"Plan","partial":true}},"c":[{done}"#);
        // Stopped or cut by the length limit, and a stray comma before the end.
        for rest in [r#",{"t":"stat","p":{"label":"B","va"#, ",]}", ",\n]}\n"] {
            let card = parse(&format!("{open}{rest}")).expect(rest);
            assert_eq!(card["c"].as_array().unwrap().len(), 1, "{rest}");
            assert_eq!(card["p"]["partial"], true, "{rest}");
            let fence = format!("```genmubot-card\n{open}{rest}\n```");
            assert_eq!(readable(&fence), "**Plan**\nA: 1", "{rest}");
        }
        // Only the reader decides that a card is partial.
        let whole = parse(&format!("{open}]}}")).unwrap();
        assert!(whole["p"].get("partial").is_none());
        // The list form loses nothing to a stray comma either.
        let list = parse(&format!("[{done},\n]")).unwrap();
        assert_eq!(list["c"].as_array().unwrap().len(), 1);
        assert_eq!(list["p"]["partial"], true);
        // Loose words that only begin like a value are no card at all.
        assert!(parse(r#""t":"card","c":[]"#).is_none() && parse("2024 revenue").is_none());
        // A place with no card to draw gets the words, or the reply as it was written
        // when a card in it could not be read.
        let fence = |card: &str| format!("Totals:\n```genmubot-card\n{card}\n```");
        assert_eq!(sendable(&fence(done)), "Totals:\nA: 1");
        let unread = fence(r#"{"t":"future","p":{"rows":[["Rent","900"]]}}"#);
        assert_eq!(readable(&unread), "Totals:\n");
        assert_eq!(sendable(&unread), unread);
        // Parts written after the card, outside any list, were lost: the card says so.
        let loose = parse(&format!("{done},\n{done}")).unwrap();
        assert_eq!(loose["p"]["partial"], true);
        assert_eq!(
            fallback(r#"{"t":"future","fallback":"Try later"}}"#).unwrap(),
            "Try later"
        );
        // Nothing complete yet: no card, and no control from half an object.
        assert!(parse(r#"{"t":"slider","p":{"key":"n","min":0,"max":9"#).is_none());
    }

    #[test]
    fn computed_numbers_read_like_the_ones_a_person_writes() {
        for (n, digits, shown) in [
            (45_000_000.0, None, "45,000,000"),
            (14400.0, Some(1), "14,400.0"),
            (3.2, None, "3.2"),
            (0.1 * 3.0, None, "0.3"),
            (150.0, None, "150"),
            (1.5, Some(0), "2"),
            (-1234.5, None, "-1,234.5"),
            (-0.001, None, "0"),
            (-0.4, Some(0), "0"),
            (999.999, None, "1,000"),
        ] {
            assert_eq!(amount(n, digits), shown);
        }
        let card = json!([
            {"t":"slider","p":{"key":"rate","min":0.5,"max":6,"step":0.1,"value":3.2}},
            {"t":"stat","p":{"label":"Loan","value":{"field":"rate","mul":10000,"suffix":" JPY"}}},
            {"t":"text","p":{"value":{"field":"rate"}}}
        ]);
        let card = parse(&card.to_string()).unwrap();
        let shown = markdown(&resolve(&card, None, false));
        assert!(
            shown.contains("Loan: 32,000 JPY") && shown.ends_with("3.2"),
            "{shown}"
        );
    }

    #[test]
    fn static_series_are_shared_but_nested_data_bindings_follow_edits() {
        let mut chart = json!({"t":"line","p":{"values":[[1,2],[3,4]]}});
        assert!(matches!(resolve(&chart, None, false), Cow::Borrowed(_)));
        chart["p"]["values"][1][1] = json!({"field":"n","mul":7});
        let card = json!({"t":"stack","c":[{"t":"slider","p":{"key":"n","value":2}},chart]});
        let actual = resolve(&card, Some(&json!({"n":5})), false);
        assert_eq!(actual["c"][1]["p"]["values"][1][1], 35.0);
    }

    #[test]
    fn controls_cannot_install_handlers_or_choose_the_destination_of_a_write() {
        let raw = json!([
            {"t":"card","p":{"title":"Safe","press":{"$h":3},"cover":"https://example.test","open":"file:///tmp","fold":"a","folded":true}},
            {"t":"stat","p":{"label":"Total","value":"3","selected":true}},
            {"t":"input","p":{"key":"memo","label":"Note","change":{"$h":3},"submit":{"$h":2}}},
            {"t":"input","p":{"key":"memo"}},
            {"t":"input","p":{"key":"bad\nkey"}},
            {"t":"input","p":{"kind":"password","key":"unsafe"}},
            {"t":"slider","p":{"min":5,"max":2,"key":"bad-range"}},
            {"t":"script","p":{"value":"run()"}},
            {"t":"link","p":{"url":"https://example.test"}},
            {"t":"image","p":{"src":"https://example.test"}},
            {"t":"button","p":{"action":"send"}},
            {"t":"button","p":{"action":"github","repo":"test","number":0}},
            {"t":"button","p":{"action":"mail","mailbox":"m1","folder":"INBOX","id":"42"}},
            {"t":"button","p":{"action":"copy","open":"file:///tmp"}},
            {"t":"button","p":{"action":"reset","secondary":false}},
            {"t":"button","p":{"action":"widget","widget":"not-allowed"}}
        ]);
        let tree = parse(&raw.to_string()).unwrap();
        assert_eq!(list(&tree["c"]).len(), 5);
        assert_eq!(
            tree["c"][3]["p"],
            json!({"action":"copy","secondary":false})
        );
        assert_eq!(
            tree["c"][4]["p"],
            json!({"action":"reset","secondary":true})
        );
        let data = tree.to_string();
        for bad in [
            "$h", "https://", "file:///", "run()", "unsafe", "fold", "selected",
        ] {
            assert!(!data.contains(bad), "{bad}");
        }
    }

    #[test]
    fn conditional_parts_wait_for_the_correct_control_and_history_never_uses_drafts() {
        let branch =
            json!({"t":"text","p":{"when":{"field":"range","eq":"Week"},"value":"Weekly"}});
        // While the card arrives its control may still come: the branch waits. Once the
        // card is whole and no control came, the branch is shown, not lost.
        let prefix = parse(&format!(r#"["Budget",{branch},"#)).unwrap();
        assert_eq!(markdown(&resolve(&prefix, None, false)), "Budget");
        let orphan = parse(&json!(["Budget", branch]).to_string()).unwrap();
        assert_eq!(markdown(&resolve(&orphan, None, false)), "Budget\nWeekly");
        let full = json!([branch,
            {"t":"filter","p":{"items":["Week","Day"],"key":"range"}},
            {"t":"input","p":{"key":"price","kind":"number","value":"20"}},
            {"t":"slider","p":{"min":0,"max":30,"value":7,"key":"days"}},
            {"t":"stat","p":{"label":"Cost","value":{"field":"price","mul":"days","add":1,"suffix":" EUR"}}}
        ]);
        let card = parse(&full.to_string()).unwrap();
        let edits = json!({"range":"Day","price":"31","days":2});
        let selected = markdown(&resolve(&card, Some(&edits), false));
        assert!(!selected.contains("Weekly"));
        assert!(selected.contains("63 EUR"));
        let history = markdown(&resolve(&card, Some(&edits), true));
        assert!(history.contains("Weekly") && history.contains("141 EUR"));
        // Only the saved text names its branches, each on a line of its own.
        let fence = format!("```genmubot-card\n{full}\n```");
        assert!(readable(&fence).starts_with("[Week]\nWeekly\n"), "{fence}");
        let switched = json!([
            {"t":"toggle","p":{"key":"tax","label":"Tax"}},
            {"t":"diff","p":{"patch":"- a\n+ b","when":{"field":"tax"}}},
            {"t":"stat","p":{"value":"100","when":{"field":"tax","eq":false}}}
        ]);
        assert_eq!(
            readable(&format!("```genmubot-card\n{switched}\n```")),
            "- [ ] Tax\n[tax ✓]\n```diff\n- a\n+ b\n```\n[tax ✗]\n100"
        );
        let stale = json!({"range":"Unknown","price":false,"days":435});
        assert_eq!(
            markdown(&resolve(&card, Some(&stale), false)),
            markdown(&resolve(&card, None, false))
        );
    }

    #[test]
    fn a_select_keeps_its_options_and_shows_the_parts_of_its_choice() {
        let card = json!([
            {"t":"select","p":{"key":"plan","label":"Plan","value":"a","options":[
                {"value":"a","label":"Basic"},{"value":"b","label":"Pro"},"Team",12]}},
            {"t":"text","p":{"value":"$10","when":{"field":"plan","eq":"a"}}},
            {"t":"text","p":{"value":"$20","when":{"field":"plan","eq":"b"}}},
            {"t":"text","p":{"value":"$50","when":{"field":"plan","eq":12}}},
            {"t":"select","p":{"key":"none","options":[]}},
            {"t":"select","p":{"key":"bad","options":[{"label":""}]}}
        ]);
        let card = parse(&card.to_string()).unwrap();
        assert_eq!(
            list(&card["c"]).len(),
            4,
            "a select with no choice is left out"
        );
        let shown = |edits: Value| markdown(&resolve(&card, Some(&edits), false));
        assert_eq!(shown(json!({})), "Plan: Basic\n$10");
        assert_eq!(shown(json!({"plan":"b"})), "Plan: Pro\n$20");
        assert_eq!(shown(json!({"plan":"12"})), "Plan: 12\n$50");
        assert_eq!(shown(json!({"plan":"gone"})), "Plan: Basic\n$10");
    }

    #[test]
    fn a_choice_matches_the_way_a_bot_writes_it() {
        let card = json!([
            {"t":"check","p":{"key":"gift","label":"Gift wrap"}},
            {"t":"check","p":{"key":"paid","label":"Paid"}},
            {"t":"text","p":{"value":"wrapped","when":{"field":"gift"}}},
            {"t":"toggle","p":{"key":"tax","label":"Tax"}},
            {"t":"filter","p":{"key":"days","items":[7,30],"value":30}},
            {"t":"slider","p":{"key":"n","min":0,"max":10,"value":5}},
            {"t":"text","p":{"value":"on","when":{"field":"tax"}}},
            {"t":"text","p":{"value":"month","when":{"field":"days","eq":30}}},
            {"t":"text","p":{"value":"five","when":{"field":"n","eq":5}}},
            {"t":"text","p":{"value":"week","when":{"field":"days","eq":"7"}}}
        ]);
        let card = parse(&card.to_string()).unwrap();
        // A tick that shows a part is an option that is on; any other is an item done.
        assert_eq!(card["c"][0]["p"]["option"], true);
        assert_eq!(card["c"][1]["p"]["option"], false);
        let shown = |edits: Value| markdown(&resolve(&card, Some(&edits), false));
        let text = shown(json!({}));
        assert!(text.ends_with("month\nfive"), "{text}");
        let text = shown(json!({"tax":true,"days":"7","n":4}));
        assert!(text.ends_with("on\nweek"), "{text}");
    }

    #[test]
    fn a_slider_stays_on_its_steps_and_reaches_both_ends() {
        let card = json!([
            {"t":"slider","p":{"key":"rate","label":"Rate","min":0,"max":0.3,"step":0.05,"value":0.1}},
            {"t":"stat","p":{"label":"Cost","value":{"field":"rate","mul":1000}}}
        ]);
        let card = parse(&card.to_string()).unwrap();
        // What the single-precision track stores for the end stop and for 0.2.
        for (edit, rate, cost) in [
            (f64::from(0.3_f32), "0.3", "300"),
            (f64::from(0.2_f32), "0.2", "200"),
            (0.0, "0", "0"),
            (-1e-9, "0", "0"),
        ] {
            let shown = markdown(&resolve(&card, Some(&json!({"rate":edit})), false));
            assert_eq!(shown, format!("Rate: {rate}\nCost: {cost}"));
        }
        // A stop that the arithmetic lands just short of zero on is zero, not minus zero.
        let around =
            json!({"t":"slider","p":{"key":"rate","label":"Rate","min":-0.9,"max":0.9,"step":0.3}});
        let around = parse(&around.to_string()).unwrap();
        assert_eq!(
            markdown(&resolve(&around, Some(&json!({"rate":0.0})), false)),
            "Rate: 0"
        );
        // A value from an older version of the card is not dragged to the nearest end.
        let stale = markdown(&resolve(&card, Some(&json!({"rate":7})), false));
        assert_eq!(stale, "Rate: 0.1\nCost: 100");
    }

    #[test]
    fn a_sum_it_cannot_read_shows_no_number() {
        for (text, n) in [
            ("1,000", Some(1000.)),
            ("３０", Some(30.)),
            ("１，２３４．５", Some(1234.5)),
            (" -2.5 ", Some(-2.5)),
            ("1,5", None),
            ("1,0000", None),
            ("30 days", None),
            ("inf", None),
            ("", None),
        ] {
            assert_eq!(typed(text), n, "{text}");
        }
        let fields = json!({"price":"1,200","fee":"300","n":2});
        let fields = fields.as_object().unwrap();
        let sum = |spec: Value| calculate(&spec, fields);
        assert_eq!(sum(json!({"field":"price","add":"fee"})), Some(1500.));
        assert_eq!(sum(json!({"field":"price","mul":"n","add":1})), Some(2401.));
        // An unknown term, or a result too large to print, is a dash and never a guess.
        assert_eq!(sum(json!({"field":"price","add":"tax"})), None);
        assert_eq!(sum(json!({"field":"price","mul":"1.08"})), None);
        assert_eq!(sum(json!({"field":"price","mul":1e10})), None);
    }

    #[test]
    fn missing_observations_stay_distinct_from_zero_in_views_and_history() {
        let field = json!({"field":"n"});
        let raw = json!({"t":"card","c":[
            {"t":"input","p":{"key":"n","value":""}},
            {"t":"line","p":{"values":[[12,field,37],[1,2,3]]}},
            {"t":"bars","p":{"values":[field,0]}},
            {"t":"ring","p":{"label":"Daily","value":field}},
            {"t":"progress","p":{"label":"Goal","value":field,"max":8}}
        ]});
        let tree = parse(&raw.to_string()).unwrap();
        for input in ["", "?", "1000000000001"] {
            let edits = json!({"n":input});
            let shown = resolve(&tree, Some(&edits), false);
            assert_eq!(
                shown["c"][1]["p"]["values"],
                json!([[12, null, 37], [1, 2, 3]])
            );
            assert_eq!(shown["c"][2]["p"]["values"], json!([null, 0]));
            let text = markdown(&shown);
            assert!(
                text.contains("- — / 2\n- 37 / 3\n- —\n- 0\nDaily: —\nGoal: —"),
                "{text}"
            );
        }
        for input in ["0", "7"] {
            let edits = json!({"n":input});
            let shown = resolve(&tree, Some(&edits), false);
            let text = markdown(&shown);
            assert!(
                text.contains(&format!(
                    "- {input} / 2\n- 37 / 3\n- {input}\n- 0\nDaily: {input}/100\nGoal: {input}/8"
                )),
                "{text}"
            );
            let original = markdown(&resolve(&tree, Some(&edits), true));
            assert!(original.contains("Daily: —\nGoal: —"), "{original}");
        }
    }

    #[test]
    fn chart_copies_preserve_units_gaps_and_valid_scales() {
        let card = json!({"t":"card","c":[
            {"t":"line","p":{"label":"Latency","unit":"ms","values":[1e308_f64,0,7]}},
            {"t":"bars","p":{"unit":"%","values":[0,8]}},
            {"t":"ring","p":{"value":8,"max":0}},
            {"t":"progress","p":{"value":8,"max":null}},
            {"t":"progress","p":{"value":8,"max":-3}},
            {"t":"progress","p":{"value":8,"max":"?"}},
            {"t":"progress","p":{"value":8,"max":16}},
            {"t":"ring","p":{"value":8}}
        ]});
        let tree = parse(&card.to_string()).unwrap();
        for history in [false, true] {
            assert_eq!(
                markdown(&resolve(&tree, None, history)),
                "**Latency (ms)**\n- —\n- 0\n- 7\n**%**\n- 0\n- 8\n—\n—\n—\n—\n8/16\n8/100"
            );
        }
    }

    #[test]
    fn a_short_series_keeps_its_column_in_copied_values() {
        let lines = json!({"t":"card","c":[{"t":"line","p":{
            "labels":["Mon","Tue"],"values":[[12],[0,3]]
        }}]});
        let text = markdown(&lines);
        assert!(text.contains("- Mon: 12 / 0\n- Tue: — / 3"), "{text}");
    }

    #[test]
    fn a_number_where_text_belongs_is_shown_and_details_keep_their_content() {
        let card = json!({"t":"card","p":{"title":"Server","hero":42},"c":[
            {"t":"pairs","p":{"items":[["CPU",42],["Memory",8.5]]}},
            {"t":"line","p":{"values":[3,5],"labels":[2022,2023]}},
            {"t":"steps","p":{"items":[1,2],"current":1}},
            {"t":"stat","p":{"value":5.0}},
            {"t":"ring","p":{"label":"Done","value":{"field":"none"}}},
            {"t":"details","p":{"label":"Assumptions"},"c":["Rate 3%"]},
            {"t":"details","p":{"label":"More"},"c":["Term 30 years"]},
            {"t":"diff","p":{"patch":"- old\n+ new\n"}}
        ]});
        let card = parse(&card.to_string()).unwrap();
        assert_eq!(card["p"]["hero"], "42");
        assert_eq!(card["c"][0]["p"]["items"][1][1], "8.5");
        assert_eq!(card["c"][1]["p"]["labels"][0], "2022");
        assert_eq!(card["c"][1]["p"]["values"][0], 3);
        let keys = [&card["c"][5]["p"]["key"], &card["c"][6]["p"]["key"]];
        assert!(keys[0].is_string() && keys[1].is_string() && keys[0] != keys[1]);
        let bare = parse("[5.0, 2.50]").unwrap();
        assert_eq!(markdown(&bare), "5\n2.5");
        assert_eq!(
            markdown(&resolve(&card, None, true)),
            "**Server**\n# 42\n- CPU: 42\n- Memory: 8.5\n- 2022: 3\n- 2023: 5\n1 → **2**\n5\nDone: —\n**Assumptions**\nRate 3%\n**More**\nTerm 30 years\n```diff\n- old\n+ new\n```"
        );
    }

    #[test]
    fn interactive_drawings_are_bounded_and_have_a_text_alternative() {
        let mut p = json!({"label":"Utilization","width":100,"height":20,
            "shapes":[{"rect":[0,0,{"field":"used"},20],"fill":"accent"}]});
        assert!(valid_drawing(p.as_object().unwrap()));
        let raw = json!([{"t":"slider","p":{"key":"used","min":-10,"max":100}},{"t":"draw","p":p}]);
        let tree = parse(&raw.to_string()).unwrap();
        assert_eq!(
            resolve(&tree, None, false)["c"][1]["p"]["shapes"][0]["rect"][2],
            0
        );
        let edits = json!({"used":67.});
        assert_eq!(
            resolve(&tree, Some(&edits), false)["c"][1]["p"]["shapes"][0]["rect"][2],
            67.
        );
        assert!(markdown(&tree).contains("Utilization"));
        let mut drawing = json!({"t":"draw","p":p});
        drawing["p"]["shapes"] =
            json!([{"circle":[1,2,{"field":"missing"}]},{"line":[[0,0],[1,1]]}]);
        assert_eq!(
            resolve(&drawing, None, false)["p"]["shapes"],
            json!([{"line":[[0,0],[1,1]]}])
        );
        p["shapes"][0]["fill"] = json!("#111111");
        assert!(!valid_drawing(p.as_object().unwrap()));
        p["shapes"] = json!([{"line":vec![json!([0,1]);513]}]);
        assert!(!valid_drawing(p.as_object().unwrap()));
        p["shapes"] = json!([{"circle":[0,0,10]}]);
        p["label"] = json!("");
        assert!(!valid_drawing(p.as_object().unwrap()));
    }

    #[test]
    fn two_pass_parse_handles_complex_cards_streaming_and_non_field_key_collisions() {
        // A non-field node claiming key "k" prevents a later check with key "k" from surviving,
        // so a `when` referencing "k" is adopted once the card is whole, while waiting while partial.
        let body = r#"{"t":"card","p":{"title":"Complex","key":"k"},"c":[
            {"t":"check","p":{"key":"k","label":"Shadowed"}},
            {"t":"check","p":{"key":"real","label":"Real option"}},
            {"t":"text","p":{"value":"Adopted","when":{"field":"k"}}},
            {"t":"text","p":{"value":"Guarded","when":{"field":"real"}}},
            {"t":"draw","p":{"label":"Meter","width":100,"height":20,"shapes":[{"rect":[0,0,40,20],"fill":"accent"}]}},
            {"t":"button","p":{"action":"copy"}},
            {"t":"button","p":{"action":"reset"}},
            {"t":"button","p":{"action":"copy"}}
        ]}"#;
        let full = parse(body).unwrap();
        let kids = list(&full["c"]);
        // Shadowed check and 3rd button dropped; 6 children survive.
        assert_eq!(kids.len(), 6, "{kids:?}");
        assert_eq!(kids[0]["t"], "check");
        assert_eq!(kids[0]["p"]["key"], "real");
        assert_eq!(kids[0]["p"]["option"], true);
        // Orphan `when` on "k" was adopted (removed) in whole card.
        assert!(kids[1]["p"].get("when").is_none());
        // Valid `when` on "real" kept.
        assert_eq!(kids[2]["p"]["when"]["field"], "real");
        // Valid drawing accepted without cloning props.
        assert_eq!(kids[3]["t"], "draw");
        assert_eq!(kids[4]["p"]["secondary"], false);
        assert_eq!(kids[5]["p"]["secondary"], true);

        // Streaming prefix before the real check arrives keeps `when` pending (not adopted).
        let cut = body.find(r#"{"t":"draw""#).unwrap();
        let partial = parse(&body[..cut]).unwrap();
        assert_eq!(partial["p"]["partial"], true);
        let pkids = list(&partial["c"]);
        assert_eq!(pkids[1]["p"]["when"]["field"], "k");
        assert_eq!(
            markdown(&resolve(&partial, None, false)),
            "**Complex**\n- [ ] Real option"
        );
    }

    #[test]
    fn recent_card_titles_ignore_examples_and_keep_original_ordinals() {
        let text = "~~~~md\n~~~genmubot-card\n[\"Sample\"]\n~~~\n~~~~\n\
            ~~~genmubot-card\ninvalid\n~~~\n\
            ```genmubot-card\n[{\"t\":\"input\",\"p\":{\"key\":\"name\",\"label\":\"Name\",\"value\":\"Private\"}}]\n```\n\
            ~~~genmubot-card\n[\"Title\"]\n~~~";
        assert_eq!(
            card_titles(text).collect::<Vec<_>>(),
            [(2, "Title".into()), (1, "Name".into())]
        );
        assert!(card_titles("Inline `genmubot-card`").next().is_none());
        let field = json!({"t":"input","p":{"key":"note","value":"Private"}});
        assert_eq!(card_name(&field), "");
        for kind in ["slider", "filter", "link", "image"] {
            let item = json!({"t":kind, "p":{"key":"rate", "value":45, "src":"https://example.org", "url":"https://example.org"}});
            assert_eq!(card_name(&item), "");
        }
        let form = json!({"t":"stack","c":[field,{"t":"text","p":{"value":"**Estimate**"}}, {"t":"slider","p":{"label":"Amount"}}]});
        assert_eq!(card_name(&form), "Estimate");
    }

    #[test]
    fn history_and_copy_keep_examples_and_drop_wire_format() {
        let example = "````md\n```genmubot-card\n[]\n```\n````\n";
        let card = "~~~genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Sales\"},\"c\":[{\"t\":\"bars\",\"p\":{\"values\":[42],\"labels\":[\"Japan\"]}}]}\n~~~";
        let unknown = "```genmubot-card\n{\"t\":\"future\",\"fallback\":\"Try later\"}\n```";
        let text = format!("{example}start\n{card}\n{unknown}\nend");
        assert_eq!(
            readable(&text),
            format!("{example}start\n**Sales**\n- Japan: 42\nTry later\nend")
        );
        assert!(matches!(readable("ok"), Cow::Borrowed(_)));
        assert_eq!(
            readable(
                "OK\n```genmubot-card\n{\"p\":{\"title\":\"Not lost\"},\"t\":\"card\",\"c\":[{\""
            ),
            "OK\n**Not lost**"
        );
    }
}
