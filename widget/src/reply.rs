//! A reply uses plain data, even when it contains controls. Never evaluate its contents as
//! a widget program. Both the desktop and history readers use this same bounded projection.
use serde_json::{json, Map, Value};
use std::borrow::Cow;

/// A fenced block in a Bot's reply with this language is drawn as a card of widget parts.
pub const REPLY_CARD: &str = "genmubot-card";
// No reply part can register a script handler, URL or remote resource. The host binds
// controls by local field name, never by a program's handler ID.
const SHOWN: &[&str] = &[
    "card", "text", "rows", "row", "pairs", "steps", "badge", "icon", "stat", "stack", "columns",
    "spread", "grid", "spacer", "bars", "line", "ring", "progress", "empty", "diff", "draw",
];
const FIELDS: &[&str] = &["slider", "check", "toggle", "input", "filter", "details"];
pub const REPLY_PARTS: usize = 400;
pub const REPLY_DEPTH: usize = 12;
pub const MAX_FIELDS: usize = 64;
pub const INPUT_BYTES: usize = 4096;

/// Keep native parts, local controls and host commands. Never propagate a script handler.
pub fn display_only(node: &Value, depth: usize, left: &mut usize) -> Option<Value> {
    if depth > REPLY_DEPTH || *left == 0 {
        return None;
    }
    *left -= 1;
    if node.is_string() || node.is_number() {
        let value = node
            .as_str()
            .map_or_else(|| node.to_string(), str::to_owned);
        return Some(json!({"t":"text","p":{"value":value}}));
    }
    let kind = node["t"].as_str()?;
    let mut props = node["p"].as_object().cloned().unwrap_or_default();
    if !SHOWN.contains(&kind) && !control(kind, &mut props) {
        return None;
    }
    if matches!(kind, "stat" | "text" | "badge" | "row" | "empty") && node["p"]["value"].is_number()
    {
        props.insert(
            "value".into(),
            Value::String(node["p"]["value"].to_string()),
        );
    }
    if kind == "draw" && !valid_drawing(&node["p"]) {
        return None;
    }
    if kind == "diff"
        && node["p"]["patch"]
            .as_str()
            .is_none_or(|s| s.len() > 32768 || s.lines().count() > 400)
    {
        return None;
    }
    for name in ["pairs", "items", "notes", "labels"] {
        if let Some(items) = props.get_mut(name).and_then(Value::as_array_mut) {
            items.truncate(128);
        }
    }
    props.retain(|key, value| {
        !matches!(
            key.as_str(),
            "press"
                | "open"
                | "fold"
                | "folded"
                | "cover"
                | "logo"
                | "image"
                | "selected"
                | "change"
                | "submit"
                | "move"
                | "url"
                | "src"
                | "$h"
        ) && value.get("$h").is_none()
    });
    if !props.get("key").is_some_and(field_key) {
        props.remove("key");
    }
    let parts: Vec<Value> = node["c"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| display_only(part, depth + 1, left))
        .collect();
    Some(json!({"t":kind,"p":props,"c":parts}))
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

fn words(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The same human-readable representation used when carrying a widget into chat.
pub fn markdown(node: &Value) -> String {
    let mut lines = Vec::new();
    md(node, &mut lines);
    lines.join("\n")
}

fn md(node: &Value, out: &mut Vec<String>) {
    let p = &node["p"];
    let s = |key: &str| p[key].as_str().filter(|s| !s.is_empty());
    let kids = |out: &mut Vec<String>| {
        for child in list(&node["c"]) {
            md(child, out);
        }
    };
    match node["t"].as_str().unwrap_or_default() {
        "card" => {
            out.extend(
                s("cover")
                    .filter(|src| src.starts_with("https://"))
                    .map(|src| format!("![]({src})")),
            );
            out.extend(s("source").map(str::to_owned));
            out.extend(s("title").map(|t| format!("**{t}**")));
            out.extend(s("hero").map(|h| format!("# {h}")));
            kids(out);
        }
        "text" | "badge" | "empty" => out.extend(s("value").map(str::to_owned)),
        "bars" | "line" => {
            let labels = list(&p["labels"]);
            let values = list(&p["values"]);
            let series = values.first().is_some_and(Value::is_array);
            let values = if series {
                &values[..values.len().min(8)]
            } else {
                values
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
                    .map_or(String::new(), |name| format!("{name}: "));
                let nums = if series {
                    values
                        .iter()
                        .filter_map(|v| v.get(i))
                        .map(words)
                        .collect::<Vec<_>>()
                        .join(" / ")
                } else {
                    words(&values[i])
                };
                out.push(format!("- {name}{nums}"));
            }
        }
        "row" => {
            let title = s("title").unwrap_or_default();
            let mut line = match s("open") {
                Some(url) => format!("- [{title}]({url})"),
                None => format!("- {title}"),
            };
            let notes = list(&p["notes"]).iter();
            for words in s("tag")
                .into_iter()
                .chain(s("meta"))
                .chain(notes.filter_map(|note| note[0].as_str()))
            {
                line.push_str(&format!(" · {words}"));
            }
            let ends = list(&node["c"]).iter();
            for value in s("value")
                .into_iter()
                .chain(ends.filter_map(|c| c["p"]["value"].as_str()))
            {
                line.push_str(&format!(" — {value}"));
            }
            out.push(line);
        }
        "pairs" => {
            for pair in list(&p["items"]) {
                out.push(format!(
                    "- {}: {}",
                    pair[0].as_str().unwrap_or_default(),
                    words(&pair[1])
                ));
            }
        }
        "steps" => {
            let current = p["current"].as_u64().unwrap_or(0) as usize;
            let items: Vec<String> = list(&p["items"])
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let name = v.as_str().unwrap_or_default();
                    if i == current {
                        format!("**{name}**")
                    } else {
                        name.to_owned()
                    }
                })
                .collect();
            out.push(items.join(" → "));
        }
        "stat" => out.push(format!(
            "{}: {}",
            s("label").unwrap_or_default(),
            words(&p["value"])
        )),
        "ring" | "progress" => out.push(format!(
            "{}{}/{}",
            s("label").map(|l| format!("{l}: ")).unwrap_or_default(),
            p["value"],
            p["max"].as_f64().unwrap_or(100.0)
        )),
        "link" => {
            let url = s("url").unwrap_or_default();
            out.push(format!("[{}]({url})", s("label").unwrap_or(url)));
        }
        "image" => {
            if let Some(src) = s("src").filter(|src| src.starts_with("https://")) {
                out.push(format!("![{}]({src})", s("alt").unwrap_or_default()));
            }
            out.extend(s("caption").map(str::to_owned));
        }
        "slider" | "input" | "filter" => out.push(format!(
            "{}: {}",
            s("label")
                .or_else(|| s("placeholder"))
                .or_else(|| s("key"))
                .unwrap_or_default(),
            words(&p["value"])
        )),
        "details" => {
            out.extend(s("label").map(|v| format!("**{v}**")));
            kids(out);
        }
        "diff" => out.extend(s("patch").map(str::to_owned)),
        "draw" => out.extend(s("label").map(str::to_owned)),
        "toggle" | "check" => out.push(format!(
            "- [{}] {}",
            if p["value"] == true { "x" } else { " " },
            s("label").unwrap_or_default()
        )),
        _ => kids(out),
    }
}

