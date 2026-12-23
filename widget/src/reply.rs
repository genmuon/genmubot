//! A reply uses plain data, even when it contains controls. Never evaluate its contents as
//! a widget program. Both the desktop and history readers use this same bounded projection.
use serde_json::{json, Map, Value};
use std::borrow::Cow;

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
const FIELDS: &[&str] = &["slider", "check", "toggle", "input", "filter", "details"];
pub const REPLY_PARTS: usize = 400;
pub const REPLY_DEPTH: usize = 12;
pub const MAX_FIELDS: usize = 64;
pub const INPUT_BYTES: usize = 4096;

fn decolor_str(s: String) -> String {
    match toneless(Cow::Borrowed(&s)) {
        Cow::Borrowed(_) => s,
        Cow::Owned(clean) => clean,
    }
}

fn clean_display_value(v: &mut Value) {
    if v.is_number() {
        *v = Value::String(words(v));
    } else if let Some(s) = v.as_str() {
        if let Cow::Owned(clean) = toneless(Cow::Borrowed(s)) {
            *v = Value::String(clean);
        }
    }
}

fn normalize_note_tone(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if matches!(
        trimmed.as_str(),
        "success" | "warning" | "danger" | "iris" | "muted" | "strong" | "accent" | "info"
    ) {
        trimmed
    } else {
        String::new()
    }
}

fn normalize_row_note(item: &Value) -> Option<Value> {
    match item {
        Value::String(s) => Some(json!([decolor_str(s.clone()), ""])),
        Value::Number(_) => Some(json!([words(item), ""])),
        Value::Array(pair) => {
            let first = pair.first().filter(|v| v.is_string() || v.is_number())?;
            let text = decolor_str(words(first));
            let tone = pair
                .get(1)
                .and_then(Value::as_str)
                .map(normalize_note_tone)
                .unwrap_or_default();
            Some(json!([text, tone]))
        }
        Value::Object(obj) => {
            let first = obj.get("text").filter(|v| v.is_string() || v.is_number())?;
            let text = decolor_str(words(first));
            let tone = obj
                .get("tone")
                .and_then(Value::as_str)
                .map(normalize_note_tone)
                .unwrap_or_default();
            Some(json!([text, tone]))
        }
        _ => None,
    }
}

