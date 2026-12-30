//! One projection of a chat snapshot, shared by the virtual list and its accessibility text.
//!
//! Input is the server's chat `entries`. The controller may attach each current action as
//! `entry.action`, or append the full objects from `chat.actions`. Task snapshots can similarly
//! be attached as `entry.task`. These are snapshots, never replayable requests.
//!
//! Output rows contain `role`, `text`, `id`, and `task_id`, plus allowlisted metadata. Card rows
//! retain a redacted `action` with its original id/hash/status; only `pending` cards with a
//! nonempty hash can be decided. A question's `secret` is a boolean input-mode flag, never the
//! variable name or value. Render `action.request` before allowing an approval. Files contain
//! metadata only: construct an authenticated download from the file/bot ids in the controller.
//!
//! This is presentation filtering, not a replacement for server-side secret storage/redaction.
//! Ordinary dialogue is untrusted text and must still be rendered as sanitized Markdown.

use crate::model::JsonExt;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Mutex, OnceLock},
};

use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use genmubot_client_core::i18n::{t, t_server};
use serde_json::{Map, Value, json};

// The chat presentation rules (which entries are visible, execution details) are owned by
// this module.
mod replies;
mod results;
mod web_rules;

/// The plan is rendered as a single live diagram. Project both the text used by
/// copy/search and the Markdown parts, including an unfinished streamed fence.
pub(crate) fn hide_coordination_plan(message: &mut Value) {
    fn strip(row: &mut Value, mut in_plan: bool) -> bool {
        const OPEN: &str = "```genmubot-plan";
        let live = row["streaming"] == true;
        let Some(Value::String(text)) = row.get_mut("text") else {
            return in_plan;
        };
        let mut offset = 0;
        while let Some(start) = if in_plan {
            Some(0)
        } else {
            text[offset..].find(OPEN).map(|i| i + offset)
        } {
            let body = if in_plan { 0 } else { start + OPEN.len() };
            let Some(end) = text[body..].find("```") else {
                text.truncate(text[..start].trim_end().len());
                return true;
            };
            text.replace_range(start..body + end + 3, "");
            in_plan = false;
            offset = start;
        }
        if live
            && let Some(i) = text.rfind("```")
            && OPEN.starts_with(&text[i..])
        {
            text.truncate(i);
        }
        if offset != 0 {
            text.truncate(text.trim_end().len());
        }
        false
    }
    if message["role"] != "assistant" {
        return;
    }
    strip(message, false);
    if let Some(parts) = message.get_mut("parts").and_then(Value::as_array_mut) {
        let mut in_plan = false;
        for part in parts {
            in_plan = strip(part, in_plan);
        }
    }
}

pub use replies::{ReplyModels, entry_ids, has_entry, message_key, reply_bubbles};
/// What one chat entry says in the reply, if it is the Bot's words.
pub use web_rules::dialogue as entry_words;
pub use web_rules::{BUILT_IN, Step, queue_ahead, routine_reason, running_step};
/// Failure causes a note offers a fix for.
pub(crate) use web_rules::{CONTEXT_FULL, LIMIT_UNKNOWN, REQUEST_TOO_LARGE, SPEND_LIMIT};

const SILENT: &str = "[[nothing-to-report]]";

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn has_sensitive_suffix(norm: &[u8]) -> bool {
    norm.ends_with(b"password")
        || norm.ends_with(b"apikey")
        || norm.ends_with(b"accesstoken")
        || norm.ends_with(b"refreshtoken")
        || norm.ends_with(b"clientsecret")
}

fn sensitive(key: &str, include_codes: bool) -> bool {
    let mut buf = [0u8; 20];
    let mut len = 0usize;
    for b in key.bytes().filter(u8::is_ascii_alphanumeric) {
        if len < buf.len() {
            buf[len] = b.to_ascii_lowercase();
        }
        len += 1;
    }
    if len <= 18 {
        let norm = &buf[..len];
        // Drop code fields locally; a six-digit code is not a global ban on the same number.
        return (include_codes
            && matches!(
                norm,
                b"otp"
                    | b"totp"
                    | b"verificationcode"
                    | b"onetimecode"
                    | b"onetimepassword"
                    | b"logincode"
                    | b"devicecode"
            ))
            || matches!(
                norm,
                b"secret"
                    | b"secrets"
                    | b"password"
                    | b"passwd"
                    | b"passphrase"
                    | b"token"
                    | b"accesstoken"
                    | b"refreshtoken"
                    | b"idtoken"
                    | b"apikey"
                    | b"key"
                    | b"authorization"
                    | b"proxyauthorization"
                    | b"cookie"
                    | b"setcookie"
                    | b"credentials"
                    | b"credential"
                    | b"privatekey"
                    | b"clientsecret"
                    | b"env"
                    | b"environment"
                    | b"secretvalue"
            )
            || has_sensitive_suffix(norm);
    }
    let mut tail = [0u8; 12];
    let mut tail_len = 0usize;
    for b in key.bytes().rev().filter(u8::is_ascii_alphanumeric) {
        tail[11 - tail_len] = b.to_ascii_lowercase();
        tail_len += 1;
        if tail_len == 12 {
            break;
        }
    }
    has_sensitive_suffix(&tail[12 - tail_len..])
}

fn company_form_key(field: &Value) -> Option<&str> {
    let key = field["key"].as_str()?;
    if !field["label"].is_string() && !field["summary_label"].is_string() {
        return None;
    }
    (!key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
    .then_some(key)
}

fn company_forms(action: &Value) -> [Option<&Value>; 2] {
    let request = &action["request"];
    if action["connector"] != "company" || request["method"] != "POST" {
        return [None, None];
    }
    let person = string(request, "path")
        .strip_prefix("/company/people/")
        .is_some_and(|user| !user.is_empty() && !user.contains('/'));
    [
        action.get("company_fields"),
        person.then(|| &request["body"]["about"]["fields"]),
    ]
}

fn form_has_field(form: &Value, field: &Value) -> bool {
    [form, &form["header"], &form["line"]]
        .into_iter()
        .flat_map(|fields| fields.as_list().iter())
        .any(|item| std::ptr::eq(item, field))
}

fn gather_secrets(parent: &Value, secrets: &mut Vec<String>, forms: [Option<&Value>; 2]) {
    match parent {
        Value::Object(fields) => {
            for (key, value) in fields {
                // ask_user's secret is a variable *name*, not the owner's submitted value.
                let form_key = key == "key"
                    && company_form_key(parent).is_some()
                    && forms
                        .into_iter()
                        .flatten()
                        .any(|form| form_has_field(form, parent));
                if sensitive(key, false)
                    && !(key == "secret" && fields.contains_key("question"))
                    && !form_key
                    && let Some(text) = value.as_str().filter(|text| text.len() >= 4)
                {
                    secrets.push(text.to_owned());
                }
                gather_secrets(value, secrets, forms);
            }
        }
        Value::Array(items) => items
            .iter()
            .for_each(|item| gather_secrets(item, secrets, forms)),
        _ => {}
    }
}

fn known_secrets<'a>(values: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    let mut secrets = Vec::new();
    for value in values {
        let forms = action_snapshot(value).map_or([None, None], company_forms);
        gather_secrets(value, &mut secrets, forms);
    }
    secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
    secrets.dedup();
    secrets
}

fn find_ascii_ignore_case(haystack: &str, needle_lower: &[u8]) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let n = needle_lower.len();
    if n == 0 {
        return Some(0);
    }
    if bytes.len() < n {
        return None;
    }
    let (first, first_upper, last) = (
        needle_lower[0],
        needle_lower[0].to_ascii_uppercase(),
        needle_lower[n - 1],
    );
    (0..=bytes.len() - n).find(|&i| {
        (bytes[i] == first || bytes[i] == first_upper)
            && bytes[i + n - 1].eq_ignore_ascii_case(&last)
            && bytes[i..i + n].eq_ignore_ascii_case(needle_lower)
    })
}