/// Keep the same per-card memory budget as a widget program, including incomplete replies.
pub const MAX_BYTES: usize = crate::CODE_LIMIT;

/// Find the end of the last complete immediate child, ignoring punctuation inside JSON
/// strings. Only close the outer container(s); serde still has to accept the entire prefix.
/// In particular no partially received number, string or control becomes actionable.
fn prefix(source: &str) -> Option<Value> {
    let source = source.trim_start();
    let array = source.starts_with('[');
    if !array && !source.starts_with('{') {
        return None;
    }
    let mut depth = 0usize;
    let mut string = false;
    let mut escape = false;
    let mut children = false;
    let mut last = None;
    let target = if array { 1 } else { 2 };
    for (i, b) in source.bytes().enumerate() {
        if string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                string = false;
                if children && depth == target {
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
                    children = true;
                    last = Some(i + 1);
                }
                depth += 1;
            }
            b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return None;
                }
                if children && depth == target {
                    last = Some(i + 1);
                }
                if children && depth < target {
                    break;
                }
            }
            b',' if children && depth == target => last = Some(i),
            _ => {}
        }
    }
    let mut json = source[..last?].to_owned();
    json.push(']');
    if !array {
        json.push('}');
    }
    serde_json::from_str(&json).ok()
}

/// A card that is still arriving, was stopped or cut short, or ends in a stray comma keeps
/// the parts that are complete, and says so in `p.partial`.
pub fn parse(source: &str) -> Option<Value> {
    if source.len() > MAX_BYTES {
        return None;
    }
    let (node, whole) = match serde_json::from_str::<Value>(source) {
        Ok(v) => (v, true),
        Err(_) => (prefix(source)?, false),
    };
    let node = match node {
        Value::Array(parts) => json!({"t":"stack","c":parts}),
        node => node,
    };
    let mut remaining = REPLY_PARTS;
    let mut tree = display_only(&node, 0, &mut remaining)?;
    let mut keys = std::collections::HashSet::new();
    let mut buttons = 0;
    // Ambiguous controls share neither state nor input focus. Assign styles here so that
    // the first action is primary regardless of how the model grouped its children.
    fn unique(
        node: &mut Value,
        keys: &mut std::collections::HashSet<String>,
        buttons: &mut u8,
    ) -> bool {
        if node["t"] == "button" {
            if *buttons >= 2 {
                return false;
            }
            node["p"]["secondary"] = json!(*buttons > 0);
            *buttons += 1;
        }
        if let Some(key) = node["p"]["key"].as_str() {
            if keys.len() >= MAX_FIELDS || !keys.insert(key.to_owned()) {
                return false;
            }
        }
        if let Some(parts) = node["c"].as_array_mut() {
            parts.retain_mut(|c| unique(c, keys, buttons));
        }
        true
    }
    unique(&mut tree, &mut keys, &mut buttons);
    if let Some(p) = tree["p"].as_object_mut() {
        p.remove("partial");
        if !whole {
            p.insert("partial".into(), Value::Bool(true));
        }
    }
    if matches!(
        tree["t"].as_str(),
        Some("stack" | "card" | "grid" | "columns" | "rows" | "spread")
    ) && list(&tree["c"]).is_empty()
        && !["title", "hero", "source"]
            .iter()
            .any(|k| tree["p"][k].as_str().is_some_and(|v| !v.is_empty()))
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
    let node = serde_json::from_str::<Value>(source)
        .ok()
        .or_else(|| prefix(source))?;
    let result = [
        &node["fallback"],
        &node["p"]["summary"],
        &node["p"]["title"],
    ]
    .into_iter()
    .filter_map(|v| v.as_str())
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(str::to_owned);
    result
}