/// Keep native parts, local controls and host commands. Never propagate a script handler.
pub fn display_only(node: &Value, depth: usize, left: &mut usize) -> Option<Value> {
    if depth > REPLY_DEPTH || *left == 0 {
        return None;
    }
    *left -= 1;
    if node.is_string() || node.is_number() {
        return Some(json!({"t":"text","p":{"value":decolor_str(words(node))}}));
    }
    let kind = node["t"].as_str()?;
    let mut props = node["p"].as_object().cloned().unwrap_or_default();
    // JSON has numbers where a part shows text: 42 reads the same as "42".
    // Tone links inside card string fields are stripped to clean display text.
    for name in [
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
    ] {
        if let Some(v) = props.get_mut(name) {
            clean_display_value(v);
        }
    }
    if matches!(kind, "stat" | "text" | "badge" | "row" | "empty") {
        if let Some(v) = props.get_mut("value") {
            clean_display_value(v);
        }
    }
    if let Some(suffix) = props
        .get_mut("value")
        .and_then(Value::as_object_mut)
        .and_then(|spec| spec.get_mut("suffix"))
    {
        clean_display_value(suffix);
    }
    if kind == "row" {
        if props.get("notes").is_some_and(|v| !v.is_array()) {
            props.remove("notes");
        } else if let Some(items) = props.get_mut("notes").and_then(Value::as_array_mut) {
            items.truncate(128);
            *items = items.iter().filter_map(normalize_row_note).collect();
        }
    }
    for name in ["pairs", "items", "labels"] {
        if let Some(items) = props.get_mut(name).and_then(Value::as_array_mut) {
            items.truncate(128);
            for item in items {
                match item.as_array_mut() {
                    Some(pair) => pair.iter_mut().for_each(clean_display_value),
                    None => clean_display_value(item),
                }
            }
        }
    }
    if kind == "draw" {
        if let Some(shapes) = props.get_mut("shapes").and_then(Value::as_array_mut) {
            for shape in shapes {
                if let Some(label) = shape.get_mut("label").and_then(Value::as_array_mut) {
                    if let Some(words) = label.get_mut(2) {
                        clean_display_value(words);
                    }
                }
            }
        }
    }
    // A disclosure reads like layout, so its key is easy to forget. Its place in the
    // card names it: the parts before it never change while the card arrives.
    if kind == "details" && !props.get("key").is_some_and(field_key) {
        let place = format!("_details_{}", REPLY_PARTS.saturating_sub(*left));
        props.insert("key".into(), Value::String(place));
    }
    if !SHOWN.contains(&kind) && !control(kind, &mut props) {
        return None;
    }
    if kind == "draw" && !valid_drawing(&Value::Object(props.clone())) {
        return None;
    }
    if kind == "diff"
        && node["p"]["patch"]
            .as_str()
            .is_none_or(|s| s.len() > 32768 || s.lines().count() > 400)
    {
        return None;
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

fn row_note_text(note: &Value) -> Option<&str> {
    note.as_str()
        .or_else(|| note.get(0).and_then(Value::as_str))
        .or_else(|| note.get("text").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn words(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        // 5.0 is how a float prints, not what a person wrote.
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0. && f.abs() < 1e15 => format!("{f:.0}"),
            _ => n.to_string(),
        },
        _ => String::new(),
    }
}

/// The same human-readable representation used when carrying a widget into chat.
pub fn markdown(node: &Value) -> String {
    let mut lines = Vec::new();
    md(node, &mut lines, false);
    lines.join("\n")
}

/// History keeps every branch of a choice. `choices` says which one each belongs to, on a
/// line of its own so a list, a heading or a fence under it still starts its line.
fn md(node: &Value, out: &mut Vec<String>, choices: bool) {
    let start = out.len();
    md_part(node, out, choices);
    let when = &node["p"]["when"];
    let choice = match (&when["eq"], when["field"].as_str()) {
        (Value::Bool(false), Some(field)) => format!("{field} ✗"),
        (Value::Null | Value::Bool(true), Some(field)) => format!("{field} ✓"),
        (eq, _) => words(eq),
    };
    if choices && !choice.is_empty() && out.len() > start {
        out.insert(start, format!("[{choice}]"));
    }
}

fn md_part(node: &Value, out: &mut Vec<String>, choices: bool) {
    let p = &node["p"];
    let s = |key: &str| p[key].as_str().filter(|s| !s.is_empty());
    let kids = |out: &mut Vec<String>| {
        for child in list(&node["c"]) {
            md(child, out, choices);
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
            out.extend(
                s("label")
                    .or_else(|| s("title"))
                    .map(|t| format!("**{t}**")),
            );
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
                .chain(notes.filter_map(row_note_text))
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
            "{}{}",
            s("label").map(|l| format!("{l}: ")).unwrap_or_default(),
            words(&p["value"])
        )),
        "ring" | "progress" => out.push(format!(
            "{}{}/{}",
            s("label").map(|l| format!("{l}: ")).unwrap_or_default(),
            p["value"].as_f64().map_or("0".into(), |n| amount(n, None)),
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
        // Unfenced, the lines of a patch turn into lists and headings.
        "diff" => out.extend(s("patch").map(|patch| {
            let fence = if patch.contains("```") { "~~~~" } else { "```" };
            format!("{fence}diff\n{}\n{fence}", patch.trim_end())
        })),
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
                // The list of parts closed, perhaps after a stray comma: keep up to it.
                if children && depth < target {
                    break;
                }
                if depth == 0 {
                    return None;
                }
                if children && depth == target {
                    last = Some(i + 1);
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
    // Only the first value is the card: a bracket too many does not lose it.
    // More parts written after it were lost, and the card says it is incomplete.
    // Loose words that only begin like a value are not a card.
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
    // A branch waits for its control only while the card can still bring one. In a whole
    // card a branch whose control is missing or was refused is shown, not lost.
    fn controls(node: &Value, keys: &mut std::collections::HashSet<String>) {
        if FIELDS.contains(&node["t"].as_str().unwrap_or_default()) {
            keys.extend(node["p"]["key"].as_str().map(str::to_owned));
        }
        list(&node["c"]).iter().for_each(|c| controls(c, keys));
    }
    fn adopt(node: &mut Value, keys: &std::collections::HashSet<String>) {
        if !node["p"]["when"]["field"]
            .as_str()
            .is_some_and(|field| keys.contains(field))
        {
            node["p"].as_object_mut().map(|p| p.remove("when"));
        }
        if let Some(parts) = node["c"].as_array_mut() {
            parts.iter_mut().for_each(|c| adopt(c, keys));
        }
    }
    if whole {
        keys.clear();
        controls(&tree, &mut keys);
        adopt(&mut tree, &keys);
    }
    // A tick that shows or hides another part is an option that is on, not an item done.
    fn asked(node: &Value, fields: &mut std::collections::HashSet<String>) {
        fields.extend(node["p"]["when"]["field"].as_str().map(str::to_owned));
        list(&node["c"]).iter().for_each(|c| asked(c, fields));
    }
    fn options(node: &mut Value, fields: &std::collections::HashSet<String>) {
        if node["t"] == "check" {
            let option = node["p"]["key"]
                .as_str()
                .is_some_and(|key| fields.contains(key));
            node["p"]["option"] = Value::Bool(option);
        }
        if let Some(parts) = node["c"].as_array_mut() {
            parts.iter_mut().for_each(|c| options(c, fields));
        }
    }
    keys.clear();
    asked(&tree, &mut keys);
    options(&mut tree, &keys);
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
    let node = serde_json::Deserializer::from_str(source)
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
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
    toneless(walk(text, false))
}

/// Words a Bot coloured, written `[down 40%](tone:danger)`: a link's shape, so a reader that
/// knows no tones still shows the words.
#[derive(Debug, PartialEq)]
pub struct Tone<'a> {
    pub whole: std::ops::Range<usize>,
    pub words: std::ops::Range<usize>,
    pub name: &'a str,
}

const TONE: &str = "](tone:";

fn canonical_tone_name(trimmed: &str) -> &str {
    if trimmed.eq_ignore_ascii_case("accent") {
        "accent"
    } else if trimmed.eq_ignore_ascii_case("success") {
        "success"
    } else if trimmed.eq_ignore_ascii_case("warning") {
        "warning"
    } else if trimmed.eq_ignore_ascii_case("danger") {
        "danger"
    } else if trimmed.eq_ignore_ascii_case("info") {
        "info"
    } else if trimmed.eq_ignore_ascii_case("muted") {
        "muted"
    } else if trimmed.eq_ignore_ascii_case("iris") {
        "iris"
    } else if trimmed.eq_ignore_ascii_case("strong") {
        "strong"
    } else {
        trimmed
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
    let bytes = text.as_bytes();
    let mut fence = None;
    let mut open: Vec<usize> = Vec::new();
    let mut at = 0; // Up to here is read: a code span may run past its line.
    let mut line_start = 0;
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
                    let run =
                        |from: usize| bytes[from..].iter().take_while(|b| **b == b'`').count();
                    let count = run(at);
                    at += count;
                    let end = text[at..].find("\n\n").map_or(text.len(), |end| at + end);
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
                b'[' => open.push(at),
                b']' => {
                    let parsed = text
                        .get(at..at + TONE.len())
                        .filter(|prefix| prefix.eq_ignore_ascii_case(TONE))
                        .and_then(|_| {
                            let rest = &text[at + TONE.len()..];
                            let raw_name = rest.split_once(')')?.0;
                            let trimmed = raw_name.trim_matches([' ', '\t']);
                            (!trimmed.is_empty()
                                && trimmed.bytes().all(|b| b.is_ascii_alphabetic()))
                            .then_some((raw_name.len(), canonical_tone_name(trimmed)))
                        });
                    let start = open.pop().filter(|start| start + 1 < at);
                    if let (Some(start), Some((raw_len, name))) = (start, parsed) {
                        let whole = start..at + TONE.len() + raw_len + 1;
                        let words = start + 1..at;
                        at = whole.end;
                        found.push(Tone { whole, words, name });
                        continue;
                    }
                }
                _ => {}
            }
            at += 1;
        }
        line_start = line_end;
    }
    found
}

/// A reply without its colours, for a place that keeps or shows it as text.
pub fn toneless(text: Cow<'_, str>) -> Cow<'_, str> {
    let marks = tones(&text);
    if marks.is_empty() {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for Tone { whole, words, .. } in marks {
        out.push_str(&text[from..whole.start]);
        out.push_str(&text[words]);
        from = whole.end;
    }
    out.push_str(&text[from..]);
    Cow::Owned(out)
}

/// For a place with no card and no notice to stand in for one, such as a connected channel:
/// projects valid cards, strips internal action/plan fences, unwraps internal/workspace links,
/// and keeps a card that could not be read as written, without reverting the others to raw JSON.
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
    let mut out = String::new();
    let mut copied = 0;
    for (kind, range, source) in blocks {
        if range.start < copied {
            continue;
        }
        match kind {
            SpecialFence::Card => {
                out.push_str(&text[copied..range.start]);
                if let Some(words) = plain(source) {
                    out.push_str(&words);
                } else if for_send && !matches!(source.trim(), "" | "{}") {
                    out.push_str(&text[range.clone()]);
                }
                copied = range.end;
            }
            SpecialFence::Stripped => {
                out.push_str(&text[copied..range.start]);
                let after = &text[range.end..];
                if after.trim().is_empty() {
                    let trimmed = out.trim_end_matches([' ', '\t', '\r', '\n']).len();
                    out.truncate(trimmed);
                    copied = text.len();
                } else {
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
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

fn special_blocks(text: &str) -> Vec<(SpecialFence, std::ops::Range<usize>, &str)> {
    let mut blocks = Vec::new();
    let mut open = None;
    let mut special = None;
    let mut pos = 0;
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
            let kind = match spaced(line).0[fence.1..].split_whitespace().next() {
                Some(REPLY_CARD) => Some(SpecialFence::Card),
                Some(CAT_ACTIONS | PLAN_FENCE) => Some(SpecialFence::Stripped),
                _ => None,
            };
            if let Some(kind) = kind {
                special = Some((kind, pos, end));
            }
        }
        pos = end;
    }
    if let Some((kind, start, body)) = special {
        blocks.push((kind, start..text.len(), &text[body..]));
    }
    blocks
}

fn parse_link_destination(after_bracket: &str) -> Option<(&str, usize, bool)> {
    let inner = after_bracket.strip_prefix('(')?;
    let trimmed = inner.trim_start_matches([' ', '\t']);
    let lead_ws = inner.len() - trimmed.len();
    if let Some(after_lt) = trimmed.strip_prefix('<') {
        let bytes = after_lt.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'\n' | b'\r' | b'<' => return None,
                b'>' => {
                    let target = &after_lt[..i];
                    let rest = &after_lt[i + 1..];
                    let rest_trimmed = rest.trim_start_matches([' ', '\t']);
                    let mid_ws = rest.len() - rest_trimmed.len();
                    let close_offset = if let Some(after_close) = rest_trimmed.strip_prefix(')') {
                        let _ = after_close;
                        0
                    } else if rest_trimmed.starts_with('"') || rest_trimmed.starts_with('\'') {
                        let quote = rest_trimmed.as_bytes()[0];
                        let mut j = 1;
                        let rb = rest_trimmed.as_bytes();
                        let mut end_quote = None;
                        while j < rb.len() {
                            if rb[j] == b'\\' {
                                j += 2;
                                continue;
                            }
                            if rb[j] == b'\n' || rb[j] == b'\r' {
                                return None;
                            }
                            if rb[j] == quote {
                                end_quote = Some(j + 1);
                                break;
                            }
                            j += 1;
                        }
                        let end_quote = end_quote?;
                        let tail = rest_trimmed[end_quote..].trim_start_matches([' ', '\t']);
                        if !tail.starts_with(')') {
                            return None;
                        }
                        rest_trimmed.len() - tail.len()
                    } else {
                        return None;
                    };
                    let consumed = 1 + lead_ws + 1 + i + 1 + mid_ws + close_offset + 1;
                    return Some((target, consumed, true));
                }
                _ => i += 1,
            }
        }
        return None;
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut depth = 1usize;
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
                    let target = &trimmed[..i];
                    let consumed = 1 + lead_ws + i + 1;
                    return Some((target, consumed, false));
                }
                i += 1;
            }
            b' ' | b'\t' if depth == 1 => {
                let rest = trimmed[i..].trim_start_matches([' ', '\t']);
                if rest.starts_with(')') {
                    let ws = trimmed[i..].len() - rest.len();
                    let target = &trimmed[..i];
                    return Some((target, 1 + lead_ws + i + ws + 1, false));
                }
                if rest.starts_with('"') || rest.starts_with('\'') {
                    let quote = rest.as_bytes()[0];
                    let rb = rest.as_bytes();
                    let mut j = 1;
                    let mut end_quote = None;
                    while j < rb.len() {
                        if rb[j] == b'\\' {
                            j += 2;
                            continue;
                        }
                        if rb[j] == b'\n' || rb[j] == b'\r' {
                            return None;
                        }
                        if rb[j] == quote {
                            end_quote = Some(j + 1);
                            break;
                        }
                        j += 1;
                    }
                    let end_quote = end_quote?;
                    let tail = rest[end_quote..].trim_start_matches([' ', '\t']);
                    if !tail.starts_with(')') {
                        return None;
                    }
                    let total_rest = trimmed[i..].len() - tail.len();
                    let target = &trimmed[..i];
                    return Some((target, 1 + lead_ws + i + total_rest + 1, false));
                }
                return None;
            }
            b' ' | b'\t' => return None,
            _ => i += 1,
        }
    }
    None
}

/// Whether a target without a scheme is a web page: a lower-case host under a common top-level
/// domain, then a path. `src/main.rs:12`, `outputs/plan.md` and `conf.d/a.conf` are files.
// Known limit: a host under a domain not listed here reads as a file, and its address is lost.
fn is_web_host(target: &str) -> bool {
    const DOMAINS: &[&str] = &[
        "com", "org", "net", "edu", "gov", "io", "dev", "app", "ai", "co", "me", "jp", "cn", "tw",
        "hk", "kr", "uk", "de", "fr", "eu", "us",
    ];
    let (host, page) = target.split_once('/').unwrap_or((target, ""));
    let name = host
        .rsplit_once(':')
        .filter(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(name, _)| name);
    let Some((site, domain)) = name.rsplit_once('.') else {
        return false;
    };
    let plain = |label: &str| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    // `logo.ai` and `notes.org` alone are files, and `a.com/x.rs:12` names a line in one.
    let line = page
        .rsplit_once(':')
        .is_some_and(|(_, line)| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()));
    site.split('.').all(plain)
        && DOMAINS.contains(&domain)
        && (target.len() > host.len()
            || site.starts_with("www.")
            || matches!(domain, "com" | "net"))
        && !line
}