pub(crate) fn redact_text(text: &str, secrets: &[String]) -> String {
    let mut text = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() && text.contains(secret.as_str()) {
            text = text.replace(secret, "[redacted]");
        }
    }
    // Errors sometimes quote a transport header or URL. Preserve the useful explanation,
    // while refusing these explicit credential-bearing forms even without a separate field.
    if text.len() < 6 {
        return text;
    }
    if text.as_bytes().iter().any(u8::is_ascii_digit) {
        static CODE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r#"(?i)(\b(?:verification[ _-]?code|login[ _-]?code|one[ _-]?time[ _-]?(?:code|password)|[t]?otp)\b|验证码|驗證碼|認証コード|確認コード|인증번호)([ \t]*(?:is\b|为|為|是|は)?[ \t]*[:：=]?[ \t]*["']?)(?:[0-9]{3}[ -][0-9]{3}|[0-9]{4,8})(?-u:\b)"#,
            )
            .unwrap()
        });
        if let std::borrow::Cow::Owned(clean) = CODE.replace_all(&text, "$1$2[redacted]") {
            text = clean;
        }
    }
    let (has_space, has_eq, has_colon) = (
        text.as_bytes().contains(&b' '),
        text.as_bytes().contains(&b'='),
        text.as_bytes().contains(&b':'),
    );
    if !has_space && !has_eq && !has_colon {
        return text;
    }
    for (prefix, needed) in [
        ("bearer ", has_space),
        ("api_key=", has_eq),
        ("api-key=", has_eq),
        ("api_key:", has_colon),
        ("token=", has_eq),
        ("password=", has_eq),
        ("secret=", has_eq),
    ] {
        if !needed {
            continue;
        }
        let mut from = 0;
        while let Some(found) = find_ascii_ignore_case(&text[from..], prefix.as_bytes()) {
            let start = from + found + prefix.len();
            let value_start = start + text[start..].len() - text[start..].trim_start().len();
            if text[value_start..].starts_with("[redacted]") {
                from = value_start + "[redacted]".len();
            } else {
                let end = text[value_start..]
                    .char_indices()
                    .find(|(_, ch)| {
                        ch.is_whitespace() || matches!(ch, '&' | ',' | '\'' | '"' | '}' | ']')
                    })
                    .map(|(at, _)| value_start + at)
                    .unwrap_or(text.len());
                if end > value_start && !text[value_start..end].starts_with("[redacted]") {
                    text.replace_range(value_start..end, "[redacted]");
                    from = value_start + "[redacted]".len();
                } else {
                    from = end.max(start);
                }
            }
            if from >= text.len() {
                break;
            }
        }
    }
    text
}

fn redact_step_titles(steps: &mut [Step], secrets: &[String]) {
    for (text, _, _, _) in steps {
        *text = redact_text(text, secrets);
    }
}

/// Project the running checklist from the chat and its action snapshots.
pub fn plan(entries: &[Value], task: &str, actions: &[Value]) -> Vec<Step> {
    let mut steps = web_rules::plan(entries, task);
    if !steps.is_empty() {
        redact_step_titles(&mut steps, &known_secrets(entries.iter().chain(actions)));
    }
    steps
}

fn safe_value(value: &Value, secrets: &[String], depth: usize) -> Value {
    if depth > 32 {
        return Value::Null;
    }
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| !sensitive(key, true))
                .map(|(key, value)| (key.clone(), safe_value(value, secrets, depth + 1)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|value| safe_value(value, secrets, depth + 1))
                .collect(),
        ),
        Value::String(text) => Value::String(redact_text(text, secrets)),
        _ => value.clone(),
    }
}

/// A redacted copy for an approval card; execute only the original request.
pub fn redacted_approval_display(request: &Value) -> Value {
    safe_value(request, &known_secrets([request]), 0)
}

fn copy_fields(from: &Value, keys: &[&str], secrets: &[String]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|key| {
            from.get(*key)
                .map(|value| ((*key).to_string(), safe_value(value, secrets, 0)))
        })
        .collect()
}

fn copy_timestamps(target: &mut Value, source: &Value, secrets: &[String]) {
    for (key, value) in copy_fields(source, &["created_at", "timestamp"], secrets) {
        target[key] = value;
    }
}

fn safe_file(file: &Value, secrets: &[String]) -> Option<Value> {
    if string(file, "id").is_empty() || string(file, "filename").is_empty() {
        return None;
    }
    let mut display = copy_fields(
        file,
        &[
            "id",
            "bot_id",
            "filename",
            "size_bytes",
            "sha256",
            "status",
            "created_at",
            "from",
        ],
        secrets,
    );
    if file["mail"].is_object() {
        display.insert(
            "mail".into(),
            Value::Object(copy_fields(
                &file["mail"],
                &["subject", "from", "date"],
                secrets,
            )),
        );
    }
    Some(Value::Object(display))
}

pub(crate) fn valid_receipt_skill(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains("..")
        && !name
            .chars()
            .any(|c| matches!(c, '/' | '\\' | '\0') || c.is_control())
}

pub(super) fn safe_memory_receipt(raw: &Value, secrets: &[String]) -> Option<Value> {
    if !raw.is_object() {
        return None;
    }
    let (memory_updated, shared_updated) =
        (raw["memory_updated"] == true, raw["shared_updated"] == true);
    let mut skills = Vec::new();
    for trimmed in raw
        .list("skills")
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
    {
        if valid_receipt_skill(trimmed) {
            let clean = redact_text(trimmed, secrets);
            if valid_receipt_skill(&clean) && !skills.contains(&clean) {
                skills.push(clean);
            }
        }
    }
    if !memory_updated && !shared_updated && skills.is_empty() {
        return None;
    }
    Some(json!({
        "memory_updated": memory_updated,
        "shared_updated": shared_updated,
        "skills": skills,
    }))
}

pub(super) fn merge_memory_receipt(into: &mut Option<Value>, incoming: Value) {
    let Some(existing) = into.as_mut() else {
        *into = Some(incoming);
        return;
    };
    for flag in ["memory_updated", "shared_updated"] {
        if incoming[flag] == true {
            existing[flag] = json!(true);
        }
    }
    let mut skills: Vec<String> = existing
        .list("skills")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    for skill in incoming.list("skills").iter().filter_map(Value::as_str) {
        if valid_receipt_skill(skill) && !skills.iter().any(|s| s == skill) {
            skills.push(skill.to_owned());
        }
    }
    existing["skills"] = json!(skills);
}

fn entry_memory_receipt(entry: &Value, secrets: &[String]) -> Option<Value> {
    let mut out = None;
    let data = &entry["event"]["data"];
    for raw in [
        entry.get("memory_receipt"),
        data.get("memory_receipt"),
        (entry["event"]["kind"] == "memory_receipt").then_some(data),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(clean) = safe_memory_receipt(raw, secrets) {
            merge_memory_receipt(&mut out, clean);
        }
    }
    out
}

fn validate_action_candidate(candidate: &Value) -> Option<&Value> {
    (!string(candidate, "id").is_empty()
        && (candidate["approval_notice"].is_string()
            || (candidate["request"].is_object() && candidate.get("payload_hash").is_some())))
    .then_some(candidate)
}

fn action_snapshot(entry: &Value) -> Option<&Value> {
    let candidate = entry
        .get("action")
        .filter(|action| action.is_object())
        .unwrap_or(entry);
    validate_action_candidate(candidate)
}

/// Standing app grants are meaningful only for a current, non-delegated Computer Use card.
fn can_keep_computer_grant(action: &Value) -> bool {
    let request = &action["request"];
    action["connector"] == "computer"
        && action["status"] == "pending"
        && request["method"] == "USE"
        && request["body"]["task_only"] == false
        && ["computer", "app", "name"]
            .iter()
            .all(|key| !string(&request["body"], key).is_empty())
}

/// Always allow is on offer for a pending card of the bot's own: an app to operate, or one MCP
/// tool the server marked as the bot's own run.
pub fn can_keep_grant(action: &Value) -> bool {
    action["can_keep_grant"] != false
        && (can_keep_computer_grant(action)
            || (action["status"] == "pending"
                && action["request"]["method"] == "TOOL"
                && action["standing"] == true))
}

fn gmail_html(page: &str) -> Option<String> {
    let mut document = dom_query::Document::from(page);
    if !document.errors.borrow().is_empty() {
        // Mail bodies commonly omit a document declaration. Other parse errors stay blocked.
        document = dom_query::Document::from(format!("<!doctype html>{page}"));
        if !document.errors.borrow().is_empty() {
            return None;
        }
    }
    // These can carry content that a text-only card cannot faithfully describe. CSS may
    // supply images or generated words too; the owner needs a simpler letter before approving.
    if !document.select("img,picture,svg,math,video,audio,object,embed,iframe,frame,canvas,form,input,button,select,textarea,area,meter,progress,style,link,base,script,template,noscript,[style],[background],[http-equiv]").is_empty() {
        return None;
    }
    document.select("head").remove();
    for link in document.select("a[href]").iter() {
        let destination = link.attr("href")?;
        // Relative links depend on a context absent from this text preview.
        url::Url::parse(&destination).ok()?;
        link.set_text(&format!("{}（{destination}）", link.text()));
    }
    Some(document.formatted_text().trim().to_owned())
}