/// Project only Bot-written card fences. Keep ordinary Markdown, literal examples in other
/// code fences, and especially user messages unchanged. No allocation on plain replies.
pub fn readable(text: &str) -> Cow<'_, str> {
    if !text.contains(REPLY_CARD) {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    let mut open = None;
    let mut card = None;
    let mut pos = 0;
    let mut copied = 0;
    for line in text.split_inclusive('\n') {
        let end = pos + line.len();
        if let Some(fence) = open {
            if fence_closes(line, fence) {
                open = None;
                if let Some(start) = card.take() {
                    out.push_str(&plain(&text[start..pos]));
                    if line.ends_with('\n') {
                        out.push('\n');
                    }
                    copied = end;
                }
            }
        } else if let Some(fence) = fence_opens(line) {
            open = Some(fence);
            if spaced(line).0[fence.1..].split_whitespace().next() == Some(REPLY_CARD) {
                out.push_str(&text[copied..pos]);
                card = Some(end);
            }
        }
        pos = end;
    }
    if let Some(start) = card {
        out.push_str(&plain(&text[start..]));
    } else if copied == 0 {
        return Cow::Borrowed(text);
    } else {
        out.push_str(&text[copied..]);
    }
    Cow::Owned(out)
}

fn plain(source: &str) -> String {
    parse(source)
        .map(|node| markdown(&resolve(&node, None, true)))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| fallback(source))
        .unwrap_or_default()
}