fn is_internal_link_target(target: &str, angle_bracketed: bool) -> bool {
    let t = target.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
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
    while let Some((head, tail)) = path.rsplit_once(':') {
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            path = head;
        } else {
            break;
        }
    }
    if path.is_empty() {
        return false;
    }
    if path.contains('/') || path.contains('\\') {
        return true;
    }
    if let Some((stem, ext)) = path.rsplit_once('.') {
        !stem.is_empty()
            && (1..=12).contains(&ext.len())
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    } else {
        false
    }
}

/// Links only the app can open leave their words. A web page's gets the scheme a channel needs to
/// show its address.
fn unwrap_internal_links(text: Cow<'_, str>) -> Cow<'_, str> {
    if !text.contains("](") {
        return text;
    }
    let bytes = text.as_bytes();
    let mut replacements: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut fence = None;
    let mut open: Vec<usize> = Vec::new();
    let mut at = 0;
    let mut line_start = 0;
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
                    let run =
                        |from: usize| bytes[from..].iter().take_while(|b| **b == b'`').count();
                    let count = run(at);
                    at += count;
                    let end = text[at..].find("\n\n").map_or(text.len(), |end| at + end);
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
                b'[' => {
                    let is_image =
                        at > 0 && bytes[at - 1] == b'!' && (at < 2 || bytes[at - 2] != b'\\');
                    if !is_image {
                        open.push(at);
                    }
                }
                b']' => {
                    let start = open.pop().filter(|start| start + 1 < at);
                    if let Some(start) = start {
                        if let Some((target, consumed, angle)) =
                            parse_link_destination(&text[at + 1..])
                        {
                            let words = &text[start + 1..at];
                            let shown = if is_web_host(target) {
                                Some(format!("[{words}](https://{target})"))
                            } else {
                                is_internal_link_target(target, angle).then(|| words.to_owned())
                            };
                            if let Some(shown) = shown {
                                let whole = start..at + 1 + consumed;
                                at = whole.end;
                                replacements.push((whole, shown));
                                continue;
                            }
                        }
                    }
                }
                _ => {}
            }
            at += 1;
        }
        line_start = line_end;
    }
    if replacements.is_empty() {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (whole, shown) in replacements {
        out.push_str(&text[from..whole.start]);
        out.push_str(&shown);
        from = whole.end;
    }
    out.push_str(&text[from..]);
    Cow::Owned(out)
}