/// A Gmail letter read out of its source for the approval card. Every text is redacted after
/// MIME decoding, so an encoded subject or a base64 body hides nothing from the filter. `body`
/// is null when the card could not say faithfully what the letter says.
fn gmail_letter(source: &[u8], secrets: &[String]) -> Value {
    let letter = mail_parser::MessageParser::default().parse(source);
    let letter = letter.as_ref();
    let clean = |text: &str| redact_text(text, secrets);
    let people = |list: Option<&mail_parser::Address>| {
        clean(
            &list
                .into_iter()
                .flat_map(|list| list.iter())
                .filter_map(|one| one.address())
                .collect::<Vec<_>>()
                .join(", "),
        )
    };
    let body = letter.and_then(|letter| {
        if letter.parts.iter().any(|part| part.is_encoding_problem) {
            return None;
        }
        let laid_out = letter
            .html_bodies()
            .filter_map(|part| match &part.body {
                mail_parser::PartType::Html(page) => Some(gmail_html(page)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?
            .join("\n");
        let plain = (0..letter.text_body_count())
            .filter_map(|at| letter.body_text(at))
            .collect::<Vec<_>>()
            .join("\n");
        Some(json!({"laid_out": clean(&laid_out), "plain": clean(&plain)}))
    });
    let files: Vec<String> = letter
        .into_iter()
        .flat_map(|letter| letter.attachments())
        .map(|file| {
            use mail_parser::MimeHeaders;
            clean(file.attachment_name().unwrap_or_default())
        })
        .collect();
    json!({
        "subject": clean(letter.and_then(|m| m.subject()).unwrap_or_default()),
        "to": people(letter.and_then(|m| m.to())),
        "cc": people(letter.and_then(|m| m.cc())),
        "bcc": people(letter.and_then(|m| m.bcc())),
        "from": people(letter.and_then(|m| m.from())),
        "reply_to": people(letter.and_then(|m| m.reply_to())),
        "body": body,
        "files": files,
    })
}

#[derive(PartialEq, Eq)]
struct GmailPreviewKey {
    action_id: String,
    payload_hash: String,
    digest: [u8; 32],
}

#[derive(Default)]
struct GmailPreviewCache {
    entries: VecDeque<(GmailPreviewKey, Option<Value>)>,
}

impl GmailPreviewCache {
    const MAX_ENTRIES: usize = 32;

    fn get(&mut self, key: &GmailPreviewKey) -> Option<Option<Value>> {
        let index = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(index)?;
        let preview = entry.1.clone();
        self.entries.push_back(entry);
        Some(preview)
    }

    fn insert(&mut self, key: GmailPreviewKey, preview: Option<Value>) {
        if let Some(index) = self.entries.iter().position(|(k, _)| *k == key) {
            self.entries.remove(index);
        }
        while self.entries.len() >= Self::MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((key, preview));
    }
}

fn gmail_preview_cache() -> &'static Mutex<GmailPreviewCache> {
    static CACHE: OnceLock<Mutex<GmailPreviewCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(GmailPreviewCache::default()))
}

pub(crate) fn clear_gmail_preview_cache() {
    if let Ok(mut cache) = gmail_preview_cache().lock() {
        cache.entries.clear();
    }
}

#[cfg(test)]
thread_local! {
    // Only count parses initiated by this test, even during parallel UI runs.
    static GMAIL_PREVIEW_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn gmail_preview_digest(raw: &str, secrets: &[String]) -> [u8; 32] {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(&(raw.len() as u64).to_le_bytes());
    ctx.update(raw.as_bytes());
    ctx.update(&(secrets.len() as u64).to_le_bytes());
    for secret in secrets {
        ctx.update(&(secret.len() as u64).to_le_bytes());
        ctx.update(secret.as_bytes());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

fn gmail_preview_cached(action: &Value, request: &Value, secrets: &[String]) -> Option<Value> {
    // The connector input travels through the MCP 2 MiB line limit. Decode only the stored
    // request; the letter is read and redacted before any of it reaches the UI.
    let raw = request["body"]["raw"]
        .as_str()
        .filter(|raw| !raw.is_empty() && raw.len() <= 2 * 1024 * 1024)?;
    let key = GmailPreviewKey {
        action_id: string(action, "id").to_owned(),
        payload_hash: string(action, "payload_hash").to_owned(),
        digest: gmail_preview_digest(raw, secrets),
    };
    if let Ok(mut cache) = gmail_preview_cache().lock()
        && let Some(hit) = cache.get(&key)
    {
        return hit;
    }
    #[cfg(test)]
    GMAIL_PREVIEW_PARSES.set(GMAIL_PREVIEW_PARSES.get() + 1);
    let preview = URL_SAFE_NO_PAD
        .decode(raw)
        .or_else(|_| URL_SAFE.decode(raw))
        .ok()
        .map(|bytes| gmail_letter(&bytes, secrets));
    if let Ok(mut cache) = gmail_preview_cache().lock() {
        cache.insert(key, preview.clone());
    }
    preview
}

fn company_form(form: &Value, secrets: &[String]) -> Option<Value> {
    let project = |fields: &Value| {
        Some(Value::Array(
            fields
                .as_array()?
                .iter()
                .filter_map(|field| {
                    // Form keys name business fields. Ordinary request keys remain redacted.
                    let key = company_form_key(field)?;
                    let mut row = Map::new();
                    row.insert("key".into(), json!(key));
                    for name in ["label", "summary_label"] {
                        if let Some(label) = field[name].as_str() {
                            row.insert(name.into(), json!(redact_text(label, secrets)));
                        }
                    }
                    Some(Value::Object(row))
                })
                .collect(),
        ))
    };
    if form.is_object() {
        Some(Value::Object(
            ["header", "line"]
                .into_iter()
                .filter_map(|key| Some((key.to_owned(), project(&form[key])?)))
                .collect(),
        ))
    } else {
        project(form)
    }
}

fn safe_action(action: &Value, secrets: &[String]) -> Value {
    if action["approval_notice"].is_string() {
        let mut notice = copy_fields(
            action,
            &["id", "task_id", "bot_id", "status", "approval_notice"],
            secrets,
        );
        // The requester sees just an outcome. A redacted path must not open
        // a different document, even if it still looks like a valid URL.
        if action["status"] == "executed"
            && let Some(link) = action["receipt_link"].as_str()
            && redact_text(link, secrets) == link
        {
            notice.insert("receipt_link".into(), json!(link));
        }
        return Value::Object(notice);
    }
    let mut shown = copy_fields(
        action,
        &[
            "bot_id",
            "task_id",
            "connector",
            "status",
            "created_at",
            "expires_at",
            "source",
            "requester",
            "initiator",
            "admin_only",
            "connector_name",
            "connector_account",
            "standing",
            "can_decide",
            "can_keep_grant",
            "why",
            "attached_files",
        ],
        secrets,
    );
    // These opaque identifiers authorize a decision against the *stored* payload. Never
    // regenerate the hash from our redacted preview or send the preview as an operation.
    shown.insert("id".into(), action["id"].clone());
    shown.insert("payload_hash".into(), action["payload_hash"].clone());
    let request = &action["request"];
    let mut details = copy_fields(
        request,
        &["connector", "method", "path", "query", "body"],
        secrets,
    );
    let [form, person] = company_forms(action);
    if let Some(form) = form.and_then(|form| company_form(form, secrets)) {
        shown.insert("company_fields".into(), form);
    }
    if let Some(form) = person.and_then(|form| company_form(form, secrets))
        && let Some(about) = details
            .get_mut("body")
            .and_then(|body| body.get_mut("about"))
            .and_then(Value::as_object_mut)
    {
        about.insert("fields".into(), form);
    }
    if action["connector"] == "gmail"
        && (request["body"].get("raw").is_some()
            || (request["method"] == "POST" && string(request, "path").ends_with("/messages/send")))
    {
        if let Some(body) = details.get_mut("body").and_then(Value::as_object_mut) {
            body.remove("raw");
        }
        shown.insert(
            "gmail_preview".into(),
            json!(gmail_preview_cached(action, request, secrets)),
        );
    }
    if action["connector"] == "question" {
        let questions: Vec<_> = request["body"]
            .list("questions")
            .iter()
            .map(|question| {
                let mut q = copy_fields(
                    question,
                    &[
                        "question",
                        "options",
                        "multiple",
                        "command",
                        "cwd",
                        "connector",
                    ],
                    secrets,
                );
                let secret = question.str_nonempty("secret").is_some();
                let fields = question.get("secret_fields");
                q.insert("secret".into(), json!(secret || fields.is_some()));
                if let Some(fields) = fields {
                    // Never turn a malformed form into a plain answer or a single key.
                    let mut names: Vec<String> =
                        serde::Deserialize::deserialize(fields).unwrap_or_default();
                    if !secret || !crate::vault_templates::valid_field_names(&names) {
                        names.clear();
                    }
                    q.insert("secret_fields".into(), json!(names));
                }
                Value::Object(q)
            })
            .collect();
        details.insert("body".into(), json!({"questions": questions}));
    }
    // The server takes keys and home folders out of a report before storing it, and the card
    // promises all that goes: hiding a word here would send it unseen.
    if action["connector"] == "report" {
        details.insert("body".into(), request["body"].clone());
    }
    shown.insert("request".into(), Value::Object(details));
    // Results can include complete remote responses/keys. A small owner-facing error is
    // sufficient here; successful payloads stay in the controlled tool record.
    if matches!(string(action, "status"), "failed" | "unknown")
        && let Some(error) = action["result"]["error"].as_str()
    {
        shown.insert("error".into(), json!(redact_text(error, secrets)));
    }
    Value::Object(shown)
}

/// The Bot list's approval cards: each stored action as a chat would show it, with `home`, the
/// Bot whose row it sits under.
pub fn waiting(actions: &Value) -> Vec<Value> {
    waiting_rows(actions, false)
}

/// Only personal workbenches return questions. Their answer controls stay in the conversation.
pub fn waiting_questions(actions: &Value) -> Vec<Value> {
    waiting_rows(actions, true)
}

fn waiting_rows(actions: &Value, questions: bool) -> Vec<Value> {
    let actions = actions.as_array().map(Vec::as_slice).unwrap_or_default();
    let secrets = known_secrets(actions);
    actions
        .iter()
        .filter(|action| {
            action_snapshot(action).is_some()
                && action["request"].is_object()
                && (action["connector"] == "question") == questions
                // A read-only approval still explains the policy in its conversation.
                // Only the sidebar filters who has an action to take.
                && (!questions || action["status"].as_str().is_none_or(|st| st == "pending"))
        })
        .map(|action| {
            let mut shown = safe_action(action, &secrets);
            shown["home"] = json!(string(action, "home"));
            if let Some(thread) = action.str_nonempty("thread") {
                shown["thread"] = json!(thread);
            }
            shown
        })
        .collect()
}

fn base_row(entry: &Value, role: &str, text: &str, secrets: &[String]) -> Value {
    let mut row = copy_fields(
        entry,
        &[
            "id",
            "task_id",
            "created_at",
            "timestamp",
            "origin",
            "routine_id",
            "from",
            "continuation",
            "continuation_reason",
            "follow_up_to",
        ],
        secrets,
    );
    row.entry("id").or_insert(Value::Null);
    row.entry("task_id").or_insert(json!(""));
    row.insert("role".into(), json!(role));
    row.insert("text".into(), json!(redact_text(text, secrets)));
    Value::Object(row)
}

/// The other Bot of a job between Bots, and which job.
fn peer(bot: &Value, secrets: &[String]) -> Value {
    Value::Object(copy_fields(bot, &["bot", "name", "job"], secrets))
}

fn card(entry: &Value, action: &Value, secrets: &[String]) -> Value {
    let action = safe_action(action, secrets);
    let question = action["connector"] == "question";
    let text = if question {
        action["request"]["body"]
            .list("questions")
            .iter()
            .filter_map(|question| question["question"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        format!(
            "{} {} {}",
            string(&action, "connector"),
            string(&action["request"], "method"),
            string(&action["request"], "path")
        )
        .trim()
        .to_string()
    };
    let mut row = base_row(
        entry,
        if question { "question" } else { "approval" },
        &text,
        secrets,
    );
    row["action"] = action;
    row
}

/// A run's changed files as the chat keeps them.
fn changed_files(files: &Value, secrets: &[String]) -> Value {
    const FIELDS: &[&str] = &[
        "path", "added", "removed", "diff", "binary", "before", "after", "change",
    ];
    files
        .as_list()
        .iter()
        .map(|file| Value::Object(copy_fields(file, FIELDS, secrets)))
        .collect()
}

fn apply_file_reverts(row: &mut Value, task_records: &[&Value], secrets: &[String]) {
    let (mut reverted_files, mut last_skipped) = (Vec::<String>::new(), Value::Null);
    let (mut saw_revert, mut last_was_reapply) = (false, false);
    let push_unique = |dest: &mut Vec<String>, list: &[Value]| {
        for path in list.iter().filter_map(Value::as_str) {
            let clean = redact_text(path, secrets);
            if !dest.iter().any(|existing| existing == &clean) {
                dest.push(clean);
            }
        }
    };
    for record in task_records {
        match record["event"]["kind"].as_str() {
            Some("files_reverted") => {
                let data = &record["event"]["data"];
                if let Some(authoritative) = data["reverted_files"].as_array() {
                    reverted_files.clear();
                    push_unique(&mut reverted_files, authoritative);
                    last_was_reapply = data.get("reapplied").is_some();
                    saw_revert = !last_was_reapply || !reverted_files.is_empty();
                } else {
                    saw_revert = true;
                    last_was_reapply = false;
                    push_unique(&mut reverted_files, data.list("reverted"));
                }
                last_skipped = safe_value(&data["skipped"], secrets, 0);
            }
            Some("files_reapplied") => {
                last_was_reapply = true;
                let data = &record["event"]["data"];
                let applied: Vec<String> = data["reapplied"]
                    .as_array()
                    .or_else(|| data["files"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|path| redact_text(path, secrets))
                    .collect();
                if applied.is_empty() {
                    reverted_files.clear();
                } else {
                    reverted_files.retain(|path| !applied.iter().any(|a| a == path));
                }
                last_skipped = Value::Null;
            }
            _ => {}
        }
    }
    if !reverted_files.is_empty() || (saw_revert && !last_was_reapply) {
        let mut map = Map::new();
        map.insert("reverted".into(), json!(reverted_files));
        if !last_skipped.is_null() {
            map.insert("skipped".into(), last_skipped);
        }
        row["reverted"] = Value::Object(map);
        if !reverted_files.is_empty() {
            row["reverted_files"] = json!(reverted_files);
        }
    }
}

fn runner_notice_row(entry: &Value, secrets: &[String]) -> Option<Value> {
    let notice = &entry["event"]["data"];
    let reason = notice["reason"].as_str()?;
    let text = match reason {
        "cursor_plugin_unavailable" => t(
            "本轮可继续聊天。当前 Grok Build CLI 未提供安全输入支持，请更新 Grok Build CLI 后重试。",
            &[],
        ),
        "antigravity_config_unavailable" => t(
            "本轮可继续聊天。Antigravity 工作区配置无法接入 Genmubot 工具，安全输入不可用。",
            &[],
        ),
        "windows_tools_unavailable" => t(
            "本轮可继续聊天。Windows 版的这个 CLI 暂时接不上 Genmubot 工具，安全输入不可用。",
            &[],
        ),
        "ssh_deployment_setup" => t("请管理员在团队保险箱配置 SSH / SFTP 连接。", &[]),
        "execution_permission" => {
            let message = t_server(
                notice["message"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())?,
            );
            let label = match notice["tool"].as_str() {
                Some("connector") => t("Genmubot 连接器", &[]),
                Some("command") => t("终端", &[]),
                Some(
                    tool @ ("Bash" | "PowerShell" | "Read" | "Write" | "Edit" | "Grep" | "Glob"
                    | "WebSearch" | "WebFetch" | "Agent" | "Task"),
                ) => tool.to_owned(),
                _ => String::new(),
            };
            if label.is_empty() {
                message
            } else {
                format!("{label}\u{2003}{message}")
            }
        }
        _ => return None,
    };
    let mut row = base_row(entry, "system", &text, secrets);
    row["notice"] = json!(true);
    if matches!(reason, "ssh_deployment_setup" | "execution_permission") {
        row[reason] = true.into();
    }
    Some(row)
}

fn task_dialogue_summary(rows: &[(Value, replies::RunModel<'_>)], task_id: &Value) -> String {
    rows.iter()
        .filter(|(row, _)| row["task_id"] == *task_id)
        .filter_map(|(row, _)| web_rules::dialogue(row))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn project_user_message(entry: &Value, secrets: &[String]) -> Value {
    let role = match string(entry, "origin") {
        "" | "user" | "room" => "user",
        "routine" | "system" | "delegate" | "review" | "report" | "pulls" => "system",
        _ => "assistant",
    };
    let content = entry["display_content"]
        .as_str()
        .unwrap_or_else(|| string(entry, "content"));
    let mut row = base_row(entry, role, content, secrets);
    if entry["reply"].is_object() {
        let reply = &entry["reply"];
        let mut visible = copy_fields(reply, &["entry", "from", "name", "text"], secrets);
        if reply["card"].is_object()
            && let Ok(mut card) = serde_json::from_value::<crate::composition::WidgetCard>(
                safe_value(&reply["card"], secrets, 0),
            )
        {
            // A redacted URL must never turn into a different click target.
            let quote = visible.get("text").and_then(Value::as_str).unwrap_or("");
            if reply["card"]["target"] != card.target || !card.matches_row(quote) {
                card.target.clear();
            }
            if reply["from"] == "island" && card.valid_for(quote) {
                visible.insert("card".into(), json!(card));
            }
        }
        row["reply"] = Value::Object(visible);
    }
    if entry["mentions"].is_object() {
        let source = &entry["mentions"];
        let mut mentions = Map::new();
        if source["model"].is_object() {
            mentions.insert(
                "model".into(),
                Value::Object(copy_fields(
                    &source["model"],
                    &["provider", "vendor", "model"],
                    secrets,
                )),
            );
        }
        if let Some(plugins) = source["plugins"].as_array() {
            mentions.insert(
                "plugins".into(),
                json!(
                    plugins
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|text| redact_text(text, secrets))
                        .collect::<Vec<_>>()
                ),
            );
        }
        if let Some(widgets) = source["widgets"].as_array() {
            mentions.insert(
                "widgets".into(),
                json!(
                    widgets
                        .iter()
                        .map(|w| Value::Object(copy_fields(w, &["id", "name"], secrets)))
                        .collect::<Vec<_>>()
                ),
            );
        }
        row["mentions"] = Value::Object(mentions);
    }
    if entry["widgets_removed"] == true {
        row["widgets_removed"] = json!(true);
    }
    // Who wrote it in a department's shared workbench.
    if entry["author"].is_object() {
        row["author"] = Value::Object(copy_fields(&entry["author"], &["user", "name"], secrets));
    }
    let files: Vec<_> = entry
        .list("attachments")
        .iter()
        .filter_map(|file| safe_file(file, secrets))
        .collect();
    if !files.is_empty() {
        row["attachments"] = json!(files);
    }
    row
}

/// Project the recorded execution, lifecycle and named delegation stages for this turn.
fn work_activity(records: &[&Value], task: Option<&Value>, secrets: &[String]) -> Value {
    let (mut started, mut ended, mut waiting_since, mut latest_report) = (None, None, None, None);
    let (mut pending, mut waited_ms, mut terminal) = (HashSet::new(), 0_i64, false);
    let (mut execution, mut bots) = (None, Vec::<(&str, &str, &str)>::new());
    for entry in records {
        let event = &entry["event"];
        let data = &event["data"];
        match event["kind"].as_str() {
            Some("running") if started.is_none() => started = web_rules::event_time(entry),
            Some("connector_action") if !terminal && data["waits_for_approval"] == true => {
                if let (Some(id), Some(start), Some(at)) = (
                    data["action_id"].as_str(),
                    started,
                    web_rules::event_time(entry),
                ) && pending.insert(id)
                    && pending.len() == 1
                {
                    waiting_since = Some(at.max(start));
                }
            }
            Some("connector_action_started" | "connector_action_finished") if !terminal => {
                if data["action_id"]
                    .as_str()
                    .is_some_and(|id| pending.remove(id))
                    && pending.is_empty()
                    && let (Some(from), Some(to)) =
                        (waiting_since.take(), web_rules::event_time(entry))
                {
                    waited_ms += (to - from).num_milliseconds().max(0);
                }
            }
            Some("execution")
                if matches!(
                    data["node"]["kind"].as_str(),
                    Some("sandbox" | "desktop" | "local")
                ) =>
            {
                let mut fields = copy_fields(
                    data,
                    &["access", "workspace_read_only", "network", "sudo"],
                    secrets,
                );
                fields.insert(
                    "node".into(),
                    Value::Object(copy_fields(&data["node"], &["kind", "name"], secrets)),
                );
                execution = Some(Value::Object(fields));
            }
            Some("fallback") => execution = None,
            Some("completed" | "failed" | "stopped" | "interrupted") => {
                terminal = true;
                ended = web_rules::event_time(entry).or(ended);
                if let (Some(from), Some(to)) = (waiting_since.take(), ended) {
                    waited_ms += (to - from).num_milliseconds().max(0);
                }
            }
            Some("delegated") => {
                if let (Some(id), Some(name)) = (data["task_id"].as_str(), data["name"].as_str())
                    && !id.is_empty()
                    && !name.trim().is_empty()
                    && !bots.iter().any(|(child, _, _)| *child == id)
                {
                    bots.push((id, name, "delegated"));
                }
            }
            Some("delegation_result") => {
                if let Some(child) = bots.iter_mut().find(|(id, _, _)| data["task_id"] == *id)
                    && let Some(
                        status @ ("completed" | "failed" | "stopped" | "interrupted" | "waiting"),
                    ) = data["status"].as_str()
                {
                    child.2 = status;
                    latest_report = web_rules::event_time(entry).max(latest_report);
                }
            }
            _ => {}
        }
    }
    let active_bots = task
        .and_then(|task| task["active_descendants"].as_u64())
        .unwrap_or_default();
    // A delta may retain a parent snapshot while a report task finishes. Once every
    // named child has reported, its stages give us a better bound than that count.
    let finished =
        terminal && (active_bots == 0 || bots.iter().all(|(_, _, status)| *status != "delegated"));
    let elapsed = started.zip(ended).and_then(|(start, end)| {
        if !finished {
            return None;
        }
        let end = latest_report.map_or(end, |report| end.max(report));
        (end >= start).then(|| {
            let total = (end - start).num_milliseconds();
            waited_ms = waited_ms.min(total);
            ((total - waited_ms) / 1000) as u64
        })
    });
    if started.is_none() && bots.is_empty() && execution.is_none() {
        return Value::Null;
    }
    let mut activity = json!({
        "started_ms": started.map(|time| time.timestamp_millis()),
        "elapsed_secs": elapsed,
        "finished": finished,
        "bots": bots.into_iter().map(|(_, name, status)|
            json!({"name": redact_text(name, secrets), "status": status})
        ).collect::<Vec<_>>()
    });
    if waited_ms > 0 {
        activity["waited_ms"] = json!(waited_ms);
    }
    if let Some(waiting) = waiting_since {
        activity["waiting_since_ms"] = json!(waiting.timestamp_millis());
    }
    if let Some(execution) = execution {
        activity["execution"] = execution;
    }
    activity
}

fn ending_note_row(
    task: &str,
    ending: web_rules::Ending,
    retryable: bool,
    anchor: Option<&Value>,
    secrets: &[String],
) -> Value {
    let failed = !ending.reasons.is_empty() || ending.interrupted;
    let mut lines = Vec::new();
    if let Some(fb) = ending.fallback {
        let from_label = if fb.from_vendor.is_empty() {
            &fb.from
        } else {
            &fb.from_vendor
        };
        let to_label = if fb.to_vendor.is_empty() {
            &fb.to
        } else {
            &fb.to_vendor
        };
        lines.push(if fb.reason == "upstream_error" {
            t(
                "{0} 上游临时故障，已自动切换至 {1} 继续完成",
                &[from_label, to_label],
            )
        } else if fb.from_vendor.is_empty() {
            t("{0} 的额度用完了，换成 {1} 接着做", &[&fb.from, to_label])
        } else if !fb.to_vendor.is_empty() {
            t(
                "{0} 的 Key 被限流或余额不足，换成 {1} 接着做",
                &[&fb.from_vendor, &fb.to_vendor],
            )
        } else {
            t(
                "{0} 的 Key 被限流或余额不足，换成 {1}（用它自己的登录）接着做",
                &[&fb.from_vendor, &fb.to],
            )
        });
    }
    if ending.interrupted {
        lines.push(t("这次没做完：Genmubot 中途重启了", &[]));
    }
    if ending.stopped {
        lines.push(t("已停止", &[]));
    }
    if ending.cut {
        lines.push(t("回答写到长度上限被截断了，可以让 Bot 接着写", &[]));
    }
    if !ending.reasons.is_empty() {
        let reasons = ending
            .reasons
            .iter()
            .filter(|reason| !reason.is_empty())
            .map(|reason| redact_text(reason, secrets))
            .collect::<Vec<_>>()
            .join(&t("；", &[]));
        lines.push(if reasons.is_empty() {
            t("执行没有完成", &[])
        } else {
            t("执行没有完成{0}", &[&format!("{}{reasons}", t("：", &[]))])
        });
    }
    let mut note = json!({
        "id": format!("ending:{task}"), "task_id": task, "role": "assistant",
        "text": lines.join("\n"), "failed": failed, "notice": true, "retryable": retryable,
    });
    if let Some(code) = ending.failure_code {
        note["failure_code"] = json!(code);
    }
    if ending.capped {
        note["continue"] = json!(true);
    }
    if ending.stopped {
        note["stopped"] = json!(true);
    }
    if !ending.detail.is_empty() {
        let detail: Vec<_> = ending
            .detail
            .iter()
            .map(|l| redact_text(l, secrets))
            .collect();
        note["detail"] = json!(detail.join("\n"));
    }
    if let Some(anchor) = anchor {
        copy_timestamps(&mut note, anchor, secrets);
    }
    note
}

#[derive(Default)]
struct RowBuf {
    rows: Vec<(usize, usize, Value)>,
    by_task: HashMap<String, Vec<usize>>,
}

impl RowBuf {
    fn push(&mut self, pos: usize, after: usize, row: Value) {
        let idx = self.rows.len();
        if let Some(task) = row.str_nonempty("task_id") {
            self.by_task.entry(task.to_owned()).or_default().push(idx);
        }
        self.rows.push((pos, after, row));
    }

    fn for_task(&self, task: &str) -> &[usize] {
        self.by_task
            .get(task)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn max_for_task(&self, task: &str) -> Option<(usize, &Value)> {
        self.for_task(task)
            .iter()
            .map(|&i| (self.rows[i].0, &self.rows[i].2))
            .max_by_key(|(pos, _)| *pos)
    }
}

/// Project raw chat entries and optional action snapshots once before virtual-list layout.
pub fn dialogue(messages: &[Value]) -> Vec<Value> {
    dialogue_with_models(messages).0
}

pub fn dialogue_with_models(messages: &[Value]) -> (Vec<Value>, ReplyModels) {
    dialogue_with_models_and_tasks(messages, &[], None)
}

struct PreparedDialogueEntries<'a> {
    entries: Vec<std::borrow::Cow<'a, Value>>,
    entry_msg_pos: Vec<usize>,
    snapshots: HashMap<String, Value>,
    action_order: Vec<(String, usize)>,
    tasks: HashMap<String, Value>,
}

fn prepare_dialogue_entries<'a>(
    messages: &'a [Value],
    external_actions: &[Value],
    external_tasks: Option<&HashMap<String, Value>>,
) -> PreparedDialogueEntries<'a> {
    let mut external_by_id: HashMap<&str, &Value> = HashMap::with_capacity(external_actions.len());
    for action in external_actions {
        if let Some(id) = action["id"].as_str() {
            external_by_id.entry(id).or_insert(action);
        }
    }
    let mut attached_ids: HashSet<&str> = HashSet::with_capacity(external_actions.len());
    let (mut snapshots, mut action_order) = (HashMap::<String, Value>::new(), Vec::new());
    let (mut entries, mut entry_msg_pos) = (
        Vec::<std::borrow::Cow<'a, Value>>::with_capacity(messages.len()),
        Vec::with_capacity(messages.len()),
    );
    let mut tasks = HashMap::<String, Value>::new();
    for (position, input) in messages.iter().enumerate() {
        let ext_action = if external_by_id.is_empty() {
            None
        } else {
            input["event"]["data"]["action_id"]
                .as_str()
                .or_else(|| input["action_id"].as_str())
                .and_then(|id| external_by_id.get(id).copied())
        };
        let resolved_action = match ext_action {
            Some(ext) => {
                if let Some(id) = ext["id"].as_str() {
                    attached_ids.insert(id);
                }
                validate_action_candidate(ext)
            }
            None => {
                if let Some(id) = input["action"]["id"].as_str() {
                    attached_ids.insert(id);
                }
                action_snapshot(input)
            }
        };
        if let Some(action) = resolved_action {
            let id = string(action, "id").to_string();
            if !snapshots.contains_key(&id) {
                action_order.push((id.clone(), position));
            }
            snapshots.insert(id, action.clone());
            if input["kind"].is_null() {
                continue;
            }
        }
        // Secret answers are intentionally not ordinary chat, even if an adapter accidentally
        // hands us its outgoing payload. Never copy arbitrary extra entry fields into rows.
        if input
            .get("secret")
            .is_some_and(|value| !value.is_null() && value != &json!(false))
            || input["sensitive"] == true
            || matches!(
                string(input, "kind"),
                "secret" | "secret_input" | "secret_answer"
            )
        {
            continue;
        }
        let entry = if input.get("assistantText").is_some() || input["id"].is_null() {
            let mut owned = input.clone();
            if let Some(object) = owned.as_object_mut() {
                object.remove("assistantText");
            }
            // Proper chat entries have persistent ids. Missing ids must not share a dedup key.
            if owned["id"].is_null() {
                owned["id"] = json!(format!("entry:{position}"));
            }
            std::borrow::Cow::Owned(owned)
        } else {
            std::borrow::Cow::Borrowed(input)
        };
        let task = string(&entry, "task_id");
        if !task.is_empty() {
            if input["task"].is_object() {
                tasks.insert(task.to_owned(), input["task"].clone());
            } else if !tasks.contains_key(task)
                && let Some(found) = external_tasks.and_then(|map| map.get(task))
                && found.is_object()
            {
                tasks.insert(task.to_owned(), found.clone());
            }
        }
        entries.push(entry);
        entry_msg_pos.push(position);
    }
    if !external_actions.is_empty() {
        let mut next_pos = messages.len();
        for action in external_actions {
            let already = match action["id"].as_str() {
                Some(id) => attached_ids.contains(id),
                None => messages.iter().any(|e| {
                    let attached = e["event"]["data"]["action_id"]
                        .as_str()
                        .or_else(|| e["action_id"].as_str())
                        .and_then(|id| external_by_id.get(id).copied())
                        .unwrap_or(&e["action"]);
                    attached["id"] == action["id"]
                }),
            };
            if !already {
                if let Some(id) = action["id"].as_str() {
                    attached_ids.insert(id);
                }
                let pos = next_pos;
                next_pos += 1;
                if action.is_object()
                    && let Some(valid) = validate_action_candidate(action)
                {
                    let id = string(valid, "id").to_string();
                    if !snapshots.contains_key(&id) {
                        action_order.push((id.clone(), pos));
                    }
                    snapshots.insert(id, valid.clone());
                }
            }
        }
    }
    PreparedDialogueEntries {
        entries,
        entry_msg_pos,
        snapshots,
        action_order,
        tasks,
    }
}

pub(crate) fn dialogue_with_models_and_tasks(
    messages: &[Value],
    external_actions: &[Value],
    external_tasks: Option<&HashMap<String, Value>>,
) -> (Vec<Value>, ReplyModels) {
    let secrets = known_secrets(messages.iter().chain(external_actions.iter()));
    let PreparedDialogueEntries {
        entries,
        entry_msg_pos,
        snapshots,
        action_order,
        tasks,
    } = prepare_dialogue_entries(messages, external_actions, external_tasks);

    let mut positions = HashMap::<(&str, web_rules::EntryKey<'_>), usize>::new();
    let (mut task_order, mut task_entries) =
        (Vec::<&str>::new(), HashMap::<&str, Vec<&Value>>::new());
    for (idx, entry) in entries.iter().enumerate() {
        let entry = entry.as_ref();
        let task = string(entry, "task_id");
        positions
            .entry((task, web_rules::EntryKey::from_id(&entry["id"])))
            .or_insert(entry_msg_pos[idx]);
        if !task.is_empty() {
            task_entries
                .entry(task)
                .or_insert_with(|| {
                    task_order.push(task);
                    Vec::new()
                })
                .push(entry);
        }
    }

    let presented = web_rules::present(&entries);
    let visible_rows = web_rules::visible_rows(&presented);
    let mut latest_room_by_member: HashMap<&str, &str> = HashMap::new();
    for &task in &task_order {
        if presented.room_turns.contains(task)
            && let Some(member) = tasks.get(task).and_then(|t| t["bot_id"].as_str())
        {
            latest_room_by_member.insert(member, task);
        }
    }

    let mut placed = HashSet::new();
    let mut buf = RowBuf::default();
    for vrow in visible_rows {
        let (entry, model) = &presented.rows[vrow.index];
        let task = string(entry, "task_id");
        let position = positions
            .get(&(task, web_rules::EntryKey::from_id(&entry["id"])))
            .copied()
            .unwrap_or(vrow.index);
        if let Some(id) = web_rules::action_id(entry) {
            if let Some(action) = snapshots.get(&id).filter(|_| placed.insert(id.clone()))
                && !(action["connector"] == "question" && action["status"] == "expired")
            {
                buf.push(position, 0, card(entry, action, &secrets));
            }
            continue;
        }
        if entry["event"]["kind"] == "file_changes" {
            let mut row = base_row(entry, "changes", "", &secrets);
            let change = &entry["event"]["data"];
            row["files"] = changed_files(&change["files"], &secrets);
            if change["view_only"] == true {
                row["view_only"] = json!(true);
                row["file_count"] = change["file_count"].clone();
            }
            if let Some(task_records) = task_entries.get(task) {
                apply_file_reverts(&mut row, task_records, &secrets);
            }
            buf.push(position, 0, row);
            continue;
        }
        if vrow.compaction {
            let mut row = base_row(entry, "system", "", &secrets);
            row["auto_compact"] = json!(true);
            buf.push(position, 0, row);
            continue;
        }
        if entry["event"]["kind"] == "runner_notice" {
            if let Some(row) = runner_notice_row(entry, &secrets) {
                buf.push(position, 0, row);
            }
            continue;
        }
        if entry["kind"] == "user_message" {
            // Sign-ins live in settings; older chats may still hold their notices.
            if entry["origin"] == "notice"
                && task_entries.get(task).is_some_and(|records| {
                    records.iter().any(|r| r["event"]["kind"] == "cli_login")
                })
            {
                continue;
            }
            if entry["origin"] == "setup" {
                let summary = task_dialogue_summary(&presented.rows, &entry["task_id"]);
                buf.push(position, 0, base_row(entry, "system", &summary, &secrets));
                continue;
            }
            if entry["origin"] == "compact" {
                let task_status = tasks.get(task).map(|t| string(t, "status")).unwrap_or("");
                let terminal_abort = matches!(task_status, "stopped" | "failed" | "interrupted")
                    || (task_status.is_empty()
                        && task_entries.get(task).is_some_and(|records| {
                            records.iter().any(|r| {
                                matches!(
                                    string(&r["event"], "kind"),
                                    "stopped" | "failed" | "interrupted"
                                )
                            })
                        }));
                if terminal_abort {
                    continue;
                }
                let fallback_summary = task_entries.get(task).and_then(|records| {
                    records
                        .iter()
                        .rev()
                        .filter(|row| row["event"]["data"]["compact_fallback"] == true)
                        .find_map(|row| web_rules::dialogue(row))
                });
                let summary = fallback_summary
                    .unwrap_or_else(|| task_dialogue_summary(&presented.rows, &entry["task_id"]));
                let mut row = base_row(entry, "system", &summary, &secrets);
                if matches!(task_status, "running" | "queued") {
                    row["running"] = json!(true);
                }
                buf.push(position, 0, row);
                continue;
            }
            buf.push(position, 0, project_user_message(entry, &secrets));
        } else {
            if presented.compact_tasks.contains(task) {
                continue;
            }
            let mut row = if entry["event"]["kind"] == "bot_file" {
                let Some(file) = safe_file(&entry["event"]["data"]["file"], &secrets) else {
                    continue;
                };
                let mut row = base_row(entry, "file", string(&file, "filename"), &secrets);
                row["file"] = file;
                row
            } else {
                let Some(text) = vrow.dialogue else {
                    continue;
                };
                let said = text.trim();
                if presented.quiet.contains(task)
                    && said.starts_with("[[")
                    && SILENT.starts_with(said)
                {
                    continue;
                }
                let mut row = base_row(entry, "assistant", &text, &secrets);
                row["streaming"] = json!(tasks.get(task).is_some_and(|task| {
                    matches!(string(task, "status"), "running" | "queued")
                }));
                if let Some(receipt) = entry_memory_receipt(entry, &secrets) {
                    row["memory_receipt"] = receipt;
                }
                row
            };
            if let Some(label) = model.label(&secrets) {
                row["run"] = label;
            }
            if model.phase > 0 {
                row["model_phase"] = json!(model.phase);
            }
            buf.push(position, 0, row);
        }
    }
    // Pending cards may outlive the newest page's anchor event. They still need an entrance.
    for (id, position) in action_order {
        if !placed.contains(&id) && snapshots[&id]["status"] == "pending" {
            let action = &snapshots[&id];
            let anchor = json!({"id": format!("action:{id}"), "task_id": action["task_id"], "created_at": action["created_at"]});
            buf.push(position, 0, card(&anchor, action, &secrets));
        }
    }

    // Unified single-pass per-task fold: plan, thinking, run_steps, results, receipts, and ending.
    for task in task_order {
        let task_records = &task_entries[task];
        let first = task_records[0];
        let snapshot = tasks.get(task);
        let live = snapshot.is_some_and(|t| {
            matches!(string(t, "status"), "running" | "queued")
                || t["active_descendants"].as_u64().unwrap_or_default() > 0
        });
        let want_process =
            !presented.compact_tasks.contains(task) && (live || !buf.for_task(task).is_empty());
        let mut flags = web_rules::WANT_RESULTS;
        if want_process {
            flags |= web_rules::WANT_THINKING | web_rules::WANT_RUN_STEPS;
            if !live {
                flags |= web_rules::WANT_PLAN;
            }
        }
        let artifacts = web_rules::collect_task_artifacts(task_records.iter().copied(), flags);

        // 1. Task process row (plan / activity / thinking / run_steps).
        if want_process {
            let activity = work_activity(task_records, snapshot, &secrets);
            let mut steps = artifacts.plan;
            let thinking_text = artifacts.thinking.map(|raw| redact_text(&raw, &secrets));
            if !steps.is_empty() || !activity.is_null() || thinking_text.is_some() {
                let mut run = artifacts.run_steps;
                redact_step_titles(&mut steps, &secrets);
                for step in &mut run {
                    for key in ["text", "error"] {
                        if let Some(text) = step[key].as_str() {
                            step[key] = json!(redact_text(text, &secrets));
                        }
                    }
                }
                let position = positions
                    .get(&(task, web_rules::EntryKey::from_id(&first["id"])))
                    .copied()
                    .unwrap_or(0);
                let mut row = json!({
                    "id": format!("plan:{task}"), "task_id": task, "role": "plan",
                    "activity": activity,
                });
                if !steps.is_empty() {
                    row["steps"] = json!(steps);
                }
                if !run.is_empty() {
                    row["run_steps"] = json!(run);
                }
                if let Some(thinking) = thinking_text {
                    row["thinking"] = json!(thinking);
                }
                copy_timestamps(&mut row, first, &secrets);
                buf.push(position, 1, row);
            }
        }

        // 2. Live changing files row while a run is still in progress.
        if let Some(files) = snapshot.map(|s| &s["changing"]).filter(|f| f.is_array())
            && !buf
                .for_task(task)
                .iter()
                .any(|&i| buf.rows[i].2["role"] == "changes")
            && let Some((position, anchor)) = buf.max_for_task(task)
        {
            let mut row = base_row(anchor, "changes", "", &secrets);
            row["id"] = json!(format!("changing:{task}"));
            row["files"] = changed_files(files, &secrets);
            buf.push(position, 2, row);
        }

        // 3. Merge task memory receipt onto the latest assistant reply.
        if artifacts.has_memory_receipt {
            let mut task_receipt = None;
            for record in task_records {
                if let Some(clean) = entry_memory_receipt(record, &secrets) {
                    merge_memory_receipt(&mut task_receipt, clean);
                }
            }
            if let Some(receipt) = task_receipt
                && let Some(&target_idx) = buf.for_task(task).iter().rev().find(|&&i| {
                    buf.rows[i].2["role"] == "assistant" && buf.rows[i].2["notice"] != true
                })
            {
                let target = &mut buf.rows[target_idx].2;
                let mut merged = safe_memory_receipt(&target["memory_receipt"], &secrets);
                merge_memory_receipt(&mut merged, receipt);
                if let Some(merged) = merged {
                    target["memory_receipt"] = merged;
                }
            }
        }

        // 4. Attach task status and collected checks/pulls/delivered files.
        let changes = buf
            .for_task(task)
            .iter()
            .copied()
            .find(|&i| buf.rows[i].2["role"] == "changes");
        let status = snapshot
            .map(|t| string(t, "status"))
            .filter(|s| !s.is_empty())
            .unwrap_or(artifacts.last_terminal);
        if status == "completed" {
            for &index in buf.by_task.get(task).into_iter().flatten() {
                if buf.rows[index].2["role"] == "assistant" {
                    buf.rows[index].2["task_status"] = json!(status);
                }
            }
        }
        if let Some(changes) = changes {
            buf.rows[changes].2["task_status"] = json!(status);
        }
        if changes.is_some() || matches!(status, "completed" | "failed" | "stopped") {
            let mut seen_files = HashSet::new();
            let indices = buf.for_task(task);
            let delivered = indices
                .iter()
                .map(|&i| &buf.rows[i].2)
                .filter(|row| row["role"] == "file")
                .map(|row| &row["file"])
                .filter(|file| seen_files.insert(string(file, "id")))
                .cloned()
                .collect();
            let result =
                results::build_result(artifacts.checks, artifacts.pulls, delivered, &secrets);
            if !result.is_null() {
                if let Some(changes) = changes {
                    buf.rows[changes].2["result"] = result;
                } else if let Some((position, row)) = indices
                    .iter()
                    .map(|&i| (buf.rows[i].0, &buf.rows[i].2))
                    .filter(|(_, row)| {
                        !matches!(string(row, "origin"), "setup" | "compact")
                            || row["role"] == "file"
                    })
                    .max_by_key(|(pos, _)| *pos)
                    .map(|(pos, anchor)| {
                        let mut row = base_row(anchor, "changes", "", &secrets);
                        row["id"] = json!(format!("result:{task}"));
                        row["task_status"] = json!(status);
                        row["result"] = result;
                        (pos, row)
                    })
                {
                    buf.push(position, 2, row);
                }
            }
        }

        // 5. Ending note (skipped completely for normal turns with no ending signal).
        if artifacts.has_ending_signal
            && let Some(ending) = web_rules::ending(task_records)
        {
            let max_row = buf.max_for_task(task);
            let position = max_row
                .map(|(pos, _)| pos)
                .or_else(|| {
                    positions
                        .get(&(task, web_rules::EntryKey::from_id(&first["id"])))
                        .copied()
                })
                .unwrap_or(0);
            let anchor = max_row.map(|(_, row)| row).or(Some(first));
            let failed = !ending.reasons.is_empty() || ending.interrupted;
            let retryable_room = presented.room_turns.contains(task)
                && match snapshot.and_then(|t| t["bot_id"].as_str()) {
                    Some(member) => latest_room_by_member.get(member).copied() == Some(task),
                    None => true,
                };
            let retryable = if failed {
                task == presented.last_task || retryable_room
            } else {
                ending.stopped && task == presented.last_task && artifacts.has_user_origin
            };
            let note = ending_note_row(task, ending, retryable, anchor, &secrets);
            buf.push(position, 1, note);
        }
    }

    // Under a turn that handed work out: to whom. What came of it is not said here.
    for (task, snapshot) in &tasks {
        let asked = snapshot.list("asked");
        if !asked.is_empty()
            && let Some((position, last)) = buf.max_for_task(task)
        {
            let mut row = base_row(last, "system", "", &secrets);
            row["id"] = json!(format!("asked:{task}"));
            row["origin"] = json!("asked");
            row["asked"] = asked.iter().map(|bot| peer(bot, &secrets)).collect();
            buf.push(position, 3, row);
        }
    }

    let mut rows = buf.rows;
    rows.sort_by_key(|(position, after, _)| (*position, *after));
    // Only a running task's newest reply is still being written; its earlier ones are done
    // and don't carry the live progress and task list.
    let mut newest = HashSet::new();
    for (_, _, row) in rows.iter_mut().rev() {
        if row["streaming"] == true && !newest.insert(string(row, "task_id").to_owned()) {
            row["streaming"] = json!(false);
        }
    }
    let models = presented
        .models
        .into_iter()
        .filter_map(|(task, model)| Some((task.to_owned(), (model.phase, model.label(&secrets)?))))
        .collect();
    let rows = rows
        .into_iter()
        .map(|(_, _, mut row)| {
            if matches!(
                string(&row, "role"),
                "assistant" | "changes" | "file" | "plan"
            ) && (row["notice"] != true
                || presented.room_turns.contains(string(&row, "task_id")))
                && let Some(speaker) = tasks
                    .get(string(&row, "task_id"))
                    .and_then(|task| task["bot_id"].as_str())
                    .or_else(|| row["file"]["bot_id"].as_str())
            {
                row["speaker"] = json!(redact_text(speaker, &secrets));
            }
            if let Some(task) = tasks
                .get(string(&row, "task_id"))
                .filter(|_| row["origin"] != "asked")
            {
                if task["exchange"].is_object() {
                    row["exchange"] = peer(&task["exchange"], &secrets);
                    if task["status"] == "queued" {
                        row["exchange"]["queued"] = json!(true);
                    }
                }
                if task["reported"].is_object()
                    && row["role"] == "system"
                    && row["origin"] == "report"
                {
                    row["reported"] = json!(true);
                }
            }
            row
        })
        .collect();
    (rows, models)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn gmail_preview_cache_parses_once_and_invalidates_when_secrets_change() {
        let mime = concat!(
            "From: sender@example.test\r\n",
            "To: receiver@example.test\r\n",
            "Subject: Cache Check\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<p>Hello cache-unique-token-42</p>"
        );
        let raw = URL_SAFE_NO_PAD.encode(mime.as_bytes());
        let action = json!({
            "id": "gmail-cache-test-action-1",
            "payload_hash": "hash-cache-test-1",
            "connector": "gmail",
            "status": "pending",
            "request": {
                "connector": "gmail",
                "method": "POST",
                "path": "/gmail/v1/users/me/messages/send",
                "body": { "raw": raw }
            }
        });
        let entries = vec![json!({
            "id": 1,
            "task_id": "t1",
            "kind": "action",
            "action": action.clone()
        })];

        let before = GMAIL_PREVIEW_PARSES.get();
        let first = dialogue(&entries);
        let after_first = GMAIL_PREVIEW_PARSES.get();
        assert_eq!(after_first - before, 1, "initial render parses once");

        for _ in 0..4 {
            let repeated = dialogue(&entries);
            assert_eq!(repeated, first);
        }
        let after_repeats = GMAIL_PREVIEW_PARSES.get();
        assert_eq!(
            after_repeats, after_first,
            "repeated renders must reuse cached gmail_preview without reparsing"
        );

        let mut with_secret = entries.clone();
        with_secret.insert(
            0,
            json!({
                "id": 0,
                "kind": "secret",
                "api_key": "cache-unique-token-42"
            }),
        );
        let redacted = dialogue(&with_secret);
        let after_secret = GMAIL_PREVIEW_PARSES.get();
        assert_eq!(
            after_secret - after_repeats,
            1,
            "changing secrets must re-parse and redact"
        );
        let body = &redacted[0]["action"]["gmail_preview"]["body"]["laid_out"];
        assert!(
            !body
                .as_str()
                .unwrap_or("")
                .contains("cache-unique-token-42"),
            "secret must be redacted in recomputed preview: {body}"
        );

        clear_gmail_preview_cache();
        let _ = dialogue(&with_secret);
        let after_clear = GMAIL_PREVIEW_PARSES.get();
        assert_eq!(
            after_clear - after_secret,
            1,
            "clear_gmail_preview_cache must evict cached entries"
        );
    }

    #[test]
    fn find_ascii_ignore_case_handles_empty_needle_and_uppercase_trailing_letters() {
        assert_eq!(find_ascii_ignore_case("anything", b""), Some(0));
        assert_eq!(find_ascii_ignore_case("", b""), Some(0));
        assert_eq!(
            find_ascii_ignore_case("abc SECRET_KEY xyz", b"secret_key"),
            Some(4)
        );
        assert_eq!(
            find_ascii_ignore_case("header: BEARER tok", b"bearer "),
            Some(8)
        );
        assert_eq!(find_ascii_ignore_case("short", b"longer_needle"), None);
    }
}