pub fn field_key(key: &Value) -> bool {
    key.as_str().is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 64
            && s.chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
    })
}

fn control(kind: &str, p: &mut Map<String, Value>) -> bool {
    let get = |key: &str| p.get(key).unwrap_or(&Value::Null);
    if kind == "button" {
        let named = |k: &str| {
            get(k).as_str().is_some_and(|s| {
                !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
            })
        };
        return match get("action").as_str() {
            Some("copy" | "reset") => true,
            Some("github") => named("repo") && get("number").as_u64().is_some_and(|n| n > 0),
            Some("mail" | "reply") => named("mailbox") && named("folder") && named("id"),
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
            let min = get("min").as_f64().unwrap_or(0.0);
            let max = get("max").as_f64().unwrap_or(100.0);
            let step = get("step").as_f64().unwrap_or(1.0);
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
            if options.contains(value) {
                value.clone()
            } else {
                options[0].clone()
            }
        }
        "input" => {
            if !matches!(
                get("kind").as_str(),
                None | Some("text" | "number" | "multiline")
            ) {
                return false;
            }
            let text = words(value);
            if text.len() > INPUT_BYTES {
                return false;
            }
            Value::String(text)
        }
        _ => Value::Bool(value == true),
    };
    p.insert("value".into(), initial);
    true
}

// Revalidate old edits when a streamed or regenerated card changes a field's type or
// choices. A branch can arrive before its control. Never show both choices meanwhile.
fn fields(node: &Value, edits: &Value, values: &mut Map<String, Value>) -> bool {
    let p = &node["p"];
    let kind = node["t"].as_str().unwrap_or_default();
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
            "slider" => edit.as_f64().is_some_and(|n| {
                (p["min"].as_f64().unwrap_or(0.)..=p["max"].as_f64().unwrap_or(100.)).contains(&n)
            }),
            _ => edit.is_boolean(),
        };
        values.insert(key.into(), if valid { edit } else { &p["value"] }.clone());
        dynamic = true;
    }
    for child in list(&node["c"]) {
        dynamic |= fields(child, edits, values);
    }
    dynamic
}

// A deliberately small numeric expression for projections. No string interpolation into
// actions or resource IDs, no recursion into the user's values, no script engine.
fn calculate(value: &Value, fields: &Map<String, Value>) -> Option<f64> {
    let number = |v: &Value| {
        v.as_f64()
            .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
    };
    let n = number(fields.get(value["field"].as_str()?)?)?;
    let mul = value.get("mul").map_or(Some(1.0), |v| {
        v.as_f64().or_else(|| number(fields.get(v.as_str()?)?))
    })?;
    let n = n * mul + value["add"].as_f64().unwrap_or(0.0);
    n.is_finite().then_some(n.clamp(-1e12, 1e12))
}

/// A computed number as a person writes it: thousands grouped, with the decimals the card
/// asks for, or at most two when it names none (3.2 stays 3.2, 150 stays 150).
fn amount(n: f64, digits: Option<usize>) -> String {
    let text = match digits {
        Some(digits) => format!("{n:.digits$}"),
        None => format!("{n:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
    };
    let (sign, text) = match text.strip_prefix('-') {
        // What rounds to zero has no sign.
        Some(rest) if rest.bytes().any(|b| b.is_ascii_digit() && b != b'0') => ("-", rest),
        Some(rest) => ("", rest),
        None => ("", text.as_str()),
    };
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let mut out = String::from(sign);
    for (i, digit) in whole.bytes().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit as char);
    }
    if !part.is_empty() {
        out.push('.');
        out.push_str(part);
    }
    out
}