/// Keep fence ordinals, even for an unreadable block. A literal example inside a
/// longer code fence is never a card. The closing line break belongs to the prose.
fn card_blocks(text: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut blocks = Vec::new();
    let mut open = None;
    let mut card = None;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let end = pos + line.len();
        if let Some(fence) = open {
            if fence_closes(line, fence) {
                open = None;
                if let Some((start, body)) = card.take() {
                    blocks.push((
                        start..end - usize::from(line.ends_with('\n')),
                        &text[body..pos],
                    ));
                }
            }
        } else if let Some(fence) = fence_opens(line) {
            open = Some(fence);
            if spaced(line).0[fence.1..].split_whitespace().next() == Some(REPLY_CARD) {
                card = Some((pos, end));
            }
        }
        pos = end;
    }
    if let Some((start, body)) = card {
        blocks.push((start..text.len(), &text[body..]));
    }
    blocks
}

/// The overview and pinned snapshots identify the same card without using local edits.
pub fn card_name(root: &Value) -> String {
    fn first(node: &Value) -> Option<String> {
        let p = &node["p"];
        if let Some(label) = ["title", "label", "placeholder", "hero"]
            .iter()
            .find_map(|key| p[*key].as_str().map(str::trim).filter(|s| !s.is_empty()))
        {
            return Some(label.to_owned());
        }
        let children = list(&node["c"]);
        if !children.is_empty() {
            return children.iter().find_map(first);
        }
        // The Markdown fallback also contains field values and raw link targets.
        // A shortcut without a label can use the next readable part instead.
        let kind = node["t"].as_str().unwrap_or_default();
        if FIELDS.contains(&kind) || matches!(kind, "link" | "image") {
            return None;
        }
        markdown(node)
            .lines()
            .filter(|line| !line.starts_with("```") && !line.starts_with("~~~"))
            .map(|line| {
                // Strip only marks written by the projection, never a minus sign.
                ["- [x] ", "- [ ] ", "- ", "# "]
                    .iter()
                    .find_map(|mark| line.strip_prefix(mark))
                    .unwrap_or(line)
                    .trim()
            })
            .find(|line| !line.is_empty())
            .map(str::to_owned)
    }
    let title = first(root).unwrap_or_default();
    title
        .replace("**", "")
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect()
}