const GEOMETRY: &[&str] = &["rect", "circle", "arc", "line", "polygon", "label"];

fn valid_drawing(p: &Value) -> bool {
    let width = p["width"].as_f64().unwrap_or(100.);
    let height = p["height"].as_f64().unwrap_or(100.);
    let shapes = list(&p["shapes"]);
    if !(1.0..=4096.).contains(&width)
        || !(1.0..=4096.).contains(&height)
        || !(0.05..=2.0).contains(&(height / width))
        || !(1..=128).contains(&shapes.len())
        || p["label"].as_str().is_none_or(|s| s.trim().is_empty())
    {
        return false;
    }
    let mut points = 0;
    let coordinate =
        |v: &Value| v.as_f64().is_some_and(|n| n.abs() <= 10000.) || field_key(&v["field"]);
    shapes.iter().all(|item| {
        if ["fill", "stroke"].iter().any(|k| {
            item.get(k).is_some()
                && !matches!(
                    item[k].as_str(),
                    Some(
                        "text"
                            | "muted"
                            | "accent"
                            | "surface"
                            | "success"
                            | "warning"
                            | "danger"
                            | "iris"
                    )
                )
        }) {
            return false;
        }
        if ["radius", "width", "size"].iter().any(|k| {
            item.get(k)
                .is_some_and(|v| v.as_f64().is_none_or(|n| !(0.0..=128.).contains(&n)))
        }) {
            return false;
        }
        let Some(key) = GEOMETRY.iter().find(|k| item.get(**k).is_some()) else {
            return false;
        };
        let a = list(&item[key]);
        match *key {
            "label" => {
                a.len() == 3
                    && a[2].as_str().is_some_and(|v| v.len() <= 128)
                    && a[..2].iter().all(coordinate)
            }
            "line" | "polygon" => {
                points += a.len();
                points <= 512
                    && a.len() >= 2
                    && a.iter()
                        .all(|p| list(p).len() == 2 && list(p).iter().all(coordinate))
            }
            kind => {
                a.len()
                    == match kind {
                        "circle" => 3,
                        "rect" => 4,
                        _ => 5,
                    }
                    && a.iter().all(coordinate)
            }
        }
    })
}

fn project_numbers(v: &mut Value, fields: &Map<String, Value>, limit: f64) {
    if let Some(a) = v.as_array_mut() {
        for n in a {
            project_numbers(n, fields, limit);
        }
    } else if v.is_object() {
        *v = json!(calculate(v, fields).unwrap_or(0.).clamp(-limit, limit));
    }
}

fn project(node: &mut Value, fields: &Map<String, Value>, history: bool) {
    let Some(kind) = node["t"].as_str() else {
        return;
    };
    let control = FIELDS.contains(&kind);
    let numeric = matches!(kind, "progress" | "ring");
    let display = matches!(kind, "stat" | "text" | "badge" | "row");
    let detail = kind == "details";
    let draw = kind == "draw";
    let chart = matches!(kind, "bars" | "line");
    let p = &mut node["p"];
    if control {
        if let Some(value) = p["key"].as_str().and_then(|key| fields.get(key)) {
            p["value"] = value.clone();
        }
    } else if draw {
        if let Some(shapes) = p["shapes"].as_array_mut() {
            for item in shapes {
                if let Some(key) = GEOMETRY.iter().find(|k| item.get(**k).is_some()) {
                    project_numbers(&mut item[key], fields, 10000.);
                    let sizes = match *key {
                        "rect" => 2,
                        "circle" | "arc" => 1,
                        _ => 0,
                    };
                    for i in 2..2 + sizes {
                        if item[key][i].as_f64().is_some_and(|n| n < 0.) {
                            item[key][i] = json!(0);
                        }
                    }
                }
            }
        }
    } else if chart {
        project_numbers(&mut p["values"], fields, 1e12);
    } else if (display || numeric) && p["value"].is_object() {
        let spec = &p["value"];
        let n = calculate(spec, fields);
        p["value"] = if numeric {
            json!(n.unwrap_or_default())
        } else {
            let digits = spec["digits"].as_u64().map(|d| d.min(6) as usize);
            let suffix = spec["suffix"].as_str().unwrap_or_default();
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
            if !history
                && !when.is_null()
                && !when["field"]
                    .as_str()
                    .and_then(|key| fields.get(key))
                    .is_some_and(|v| Some(v) == when.get("eq"))
            {
                return false;
            }
            project(child, fields, history);
            true
        });
    }
}