pub const RECENT_CARDS: usize = 5;

/// Latest first within one Bot message. The ordinal addresses the original
/// interactive card, even when adjacent forms have the same title.
pub fn card_titles(text: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    card_blocks(text)
        .into_iter()
        .enumerate()
        .rev()
        .filter_map(|(index, (_, source))| {
            let root = parse(source.strip_suffix('\n').unwrap_or(source))?;
            Some((index, card_name(&root)))
        })
}

/// `None` when the card could be neither read nor summarized.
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
            Some("mail" | "reply") => {
                named("mailbox") && named("address") && named("folder") && named("id")
            }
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
            let chosen = Value::String(words(value));
            if options.contains(&chosen) {
                chosen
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
            "slider" => false,
            _ => edit.is_boolean(),
        };
        // The track counts in single precision: its 0.3 is 0.30000001. Put a dragged value
        // back on its step, so the end stop holds and a result has no noise.
        let stop = edit.as_f64().filter(|_| kind == "slider").and_then(|n| {
            let min = p["min"].as_f64().unwrap_or(0.);
            let max = p["max"].as_f64().unwrap_or(100.);
            let step = p["step"].as_f64().unwrap_or(1.);
            (min - step / 2.0..=max + step / 2.0).contains(&n).then(|| {
                let n = (min + ((n - min) / step).round() * step).clamp(min, max);
                // Adding zero turns a negative zero into zero.
                json!((n * 1e4).round() / 1e4 + 0.0)
            })
        });
        let value = stop.unwrap_or_else(|| if valid { edit } else { &p["value"] }.clone());
        values.insert(key.into(), value);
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
    let number = |v: &Value| v.as_f64().or_else(|| typed(v.as_str()?));
    let n = number(fields.get(value["field"].as_str()?)?)?;
    // A number, or the name of another field. One it cannot read gives no result at all:
    // a total that silently leaves a term out is worse than a dash.
    let term = |key: &str, absent: f64| match value.get(key) {
        None | Some(Value::Null) => Some(absent),
        Some(v) => v.as_f64().or_else(|| number(fields.get(v.as_str()?)?)),
    };
    let n = n * term("mul", 1.)? + term("add", 0.)?;
    (n.abs() <= 1e12).then_some(n)
}

/// A number as people type one: 1,000 and full-width digits count; "1,5" does not.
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
    let grouped = whole
        .split(',')
        .skip(1)
        .all(|group| group.len() == 3 && group.bytes().all(|b| b.is_ascii_digit()));
    if !grouped || part.contains(',') {
        return None;
    }
    text.replace(',', "")
        .parse()
        .ok()
        .filter(|n: &f64| n.is_finite())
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
            if !history && !when.is_null() {
                // No `eq` asks whether a switch is on. "7" chosen in a filter is 7.
                let chosen = |v: &Value| match when.get("eq") {
                    None => v == true,
                    Some(eq) => v == eq || (!words(eq).is_empty() && words(v) == words(eq)),
                };
                if !when["field"]
                    .as_str()
                    .and_then(|key| fields.get(key))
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
            {"t":"button","p":{"action":"mail","mailbox":"m1","folder":"INBOX","id":"42"}},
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
            "**Server**\n# 42\n- CPU: 42\n- Memory: 8.5\n- 2022: 3\n- 2023: 5\n1 → **2**\n5\nDone: 0/100\n**Assumptions**\nRate 3%\n**More**\nTerm 30 years\n```diff\n- old\n+ new\n```"
        );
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