/// Skip materializing a second tree for static cards. A history reader includes every
/// branch and the author's initial values, never the owner's local edits.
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
        assert!(parse(&" ".repeat(MAX_BYTES + 1)).is_none());
    }

    #[test]
    fn a_reply_that_stops_mid_card_keeps_the_parts_that_arrived() {
        let done = r#"{"t":"stat","p":{"label":"A","value":"1"}}"#;
        let open = format!(r#"{{"t":"card","p":{{"title":"Plan","partial":true}},"c":[{done}"#);
        // Stopped or cut by the length limit, and a stray comma before the end.
        for rest in [r#",{"t":"stat","p":{"label":"B","va"#, ",]}"] {
            let card = parse(&format!("{open}{rest}")).expect(rest);
            assert_eq!(card["c"].as_array().unwrap().len(), 1, "{rest}");
            assert_eq!(card["p"]["partial"], true, "{rest}");
            let fence = format!("```genmubot-card\n{open}{rest}\n```");
            assert_eq!(readable(&fence), "**Plan**\nA: 1", "{rest}");
        }
        // Only the reader decides that a card is partial.
        let whole = parse(&format!("{open}]}}")).unwrap();
        assert!(whole["p"].get("partial").is_none());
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
            {"t":"card","p":{"title":"Safe","press":{"$h":3},"cover":"https://example.test","open":"file:///tmp"}},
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
            {"t":"button","p":{"action":"copy","open":"file:///tmp"}},
            {"t":"button","p":{"action":"reset","secondary":false}},
            {"t":"button","p":{"action":"widget","widget":"not-allowed"}}
        ]);
        let tree = parse(&raw.to_string()).unwrap();
        assert_eq!(list(&tree["c"]).len(), 4);
        assert_eq!(
            tree["c"][2]["p"],
            json!({"action":"copy","secondary":false})
        );
        assert_eq!(
            tree["c"][3]["p"],
            json!({"action":"reset","secondary":true})
        );
        let data = tree.to_string();
        for bad in ["$h", "https://", "file:///", "run()", "unsafe"] {
            assert!(!data.contains(bad));
        }
    }

    #[test]
    fn conditional_parts_wait_for_the_correct_control_and_history_never_uses_drafts() {
        let branch =
            json!({"t":"text","p":{"when":{"field":"range","eq":"Week"},"value":"Weekly"}});
        let prefix = parse(&json!(["Budget", branch]).to_string()).unwrap();
        assert_eq!(markdown(&resolve(&prefix, None, false)), "Budget");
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
        let stale = json!({"range":"Unknown","price":false,"days":435});
        assert_eq!(markdown(&resolve(&card, Some(&stale), false)), history);
    }

    #[test]
    fn interactive_drawings_are_bounded_and_have_a_text_alternative() {
        let mut p = json!({"label":"Utilization","width":100,"height":20,
            "shapes":[{"rect":[0,0,{"field":"used"},20],"fill":"accent"}]});
        assert!(valid_drawing(&p));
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
        p["shapes"][0]["fill"] = json!("#111111");
        assert!(!valid_drawing(&p));
        p["shapes"] = json!([{"line":vec![json!([0,1]);513]}]);
        assert!(!valid_drawing(&p));
        p["shapes"] = json!([{"circle":[0,0,10]}]);
        p["label"] = json!("");
        assert!(!valid_drawing(&p));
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
