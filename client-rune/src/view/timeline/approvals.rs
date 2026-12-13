//! Approval details from the redacted chat projection.
use super::*;
use crate::mail_operations::{Folder, Mailbox, Scope, role_name};
use genmubot_client_core::i18n::{t, t_server};
use rune_kit::ButtonVariant;

fn value<'a>(input: &'a Value, key: &str) -> &'a str {
    input[key].as_str().unwrap_or("")
}

/// A line of small print: 12pt, muted, wrapping anywhere.
pub(in crate::view) fn label(value: impl rune::el::IntoTextStr, k: &Kit) -> El {
    text(value)
        .font(font(k, 12.0, 400.0))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

pub(super) fn source(action: &Value, k: &Kit) -> Option<El> {
    let source = &action["source"];
    let requester = &action["requester"];
    let id = source["bot_id"].as_str()?;
    let requested = requester["bot_id"].as_str()?;
    if id == requested {
        return None;
    }
    Some(
        label(
            t(
                "{0} 派工给 {1}",
                &[value(source, "name"), value(requester, "name")],
            ),
            k,
        )
        .key("approval-source"),
    )
}

fn admin_approval_note(action: &Value) -> Option<&'static str> {
    match value(&action["why"], "reason") {
        "team_custom" => Some("团队自定义连接器的每次操作都需要管理员批准。"),
        "production_ssh" => Some("正式环境的 SSH 命令和 SFTP 上传需要管理员批准。"),
        _ => None,
    }
}

/// Why a write waits for this card although a Bot may be set to go ahead on its own.
pub(super) fn why(action: &Value, k: &Kit) -> Option<El> {
    if action["status"] != "pending" || is_ssh_import(action) {
        return None;
    }
    let why = &action["why"];
    let bot = value(why, "bot");
    let said = match value(why, "reason") {
        "company" => t("公司设了这个服务的写操作每次都要批准。", &[]),
        "ask" => t("{0} 的批准方式是「每次都问」。", &[bot]),
        "auto" => t("{0} 的批准方式是「自动」，删除和对外发送要批准。", &[bot]),
        "team_auto" => t("{0} 的批准方式是「自动」，此写入需要批准。", &[bot]),
        "pulls" => t(
            "这一轮正在自动跟进 PR。只有该 PR 的评论和回复，以及对其源分支的非强制更新可以免审批。其他写入操作，包括合并，都要批准。",
            &[],
        ),
        _ => t_server(admin_approval_note(action)?),
    };
    Some(label(said, k).key("approval-why"))
}

pub(in crate::view) fn connector<'a>(s: &'a State, id: &'a str) -> &'a str {
    s.boot["connectors"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|connector| connector["id"] == id)
        .and_then(|connector| connector["name"].as_str())
        .unwrap_or(id)
}

fn computer(action: &Value) -> Option<&Value> {
    let request = &action["request"];
    let app = &request["body"];
    (action["connector"] == "computer"
        && request["method"] == "USE"
        && ["name", "app", "computer"]
            .into_iter()
            .all(|key| !value(app, key).is_empty()))
    .then_some(app)
}

fn company_record(action: &Value) -> Option<(&'static str, Option<&str>, &Value, &Value)> {
    let request = &action["request"];
    if action["connector"] != COMPANY || request["method"] != "POST" {
        return None;
    }
    let sent = &request["body"];
    let route = value(request, "path").strip_prefix("/company/")?;
    let (page, target) = route
        .split_once('/')
        .map_or((route, None), |(page, target)| (page, Some(target)));
    if page == "people" {
        let target = target.filter(|user| !user.is_empty() && !user.contains('/'))?;
        return Some((
            "人员档案",
            Some(target),
            &sent["about"]["fields"],
            &sent["fields"],
        ));
    }
    let page = match page {
        "clients" => "客户管理",
        "contracts" => "合同管理",
        "costs" => "月额成本",
        "petty-cash" => "小口現金",
        _ => return None,
    };
    if target.is_some_and(|id| id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    Some((page, target, &action["company_fields"], sent))
}

fn field_label(field: &Value) -> Option<&str> {
    field["summary_label"]
        .as_str()
        .or_else(|| field["label"].as_str())
}

fn company_record_ready(fields: &Value, values: &Value) -> bool {
    let (Some(fields), Some(values)) = (fields.as_array(), values.as_object()) else {
        return false;
    };
    !values.is_empty()
        && values.iter().all(|(key, value)| {
            !value.is_array()
                && !value.is_object()
                && fields
                    .iter()
                    .any(|field| field["key"] == key.as_str() && field_label(field).is_some())
        })
}

pub(crate) fn approve_ready(action: &Value) -> bool {
    !(action
        .get("gmail_preview")
        .is_some_and(|preview| !preview["body"].is_object())
        || action["connector"] == "computer" && computer(action).is_none()
        || action["connector"] == SSH_DEPLOY
            && ssh_operation(action).is_none()
            && deployment(action).is_none()
            && ssh_import(action).is_none()
        || company_record(action)
            .is_some_and(|(_, _, fields, values)| !company_record_ready(fields, values)))
}

/// What the card says on top (app mark, title, what it does in small type) and in its middle.
/// All of it in words: an approval never shows code, so no method, no path, no JSON.
pub(super) struct Parts {
    pub app: El,
    pub title: El,
    pub detail: Option<El>,
    pub body: Vec<El>,
}

/// A request's fields as rows of name and value, what is nested set in under its name.
fn rows(name: &str, value: &Value, depth: usize, out: &mut Vec<(usize, String, String)>) {
    // A service's own field names stay, read as words.
    let name = &name.replace('_', " ");
    let said = match value {
        Value::String(said) if said.is_empty() => tr("空文字"),
        Value::String(said) => said.clone(),
        Value::Bool(yes) => tr(if *yes { "是" } else { "否" }),
        Value::Number(n) => n.to_string(),
        Value::Null => tr("空值"),
        Value::Array(items) => tr(if items.is_empty() {
            "空列表"
        } else {
            "列表"
        }),
        Value::Object(fields) => tr(if fields.is_empty() {
            "空对象"
        } else {
            "对象"
        }),
    };
    out.push((depth, name.clone(), said));
    for (index, item) in value.as_array().into_iter().flatten().enumerate() {
        rows(&(index + 1).to_string(), item, depth + 1, out);
    }
    for (name, item) in value.as_object().into_iter().flatten() {
        rows(name, item, depth + 1, out);
    }
}

/// The rows in a well that scrolls past 260.
fn facts(rows: Vec<(usize, String, String)>, k: &Kit) -> El {
    let well = col()
        .key("approval-payload")
        .w_full()
        .min_w(0.0)
        .max_h(260.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::well_fill(k))
        .box_shadow(crate::theme::well_shade(k))
        .children(rows.into_iter().map(|(depth, name, said)| {
            row()
                .gap(8.0)
                .pl(depth as f32 * 12.0)
                .child(label(name, k).max_w(160.0))
                .child(copy(said, k).selectable(true).grow(1.0).min_w(0.0))
        }));
    crate::view::parts::bare_scrollbar(k, well)
}

/// Parse only: no browser, resource loading or active links in an approval.
/// A Gmail letter as the redacted projection read it out of its source: who, what about, and
/// what it says.
fn gmail(letter: &Value, k: &Kit) -> El {
    let said = |key: &str| value(letter, key);
    let subject = Some(said("subject"))
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| tr("（无主题）"));
    let mut recipients = t("发给 {0}", &[said("to")]);
    for (key, words) in [("cc", "，抄送 {0}"), ("bcc", "，密送 {0}")] {
        if !said(key).is_empty() {
            recipients.push_str(&t(words, &[said(key)]));
        }
    }
    let mut rows = DetailRows::new(k);
    rows.copy("approval-mail-subject", subject);
    rows.line("approval-mail-recipients", recipients);
    // Who it says it is from and where an answer goes are part of what is approved.
    for (field, name, key) in [
        ("from", "发件人", "approval-mail-sender"),
        ("reply_to", "回信地址", "approval-mail-reply-to"),
    ] {
        rows.opt_dot(key, name, said(field));
    }
    // Every part that is read as the letter. A reader shows the laid-out one, so that comes
    // first; a plain one that says something else is shown too, under its name.
    let body = &letter["body"];
    if !body.is_object() {
        rows.push(
            super::super::notice::danger(
                k,
                tr("无法完整展示这封邮件，请改用纯文字或简化内容后重新申请批准。"),
            )
            .key("approval-gmail-unavailable"),
        );
        return rows.card("approval-gmail-message");
    }
    let (laid_out, plain) = (value(body, "laid_out"), value(body, "plain"));
    let both = !laid_out.trim().is_empty();
    if both {
        rows.copy("approval-mail-laid-out", laid_out.trim());
    }
    if !plain.trim().is_empty() && !plain.split_whitespace().eq(laid_out.split_whitespace()) {
        if both {
            rows.push(label(tr("纯文字版"), k));
        }
        rows.copy("approval-mail-plain", plain.trim());
    }
    for (i, name) in letter["files"].as_array().into_iter().flatten().enumerate() {
        rows.line(
            format!("approval-mail-file-{i}"),
            t("附件：{0}", &[name.as_str().unwrap_or_default()]),
        );
    }
    rows.card("approval-gmail-message")
}

/// What a request does, as one verb. A widget's own confirm card says it the same way.
pub(in crate::view) fn doing(method: &str, path: &str) -> String {
    match method {
        "TOOL" => t(
            "使用工具 {0}",
            &[&path.trim_start_matches('/').replace('_', " ")],
        ),
        "POST" => tr("提交"),
        "PUT" | "PATCH" => tr("修改"),
        "DELETE" => tr("删除"),
        _ => tr("操作"),
    }
}

/// Where a write goes comes before what it says: fields named so lead, in this order, wherever a
/// service puts them (mail's recipients, a Slack channel, a calendar and its event, a repository
/// and its branch or number).
const DESTINATION: [&str; 18] = [
    "to",
    "cc",
    "bcc",
    "channel",
    "channel_id",
    "calendar",
    "calendar_id",
    "calendarId",
    "event_id",
    "eventId",
    "owner",
    "repo",
    "repository",
    "branch",
    "head",
    "base",
    "issue_number",
    "pull_number",
];

/// An object's fields, those saying where first.
fn ordered(fields: &serde_json::Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut all: Vec<_> = fields.iter().collect();
    all.sort_by_key(|(name, _)| {
        DESTINATION
            .iter()
            .position(|first| first == name)
            .unwrap_or(DESTINATION.len())
    });
    all
}

/// Where in the service a path lands, read in words: a GitHub repository with its PR, issue or
/// branch, a calendar with its event.
fn place(request: &Value) -> Vec<(usize, String, String)> {
    let parts: Vec<&str> = value(request, "path")
        .trim_matches('/')
        .split('/')
        .collect();
    let mut shown = Vec::new();
    if let ["repos", owner, repo, rest @ ..] = parts.as_slice() {
        shown.push((0, tr("仓库"), format!("{owner}/{repo}")));
        match rest {
            ["pulls", number, ..] => shown.push((0, "PR".into(), format!("#{number}"))),
            ["issues", number, ..] => shown.push((0, "Issue".into(), format!("#{number}"))),
            ["git", "refs", "heads", branch @ ..] if !branch.is_empty() => {
                shown.push((0, tr("分支"), branch.join("/")))
            }
            _ => {}
        }
    }
    for pair in parts.windows(2) {
        match pair {
            ["calendars", calendar] => shown.push((0, tr("日历"), (*calendar).to_owned())),
            ["events", event] => shown.push((0, tr("日程"), (*event).to_owned())),
            _ => {}
        }
    }
    shown
}

/// What a request carries, as rows: its body's fields but `omit`, and when `whole` also where in
/// the service it lands and its query. Nothing when it carries nothing.
pub(in crate::view) fn asked(request: &Value, whole: bool, omit: &[&str], k: &Kit) -> Option<El> {
    let mut shown = Vec::new();
    if whole {
        shown.extend(place(request));
        // A tool's own name is in the verb.
        let place = value(request, "path").trim_matches('/').replace('/', " / ");
        if value(request, "method") != "TOOL" && !place.is_empty() {
            shown.push((0, tr("位置"), place));
        }
        if let Some(query) = request.get("query") {
            if let Some(fields) = query.as_object().filter(|fields| !fields.is_empty()) {
                for (name, value) in ordered(fields) {
                    rows(name, value, 0, &mut shown);
                }
            } else {
                rows(&tr("查询参数"), query, 0, &mut shown);
            }
        }
    }
    if let Some(fields) = request["body"]
        .as_object()
        .filter(|fields| !fields.is_empty())
    {
        for (name, value) in ordered(fields) {
            if !omit.contains(&name.as_str()) {
                rows(name, value, 0, &mut shown);
            }
        }
    } else if let Some(body) = request.get("body") {
        rows(&tr("内容"), body, 0, &mut shown);
    }
    (!shown.is_empty()).then(|| facts(shown, k))
}

/// A value longer than this (a file's bytes, say) stays as the Bot wrote it; the server draws the
/// same line.
const EDITABLE: usize = 2000;

/// The marker of a card being edited, and the prefix of its fields' edits.
fn editing_key(id: &str) -> String {
    format!("approval-edit-{id}")
}

pub(super) fn editing(s: &State, id: &str) -> bool {
    s.edits.contains_key(&editing_key(id))
}

/// Every value a request carries in its query and body, each with its JSON pointer and its name
/// in words, where it goes first.
fn leaves(request: &Value) -> Vec<(String, String, Value)> {
    fn walk(at: String, name: String, value: &Value, out: &mut Vec<(String, String, Value)>) {
        let inner = |key: &str| {
            let key = key.replace('_', " ");
            if name.is_empty() {
                key
            } else {
                format!("{name} · {key}")
            }
        };
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                for (key, item) in ordered(fields) {
                    let pointer = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
                    walk(pointer, inner(key), item, out);
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for (index, item) in items.iter().enumerate() {
                    walk(
                        format!("{at}/{index}"),
                        inner(&(index + 1).to_string()),
                        item,
                        out,
                    );
                }
            }
            _ => out.push((at, name, value.clone())),
        }
    }
    let mut out = Vec::new();
    if request["query"].as_object().is_some_and(|q| !q.is_empty()) {
        walk("/query".into(), String::new(), &request["query"], &mut out);
    }
    match &request["body"] {
        Value::Null => {}
        body if body.is_object() || body.is_array() => {
            walk("/body".into(), String::new(), body, &mut out)
        }
        body => out.push(("/body".into(), tr("内容"), body.clone())),
    }
    out
}

fn is_attached(action: &Value, at: &str) -> bool {
    action["attached_files"]
        .as_array()
        .is_some_and(|list| list.iter().any(|p| p.as_str() == Some(at)))
}

/// A value the owner can change: short text the card shows whole (a masked secret or an attached
/// file summary is not), a number, a yes or no.
fn editable(action: &Value, at: &str, value: &Value) -> bool {
    if is_attached(action, at) {
        return false;
    }
    match value {
        Value::String(text) => text.chars().count() <= EDITABLE && !text.contains("[redacted]"),
        Value::Number(_) | Value::Bool(_) => true,
        _ => false,
    }
}

/// A value as its edit field holds it.
fn typed(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// A connector write the owner can change before it runs: an HTTP write or an MCP tool call (the
/// server holds the same list; any other kind carries fields Genmubot made), not a card Genmubot
/// raises itself, and with something to change.
fn can_edit(action: &Value) -> bool {
    !matches!(
        value(action, "connector"),
        "question" | "computer" | "report" | COMPANY | COMPANY_SPACE | PERMISSION
    ) && ["POST", "PUT", "PATCH", "DELETE", "TOOL"].contains(&value(&action["request"], "method"))
        && action["status"] == "pending"
        && action["request"].is_object()
        && leaves(&action["request"])
            .iter()
            .any(|(at, _, value)| editable(action, at, value))
}

/// What the owner changed, as `{at, value}`. `None` while a number does not read as one.
fn changes(s: &State, action: &Value, id: &str) -> Option<Vec<Value>> {
    let mut changed = Vec::new();
    for (at, _, was) in leaves(&action["request"]) {
        if !editable(action, &at, &was) {
            continue;
        }
        let text = s.edit(&format!("{}{at}", editing_key(id))).text.clone();
        let now = match &was {
            Value::String(_) => Value::String(text),
            Value::Bool(_) => Value::Bool(text == "true"),
            _ => serde_json::from_str::<Value>(text.trim())
                .ok()
                .filter(Value::is_number)?,
        };
        if now != was {
            changed.push(serde_json::json!({"at": at, "value": now}));
        }
    }
    Some(changed)
}

/// The request's values laid out to change in place: the text and numbers in fields, a yes or no
/// as a switch, what cannot change (too long to show, masked) as it is.
fn editor(s: &State, action: &Value, k: &Kit) -> El {
    let id = value(action, "id").to_owned();
    let disabled = !s.ready || s.busy;
    let mut fields = col().w_full().min_w(0.0).gap(6.0).key("approval-editor");
    let shown = place(&action["request"]);
    if !shown.is_empty() {
        fields = fields.child(facts(shown, k));
    }
    for (at, name, was) in leaves(&action["request"]) {
        let key = format!("{}{at}", editing_key(&id));
        let field = if !editable(action, &at, &was) {
            let mut said = Vec::new();
            rows(&name, &was, 0, &mut said);
            let said = said.first().map(|row| row.2.clone()).unwrap_or_default();
            let said = if said.chars().count() > EDITABLE {
                t(
                    "{0} 字，太长，不能在这里改",
                    &[&said.chars().count().to_string()],
                )
            } else {
                said
            };
            row()
                .gap(8.0)
                .child(label(name, k).max_w(160.0))
                .child(copy(said, k).grow(1.0).min_w(0.0))
                .key(format!("approval-fixed-{at}"))
        } else if was.is_boolean() {
            let yes = s.edit(&key).text == "true";
            let flip = key.clone();
            row()
                .gap(8.0)
                .center_y()
                .child(label(name, k).max_w(160.0))
                .child(
                    crate::theme::Button::new(tr(if yes { "是" } else { "否" }))
                        .variant(ButtonVariant::Neutral)
                        .disabled(disabled)
                        .on_press(move |s: &mut State| {
                            let yes = s.edit(&flip).text == "true";
                            *s.edit_mut(&flip) =
                                rune::TextEdit::new(if yes { "false" } else { "true" });
                        })
                        .build(k),
                )
                .key(format!("approval-field-{at}"))
        } else {
            let (bind, line) = (key.clone(), key.clone());
            col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(label(name.clone(), k))
                .child(
                    rune_kit::TextArea::new(&s.edit(&key))
                        .label(name)
                        .width(None)
                        .auto_grow(1, 8)
                        .disabled(disabled)
                        .on_edit(move |s: &mut State| s.edit_mut(&bind))
                        // Return is a new line here, as in any text a letter or a page carries.
                        .on_key(move |s: &mut State, event, _| {
                            if event.key != rune::Key::Enter || event.mods.cmd || event.mods.ctrl {
                                return false;
                            }
                            s.edit_mut(&line).insert("\n");
                            true
                        })
                        .build(k)
                        .w_full(),
                )
                .key(format!("approval-field-{at}"))
        };
        fields = fields.child(field);
    }
    fields
}

fn company_field_details(
    fields: &Value,
    values: &Value,
    skip: &[&str],
    prefix: &str,
    k: &Kit,
) -> impl Iterator<Item = El> {
    fields
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(move |field| {
            let key = field["key"].as_str()?;
            let words = match &values[key] {
                Value::String(words) if words.trim().is_empty() => return None,
                Value::String(words) => words.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(yes) => tr(if *yes { "是" } else { "否" }),
                _ => return None,
            };
            let name = field_label(field)?;
            (!skip.contains(&key) && !words.is_empty())
                .then(|| label(format!("{} {words}", tr(name)), k).key(format!("{prefix}-{key}")))
        })
}

struct DetailRows<'a> {
    k: &'a Kit,
    body: Vec<El>,
}

impl<'a> DetailRows<'a> {
    fn new(k: &'a Kit) -> Self {
        Self {
            k,
            body: Vec::new(),
        }
    }

    fn line(&mut self, key: impl rune::memo::IntoMemoKey, words: impl rune::el::IntoTextStr) {
        self.body.push(label(words, self.k).key(key));
    }

    fn accent(&mut self, key: impl rune::memo::IntoMemoKey, words: impl rune::el::IntoTextStr) {
        self.body
            .push(label(words, self.k).key(key).color(self.k.c.text_accent));
    }

    fn copy(&mut self, key: impl rune::memo::IntoMemoKey, words: impl rune::el::IntoTextStr) {
        self.body.push(copy(words, self.k).key(key));
    }

    fn dot(
        &mut self,
        key: impl rune::memo::IntoMemoKey,
        caption: &str,
        val: impl std::fmt::Display,
    ) {
        self.line(key, format!("{} · {val}", tr(caption)));
    }

    fn opt_dot(&mut self, key: impl rune::memo::IntoMemoKey, caption: &str, val: &str) {
        if !val.is_empty() {
            self.dot(key, caption, val);
        }
    }

    fn space(
        &mut self,
        key: impl rune::memo::IntoMemoKey,
        caption: &str,
        val: impl std::fmt::Display,
    ) {
        self.line(key, format!("{} {val}", tr(caption)));
    }

    fn card(self, key: &str) -> El {
        col().w_full().gap(5.0).key(key).children(self.body)
    }

    fn unavailable(&mut self, key: impl rune::memo::IntoMemoKey, what: &str) {
        self.body.push(
            super::super::notice::danger(self.k, t("无法读取{0}，请重试。", &[&tr(what)])).key(key),
        );
    }

    fn fields(&mut self, fields: &Value, values: &Value, skip: &[&str], prefix: &str) {
        self.body
            .extend(company_field_details(fields, values, skip, prefix, self.k));
    }

    fn push(&mut self, el: El) {
        self.body.push(el);
    }

    fn extend(&mut self, els: impl IntoIterator<Item = El>) {
        self.body.extend(els);
    }

    fn parts(self, mark: El, title: String, detail: Option<El>) -> Parts {
        Parts {
            app: super::super::action_card::app_mark(mark, self.k),
            title: heading(title, self.k),
            detail,
            body: self.body,
        }
    }

    fn icon_parts(self, glyph: &'static rune::Icon, title: String, detail: Option<El>) -> Parts {
        let mark = rune::icon(glyph, 20.0).color(self.k.c.text_base);
        self.parts(mark, title, detail)
    }

    fn company_parts(
        self,
        title: String,
        detail_key: &str,
        detail: impl rune::el::IntoTextStr,
    ) -> Parts {
        let detail = Some(label(detail, self.k).key(detail_key));
        self.icon_parts(&super::super::panels::icons::BUILDINGS, title, detail)
    }

    fn brand_parts(self, id: &str, title: String, detail: Option<El>) -> Parts {
        let mark = super::super::panels::connections::brand_mark(id, self.k);
        self.parts(mark, title, detail)
    }
}

fn append_dot(buf: &mut String, part: impl std::fmt::Display) {
    buf.push_str(&format!(" · {part}"));
}

pub(super) fn details(s: &State, action: &Value, k: &Kit) -> Parts {
    let request = &action["request"];
    let method = value(request, "method");
    let path = value(request, "path");
    let id = value(action, "connector");
    let name = action["connector_name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| connector(s, id));
    let mut rows = DetailRows::new(k);
    rows.opt_dot(
        "approval-account",
        "账号",
        value(action, "connector_account"),
    );
    if id == COMPANY_SPACE {
        let change = &request["body"];
        let operation = match path {
            "/space/table" => "修改",
            "/space/delete" => "删除",
            "/space/move" if change["to"].is_string() => "移动",
            "/space/move" => "重命名",
            _ => "保存",
        };
        for (key, caption) in [("to", "移动到…"), ("name", "名称")] {
            if let Some(val) = change[key].as_str() {
                rows.dot(
                    format!("approval-company-space-{key}"),
                    caption,
                    if val.is_empty() { "/" } else { val },
                );
            }
        }
        return rows.company_parts(
            format!("{} · {}", tr("公司空间"), tr(operation)),
            "approval-target",
            value(change, "path"),
        );
    }
    if id == SSH_DEPLOY {
        let mut detail = None;
        let (ssh, legacy, import) = (
            ssh_operation(action),
            deployment(action),
            ssh_import(action),
        );
        if let Some((target, address, user)) = ssh
            .as_ref()
            .map(|(target, address, user, _)| (*target, address, *user))
            .or_else(|| {
                legacy
                    .as_ref()
                    .map(|(target, address, user, _)| (*target, address, *user))
            })
            .or_else(|| {
                import
                    .as_ref()
                    .map(|import| (import.target, &import.address, import.user))
            })
        {
            detail = Some(
                label(format!("{} · {target}", tr("SSH 服务器")), k)
                    .key("approval-deployment-target"),
            );
            rows.dot("approval-deployment-address", "服务器地址", address);
            rows.opt_dot(
                "approval-deployment-initiator",
                "发起人",
                value(action, "initiator"),
            );
            rows.dot("approval-deployment-user", "部署账号", user);
            if let Some((_, _, _, commit)) = legacy {
                rows.dot("approval-deployment-commit", "发布提交", commit);
            }
            if let Some((_, _, _, operation)) = &ssh {
                if operation["operation"] == "command" {
                    rows.copy(
                        "approval-ssh-command",
                        format!("SSH · {}", value(operation, "command")),
                    );
                } else {
                    rows.line("approval-ssh-operation", tr("上传"));
                    rows.copy(
                        "approval-ssh-file",
                        format!(
                            "{} → {}",
                            value(operation, "workspace"),
                            value(operation, "remote")
                        ),
                    );
                    if let Some(destination) = operation["replace"].as_str() {
                        rows.copy(
                            "approval-ssh-replace",
                            format!("{} · {destination}", tr("替换")),
                        );
                    }
                    rows.copy(
                        "approval-ssh-digest",
                        format!("SHA-256 · {}", value(&request["body"], "file_sha256")),
                    );
                }
            }
            if let Some(import) = import {
                rows.dot("approval-ssh-import-file", "密钥文件", import.workspace);
                rows.dot(
                    "approval-ssh-import-host",
                    "服务器指纹",
                    import.host_fingerprint,
                );
                if action["status"] == "pending" && action["can_decide"] == true {
                    let key = ssh_command_key(value(action, "id"));
                    rows.push(
                        crate::view::checkbox::Checkbox::new(s.edits.contains_key(&key))
                            .label(tr("SSH + SFTP"))
                            .disabled(!s.ready || s.busy)
                            .on_toggle(move |s| {
                                if s.edits.remove(&key).is_none() {
                                    s.edits.insert(key.clone(), rune::TextEdit::default());
                                }
                            })
                            .build(k)
                            .key("approval-ssh-import-command"),
                    );
                }
            }
        } else {
            rows.unavailable("approval-deployment-unavailable", "内容");
        }
        return rows.icon_parts(
            &super::super::panels::icons::SERVER,
            tr(if is_ssh_import(action) {
                "导入 SSH 密钥"
            } else if method == "SSH" {
                "SSH / SFTP"
            } else {
                "SSH 部署"
            }),
            detail,
        );
    }
    if let Some(app) = computer(action) {
        let device = value(app, "computer");
        let computer = if device == "mac" {
            tr("这台 Mac")
        } else {
            app["computer_name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(device)
                .into()
        };
        // Its commands and files, not an app: the card says what that lets the Bot do.
        // `shell`, or `shell:<member>` for a team Bot on that member's own computer.
        let grant = value(app, "app");
        let shell = grant == "shell" || grant.starts_with("shell:");
        if shell {
            rows.accent(
                "approval-computer-risk",
                tr(if grant == "shell" {
                    "批准后，Bot 能在这台电脑上以你的身份运行命令、读写文件。"
                } else {
                    "批准后，团队 Bot 能在你的这台电脑上以你的身份运行命令、读写文件。结果留在这段私密对话里，管理员也看得到。"
                }),
            );
        } else {
            rows.line("approval-computer-target", grant);
            if app["reaches_further"] == true {
                rows.accent(
                    "approval-computer-risk",
                    tr("这个应用能打开别的网站或文件，批准后 Bot 也能碰到它们。"),
                );
            }
        }
        if app["task_only"] == true {
            rows.line(
                "approval-task-only",
                tr("授权仅限本次派工及其续跑，有效期一小时。"),
            );
        }
        return rows.icon_parts(
            &super::super::action_card::MONITOR,
            if shell {
                tr("运行命令和读写文件")
            } else {
                t("操作 {0}", &[value(app, "name")])
            },
            Some(label(computer, k).key("approval-computer-device")),
        );
    }
    if id == PERMISSION {
        let input = &request["body"]["input"];
        if input["dangerouslyDisableSandbox"] == true {
            rows.accent(
                "approval-permission-risk",
                tr("这一步在沙盒外运行，能碰到这台电脑上 Bot 文件夹以外的文件和网络。"),
            );
        }
        rows.extend(asked(
            &serde_json::json!({ "body": input }),
            false,
            &["dangerouslyDisableSandbox"],
            k,
        ));
        let raw_tool = path.trim_start_matches('/');
        let heading = if s.developer {
            t("Bot 想用 {0}", &[raw_tool])
        } else {
            let friendly = match raw_tool {
                "Bash" | "bash" | "shell" | "terminal" => tr("运行系统命令"),
                "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "edit" | "write" => {
                    tr("修改文件")
                }
                "Read" | "read" | "Glob" | "Grep" => tr("查看文件"),
                "WebFetch" | "WebSearch" | "web_fetch" | "web_search" => tr("访问网页"),
                _ => tr("执行超出当前权限的操作"),
            };
            t("Bot 想{0}", &[&friendly])
        };
        return rows.icon_parts(
            &super::super::panels::icons::SHIELD_CHECK,
            heading,
            Some(
                label(tr("这一步超出了它现在的权限，Bot 停在这里等你回答。"), k)
                    .key("approval-permission-wait"),
            ),
        );
    }
    if id == COMPANY && path.starts_with("/company/leave") {
        let ask = &request["body"];
        let deciding = path.ends_with("/decide");
        let leave = if deciding { &ask["about"] } else { ask };
        let kind = tr(s
            .hooks
            .decorators()
            .company_leave_kind_name(value(leave, "kind")));
        let (start, end) = (value(leave, "start"), value(leave, "end"));
        let mut when = if end.is_empty() || end == start {
            start.to_owned()
        } else {
            format!("{start} – {end}")
        };
        if ask["half"] == true {
            append_dot(&mut when, tr("半天"));
        }
        if let Some(day) = leave["work_day"].as_str() {
            append_dot(&mut when, format!("{} {day}", tr("休日出勤日")));
        }
        if leave["days"].is_number() {
            let days = s
                .hooks
                .decorators()
                .company_leave_days_count(&leave["days"]);
            append_dot(&mut when, t("{0} 天", &[&days]));
        }
        let title = if !deciding {
            t("提交请假：{0}", &[&kind])
        } else if ask["approve"] == true {
            t("批准 {0} 的{1}", &[value(leave, "name"), &kind])
        } else {
            t("驳回 {0} 的{1}", &[value(leave, "name"), &kind])
        };
        rows.fields(&action["company_fields"], leave, &[], "approval-leave");
        let note = value(ask, "note");
        if deciding && !note.is_empty() {
            rows.space("approval-leave-note", "审批备注", note);
        }
        if !deciding {
            rows.line(
                "approval-leave-next",
                tr("批准后提交，再等有权限的人审批。"),
            );
        }
        return rows.company_parts(title, "approval-leave-when", when);
    }
    if id == COMPANY && path.starts_with("/company/expenses") {
        let ask = &request["body"];
        let deciding = path.ends_with("/decide");
        let claim = if deciding { &ask["about"] } else { ask };
        let money = t(
            "{0} 日元",
            &[&s.hooks
                .decorators()
                .company_yen(claim["amount"].as_i64().unwrap_or_default())],
        );
        let purpose = value(claim, "purpose");
        let who = value(claim, "name");
        let title = if !deciding {
            t("报销：{0}", &[purpose])
        } else if ask["settle"] == "cash" {
            t("批准 {0} 的报销，现金报销", &[who])
        } else if ask["settle"] == "payroll" {
            t("批准 {0} 的报销，计入工资单", &[who])
        } else if ask["approve"] == true {
            t("批准 {0} 的报销", &[who])
        } else {
            t("驳回 {0} 的报销", &[who])
        };
        let mut when = format!("{} · {money}", value(claim, "day"));
        if deciding && !purpose.is_empty() {
            append_dot(&mut when, purpose);
        }
        let account = [value(ask, "account"), value(claim, "account")]
            .into_iter()
            .find(|word| !word.is_empty())
            .unwrap_or("雑費");
        rows.space("approval-expense-about", "科目", account);
        rows.fields(
            &action["company_fields"],
            claim,
            &["purpose"],
            "approval-expense",
        );
        let note = value(ask, "note");
        if deciding && !note.is_empty() {
            rows.space("approval-expense-note", "审批备注", note);
        }
        rows.line(
            "approval-expense-next",
            tr(if !deciding {
                "批准后提交，再等能审核报销的人审批。"
            } else if ask["settle"] == "cash" {
                "批准后算已报销，记一张草稿传票（费用 / 現金），等记账的人确认。"
            } else if ask["settle"] == "payroll" {
                "批准后记一张草稿传票（费用 / 未払金），并计入申请人最近一张未确认的工资单，没有就等下一张。"
            } else if ask["approve"] == true {
                "批准后会记一张草稿传票（费用 / 未払金），等记账的人确认。"
            } else {
                "驳回后申请人会看到你的备注。"
            }),
        );
        return rows.company_parts(title, "approval-expense-when", when);
    }
    if id == COMPANY && path == "/company/invoices" {
        let ask = &request["body"];
        let yen = |amount: i64| s.hooks.decorators().company_yen(amount);
        let client = format!("{}{}", value(ask, "client"), value(ask, "honorific"));
        let items: Vec<&Value> = ask["items"].as_array().into_iter().flatten().collect();
        let mut when = value(ask, "issue").to_owned();
        let due = value(ask, "due");
        if !due.is_empty() {
            append_dot(&mut when, t("期限 {0}", &[due]));
        }
        let headline = value(ask, "title");
        if !headline.is_empty() {
            append_dot(&mut when, headline);
        }
        rows.fields(
            &action["company_fields"],
            ask,
            &["client", "honorific", "title"],
            "approval-invoice",
        );
        let (amounts, totals) = s.hooks.decorators().company_invoice_asked(&items);
        for (i, item) in items.iter().enumerate() {
            let quantity = match &item["quantity"] {
                Value::Null => "1".to_owned(),
                n => n.to_string(),
            };
            let rate = match item["tax_rate"].as_str().unwrap_or("standard_10") {
                "reduced_8" => "8%（轻减）",
                "exempt" => "非课税",
                _ => "10%",
            };
            rows.line(
                format!("approval-invoice-item-{i}"),
                format!(
                    "{} {quantity}{} × {} ({}) = {}",
                    value(item, "description"),
                    value(item, "unit"),
                    yen(item["unit_price"].as_i64().unwrap_or_default()),
                    tr(rate),
                    yen(amounts[i]),
                ),
            );
        }
        rows.line("approval-invoice-totals", totals);
        rows.line(
            "approval-invoice-next",
            tr("批准后存为草稿请款单；开具和发给客户都在公司页的请款单里由你来做。"),
        );
        return rows.company_parts(
            t("起草请款单：{0}", &[&client]),
            "approval-invoice-when",
            when,
        );
    }
    if id == COMPANY && matches!(path, "/company/journal" | "/company/imports") {
        let import = path == "/company/imports";
        // One receipt file may hold several vouchers; approving sends every one, so all show.
        let entries: Vec<&Value> = if import {
            request["body"]["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .collect()
        } else {
            vec![&request["body"]]
        };
        let ask = entries.first().copied().unwrap_or(&Value::Null);
        let tax_name = |rate: &str| s.hooks.decorators().company_tax_name(rate);
        let yen = |amount: i64| s.hooks.decorators().company_yen(amount);
        let debit = |entry: &Value| {
            entry["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|line| line["side"] != "credit")
                .filter_map(|line| line["amount"].as_i64())
                .fold(0, i64::saturating_add)
        };
        let total = |sum: i64| t("合计 {0} 日元", &[&yen(sum)]);
        let summary = |entry: &Value| format!("{} · {}", value(entry, "day"), total(debit(entry)));
        // Several vouchers: the heading counts and adds them, and each has its own line below.
        let several = entries.len() > 1;
        let about = [value(ask, "partner"), value(ask, "memo")]
            .into_iter()
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let draft = ask["status"] != "posted";
        let title = if several {
            t(
                "送交 {0} 张凭证复核：{1}",
                &[&entries.len().to_string(), value(&request["body"], "name")],
            )
        } else if import {
            t("送交凭证复核：{0}", &[value(&request["body"], "name")])
        } else {
            match (draft, about.is_empty()) {
                (true, true) => tr("存一张草稿传票"),
                (true, false) => t("存草稿传票：{0}", &[&about]),
                (false, true) => tr("记一张传票"),
                (false, false) => t("记账：{0}", &[&about]),
            }
        };
        let mut when = if several {
            total(
                entries
                    .iter()
                    .map(|e| debit(e))
                    .fold(0, i64::saturating_add),
            )
        } else {
            summary(ask)
        };
        if ask["opening"] == true {
            append_dot(&mut when, tr("期首残高"));
        }
        let form = &action["company_fields"];
        let mut i = 0;
        for (at, entry) in entries.iter().enumerate() {
            let prefix = if several {
                let key = format!("approval-journal-voucher-{at}");
                rows.line(key.clone(), summary(entry));
                key
            } else {
                "approval-journal".to_owned()
            };
            rows.fields(
                &form["header"],
                entry,
                if import { &[] } else { &["partner", "memo"] },
                &prefix,
            );
            for line in entry["lines"].as_array().into_iter().flatten() {
                let side = tr(if line["side"] == "credit" {
                    "贷方"
                } else {
                    "借方"
                });
                let mut said = format!(
                    "{side} {} {}",
                    value(line, "account"),
                    yen(line["amount"].as_i64().unwrap_or_default())
                );
                let rate = value(line, "tax_rate");
                if !rate.is_empty() {
                    said.push_str(&format!(" ({})", tr(tax_name(rate))));
                }
                let line_key = format!("approval-journal-line-{i}");
                rows.line(line_key.clone(), said);
                rows.fields(&form["line"], line, &[], &line_key);
                i += 1;
            }
        }
        rows.line(
            "approval-journal-next",
            tr(if import {
                "批准后放入导入复核，财务确认后才记账。"
            } else if draft {
                "批准后存为草稿，不进试算表；在公司页的账簿里确认后再记账。"
            } else {
                "批准后直接记入账簿。"
            }),
        );
        return rows.company_parts(title, "approval-journal-when", when);
    }
    if let Some((page, target, fields, values)) = company_record(action) {
        let detail = match target {
            Some(user) if page == "人员档案" => {
                let name = request["body"]["about"]["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(user);
                format!("{} {name}", tr("修改"))
            }
            Some(id) => format!("{} #{id}", tr("修改")),
            None => tr("新增"),
        };
        for field in fields.as_array().into_iter().flatten() {
            let (Some(key), Some(name)) = (field["key"].as_str(), field_label(field)) else {
                continue;
            };
            let uses_default = matches!(
                (page, key),
                ("合同管理", "category") | ("小口現金", "deposit_credit_account" | "tax_category")
            );
            let default_on_create = target.is_none()
                && (matches!((page, key), ("合同管理", "category"))
                    || page == "小口現金"
                        && key == "tax_category"
                        && values["amount"].as_i64().is_some_and(|amount| amount < 0)
                        && values["employee_withholding_amount"].is_null());
            let words = match values.get(key) {
                Some(Value::Null) => tr(if uses_default { "默认" } else { "清空" }),
                Some(Value::String(words)) if words.trim().is_empty() => {
                    tr(if uses_default { "默认" } else { "清空" })
                }
                Some(Value::String(words)) => words.clone(),
                Some(Value::Number(number)) => number.to_string(),
                Some(Value::Bool(enabled)) => tr(if *enabled { "开启" } else { "关" }),
                None if default_on_create => tr("默认"),
                _ => continue,
            };
            rows.space(format!("approval-company-field-{key}"), name, words);
        }
        if !company_record_ready(fields, values) {
            rows.unavailable("approval-company-unavailable", "内容");
        }
        return rows.company_parts(tr(page), "approval-company-record", detail);
    }
    if id == COMPANY && path == "/company/attendance/clock" {
        let title = match request["body"]["action"].as_str() {
            Some("out") => "下班打卡",
            Some("break_start") => "开始休息",
            Some("break_end") => "结束休息",
            _ => "上班打卡",
        };
        return rows.company_parts(
            tr(title),
            "approval-company-when",
            tr("批准的那一刻记为打卡时间"),
        );
    }
    if id == REPORT {
        rows.push(report(&request["body"], k));
        return rows.icon_parts(
            &super::super::icons::PAW,
            tr("问题报告"),
            Some(label("report.genmubot.com", k).key("approval-target")),
        );
    }
    let is_letter =
        id == "mail" && method == "POST" && (path.ends_with("/send") || path.ends_with("/drafts"));
    let change = (id == "mail").then(|| mail_change(s, action)).flatten();
    // Of the Gmail requests that carry a letter only a send is known for what it does. Any
    // other (an import, which can add calendar events too) keeps its place and query in view.
    let gmail_send = action.get("gmail_preview").is_some()
        && method == "POST"
        && path.ends_with("/messages/send");
    let title = if is_letter {
        tr(if path.ends_with("/drafts") {
            "替换草稿"
        } else {
            "发邮件"
        })
    } else if gmail_send {
        tr("发邮件")
    } else if let Some(change) = &change {
        change.title.clone()
    } else if name.is_empty() {
        tr("需要你的批准")
    } else {
        name.to_owned()
    };
    // A letter or a change says in words what it does; its path is a mailbox's inner name.
    let summed_up = is_letter || gmail_send || change.is_some();
    let detail = if summed_up {
        (!name.is_empty()).then(|| label(name, k).key("approval-target"))
    } else {
        Some(label(doing(method, path), k).key("approval-target"))
    };
    if editing(s, value(action, "id")) && can_edit(action) {
        rows.push(editor(s, action, k));
        return rows.brand_parts(id, title, detail);
    }
    let omit = if is_letter {
        rows.push(letter(s, request, action["status"] == "pending", k));
        // Which letter goes along, with its mailbox and folder.
        if let Some(original) = change {
            rows.push(original.view(k));
        }
        &[
            "subject",
            "to",
            "cc",
            "text",
            "draft",
            "reply_to",
            "in_reply_to",
            "forward",
            "files",
        ][..]
    } else if let Some(change) = change {
        rows.push(change.view(k));
        &["seen", "flagged", "move_to"][..]
    } else if let Some(preview) = action.get("gmail_preview") {
        if preview.is_object() {
            rows.push(gmail(preview, k));
        } else {
            rows.unavailable("approval-gmail-unavailable", "邮件正文");
        }
        &["raw"][..]
    } else {
        &[][..]
    };
    // A letter's or a change's folder is in the words already.
    rows.extend(asked(request, gmail_send || !summed_up, omit, k));
    rows.brand_parts(id, title, detail)
}

fn heading(value: String, k: &Kit) -> El {
    text(value)
        .font(font(k, 13.0, 600.0))
        .color(k.c.text_base)
        .wrap_anywhere()
        .key("approval-title")
}

fn ssh_command_key(id: &str) -> String {
    format!("ssh-import-command-{id}")
}

fn caption(action: &Value) -> String {
    tr(if computer(action).is_some() {
        "允许一小时"
    } else if action["connector"] == PERMISSION {
        "允许一次"
    } else if action["connector"] == REPORT {
        "发送"
    } else if is_ssh_import(action) {
        "导入并测试连接"
    } else {
        "批准执行"
    })
}

/// Reject on the left, approve on the right, after the facts that bind them. `standing` offers
/// Always allow too, where the chat that raised the action is open to check it against.
pub(super) fn buttons(
    s: &State,
    action: &Value,
    id: &str,
    hash: &str,
    standing: bool,
    k: &Kit,
) -> Vec<El> {
    if action["can_decide"] == false {
        return Vec::new();
    }
    let disabled = !s.ready || s.busy;
    let expired = is_expired(action);
    if editing(s, id) && can_edit(action) {
        return edit_buttons(s, action, id, hash, disabled, k);
    }
    let mut choices = vec![decision(
        format!("reject-{id}"),
        tr(if action["connector"] == REPORT {
            "不发送"
        } else {
            "拒绝"
        }),
        ButtonVariant::Neutral,
        disabled,
        Action::Approve {
            bot: action["bot_id"].as_str().unwrap_or_default().into(),
            id: id.into(),
            payload_hash: hash.into(),
            allow: false,
        },
        k,
    )];
    if standing && crate::presentation::can_keep_grant(action) {
        let permission = action["connector"] == PERMISSION;
        // An engine's step can be let through for the rest of this conversation, as in the
        // Claude Code and Codex apps.
        if permission {
            choices.push(decision(
                format!("approve-thread-{id}"),
                tr("这个对话都允许"),
                ButtonVariant::Neutral,
                disabled || expired,
                Action::ApproveAlways {
                    id: id.into(),
                    payload_hash: hash.into(),
                    thread: true,
                },
                k,
            ));
        }
        choices.push(decision(
            format!("approve-always-{id}"),
            tr("总是允许"),
            ButtonVariant::Neutral,
            disabled || expired,
            Action::ApproveAlways {
                id: id.into(),
                payload_hash: hash.into(),
                thread: false,
            },
            k,
        ));
    }
    let request = &action["request"];
    let letter = action["connector"] == "mail"
        && request["method"] == "POST"
        && request["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("/send") || path.ends_with("/drafts"))
        // The panel writes no forwards, and these files are on the primary, not where the owner
        // may be editing: such a letter is approved or declined as it is.
        && request["body"]["forward"].is_null()
        && request["body"]["files"].is_null();
    if letter {
        let (request, approval, payload_hash) = (request.clone(), id.to_owned(), hash.to_owned());
        choices.push(
            crate::theme::Button::new(tr("修改"))
                .variant(ButtonVariant::Neutral)
                .disabled(disabled)
                .on_press(move |s: &mut State| {
                    if s.ready
                        && !s.busy
                        && let Some((island, draft)) =
                            super::super::mail::prepare_take_letter(s, &request)
                    {
                        s.dispatch(Action::TakeMailApproval {
                            id: approval.clone(),
                            payload_hash: payload_hash.clone(),
                            island,
                            draft,
                        });
                    }
                })
                .build(k)
                .key(format!("edit-letter-{id}")),
        );
    } else if can_edit(action) {
        // Every other write changes in place on the card, then runs as changed.
        let (start, action) = (editing_key(id), action.clone());
        choices.push(
            crate::theme::Button::new(tr("修改"))
                .variant(ButtonVariant::Neutral)
                .disabled(disabled)
                .on_press(move |s: &mut State| {
                    for (at, _, was) in leaves(&action["request"]) {
                        if editable(&action, &at, &was) {
                            *s.edit_mut(&format!("{start}{at}")) = rune::TextEdit::new(typed(&was));
                        }
                    }
                    s.edits.insert(start.clone(), rune::TextEdit::default());
                })
                .build(k)
                .key(format!("edit-{id}")),
        );
    }
    choices.push(decision(
        format!("approve-{id}"),
        caption(action),
        ButtonVariant::Submit,
        disabled || expired || !approve_ready(action),
        if is_ssh_import(action) && s.edits.contains_key(&ssh_command_key(id)) {
            Action::ApproveSshImport {
                bot: value(action, "bot_id").into(),
                id: id.into(),
                payload_hash: hash.into(),
            }
        } else {
            Action::Approve {
                bot: value(action, "bot_id").into(),
                id: id.into(),
                // A company record can only be approved by a client that shows its changes.
                payload_hash: if company_record(action).is_some() {
                    format!("company-record:{hash}")
                } else {
                    hash.into()
                },
                allow: true,
            }
        },
        k,
    ));
    choices
}

fn edit_buttons(
    s: &State,
    action: &Value,
    id: &str,
    hash: &str,
    disabled: bool,
    k: &Kit,
) -> Vec<El> {
    let prefix = editing_key(id);
    let close = move |s: &mut State| {
        s.edits
            .retain(|key, _| key != &prefix && !key.starts_with(&format!("{prefix}/")));
    };
    let cancel = close.clone();
    let (bot, approval, payload_hash) = (
        value(action, "bot_id").to_owned(),
        id.to_owned(),
        hash.to_owned(),
    );
    let ready = changes(s, action, id).is_some();
    let action = action.clone();
    vec![
        crate::theme::Button::new(tr("取消"))
            .variant(ButtonVariant::Ghost)
            .disabled(disabled)
            .on_press(cancel)
            .build(k)
            .key(format!("edit-cancel-{id}")),
        crate::theme::Button::new(tr("保存并批准"))
            .variant(ButtonVariant::Submit)
            .disabled(disabled || is_expired(&action) || !ready)
            .on_press(move |s: &mut State| {
                let Some(changes) = changes(s, &action, &approval).filter(|_| s.ready && !s.busy)
                else {
                    return;
                };
                // Nothing changed is a plain yes, so nothing records an edit that was not made.
                s.dispatch(if changes.is_empty() {
                    Action::Approve {
                        bot: bot.clone(),
                        id: approval.clone(),
                        payload_hash: payload_hash.clone(),
                        allow: true,
                    }
                } else {
                    Action::ApproveEdited {
                        bot: bot.clone(),
                        id: approval.clone(),
                        payload_hash: payload_hash.clone(),
                        changes: Value::Array(changes),
                    }
                });
                close(s);
            })
            .build(k)
            .key(format!("edit-approve-{id}")),
    ]
}

fn decision(
    key: String,
    label: String,
    variant: ButtonVariant,
    disabled: bool,
    action: Action,
    k: &Kit,
) -> El {
    crate::theme::Button::new(label)
        .variant(variant)
        .disabled(disabled)
        .on_press(move |s: &mut State| {
            if s.ready && !s.busy {
                s.dispatch(action.clone());
            }
        })
        .build(k)
        .key(key)
}

pub(super) fn rule_preview(s: &State, action: &Value, k: &Kit) -> Option<El> {
    if action["status"] != "pending" || action["connector"] != PERMISSION {
        return None;
    }
    let rule = action["request"]["body"]["rule"].as_str()?.trim();
    if rule.is_empty() {
        return None;
    }
    let preview = text(t("授权规则：{0}", &[rule]))
        .key("approval-rule-preview")
        .font(font(k, 12.0, 400.0).mono())
        .color(k.c.text_muted)
        .wrap_anywhere();
    if s.developer {
        return Some(preview);
    }
    let id = action["id"].as_str().unwrap_or("permission");
    let flag = format!("approval-tech-open-{id}");
    let open = s.edits.contains_key(&flag);
    let toggle_flag = flag.clone();
    Some(
        col()
            .w_full()
            .gap(4.0)
            .child(
                super::super::quiet_disclosure(
                    k,
                    format!("approval-tech-{id}"),
                    tr("技术详情"),
                    open,
                )
                .on_press(move |s: &mut State| {
                    if s.edits.remove(&toggle_flag).is_none() {
                        s.edits
                            .insert(toggle_flag.clone(), rune::TextEdit::default());
                    }
                }),
            )
            .children(open.then_some(preview)),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExpiryTone {
    Normal,
    Warning,
    Danger,
}

pub(crate) fn is_expired(action: &Value) -> bool {
    action["expires_at"]
        .as_i64()
        .is_some_and(|expires_at| expires_at <= chrono::Utc::now().timestamp())
}

pub(super) fn expiry_display(expires_at: i64, now: i64) -> Option<(String, ExpiryTone)> {
    let time = chrono::DateTime::from_timestamp(expires_at, 0)?;
    let remaining = expires_at.saturating_sub(now);
    if remaining <= 0 {
        return Some((tr("已过期"), ExpiryTone::Danger));
    }
    if remaining >= 24 * 3600 {
        let formatted = time
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        return Some((t("{0} 前有效", &[&formatted]), ExpiryTone::Normal));
    }
    if remaining <= 60 {
        return Some((tr("即将过期"), ExpiryTone::Danger));
    }
    if remaining < 3600 {
        let minutes = (remaining / 60).max(1);
        let tone = if remaining < 5 * 60 {
            ExpiryTone::Danger
        } else if remaining < 15 * 60 {
            ExpiryTone::Warning
        } else {
            ExpiryTone::Normal
        };
        return Some((t("剩余 {0} 分钟", &[&minutes.to_string()]), tone));
    }
    let hours = remaining / 3600;
    let minutes = (remaining % 3600) / 60;
    Some((
        t(
            "剩余 {0} 小时 {1} 分钟",
            &[&hours.to_string(), &minutes.to_string()],
        ),
        ExpiryTone::Normal,
    ))
}

pub(super) fn expiry(action: &Value, k: &Kit) -> Option<El> {
    let expires_at = action["expires_at"].as_i64()?;
    let now = chrono::Utc::now().timestamp();
    let (words, tone) = expiry_display(expires_at, now)?;
    let note = match tone {
        ExpiryTone::Normal => super::super::action_card::shelf_note(words, true, k),
        ExpiryTone::Warning => text(words)
            .font(font(k, 12.0, 500.0))
            .color(k.c.warning.fg)
            .wrap_anywhere(),
        ExpiryTone::Danger => text(words)
            .font(font(k, 12.0, 500.0))
            .color(crate::theme::danger(k))
            .wrap_anywhere(),
    };
    Some(note.key("approval-expiry").grow(1.0))
}

/// The shelf once decided (its mark, then its words) and, when it failed, the error to read.
pub(super) fn outcome(action: &Value, k: &Kit) -> (El, Option<El>) {
    let status = value(action, "status");
    let shown = ended(action);
    let error = action["error"]
        .as_str()
        .filter(|_| matches!(status, "failed" | "unknown"))
        .map(|error| super::super::notice::danger(k, error).key("approval-error"));
    (
        super::super::action_card::outcome(
            tr(shown),
            super::super::action_card::Ending::of(status),
            k,
        ),
        error,
    )
}

/// How a decided action ended, in the card's words.
pub(in crate::view) fn ended(action: &Value) -> &str {
    let status = value(action, "status");
    let report = action["connector"] == REPORT;
    let deploy = action["connector"] == SSH_DEPLOY && action["request"]["method"] == "DEPLOY";
    let import = is_ssh_import(action);
    match status {
        "approved" if report => "正在发送",
        "executed" if report => "已发送",
        "rejected" if report => "没有发送",
        "failed" if report => "发送失败",
        "approved" if deploy => "正在部署",
        "executed" if deploy => "已部署",
        "failed" if deploy => "部署失败",
        "approved" if import => "正在测试连接",
        "executed" if import => "连接已保存",
        "approved" => "正在执行",
        "executed" if matches!(value(action, "connector"), "computer" | PERMISSION) => "已允许",
        "executed" => "已执行",
        "rejected" | "denied" => "已拒绝",
        "cancelled" => "已取消",
        "expired" => "已过期，没有执行",
        "failed" => "执行失败",
        "unknown" => "结果未知：可能已经生效，先去对方服务确认",
        _ => status,
    }
}

/// A change to the member's own company records: the server's `bot_tools::company::CONNECTOR`.
const COMPANY: &str = "company";

const COMPANY_SPACE: &str = "company-space";

/// An engine's step beyond its tier: the server's `approvals::permission::CONNECTOR`.
const PERMISSION: &str = "permission";

/// The cat's problem report: the server's `report::CONNECTOR`.
const REPORT: &str = "report";

/// An SSH operation on a registered team Bot target.
const SSH_DEPLOY: &str = "ssh-deploy";

fn is_ssh_import(action: &Value) -> bool {
    let request = &action["request"];
    action["connector"] == SSH_DEPLOY
        && request["method"] == "SSH"
        && request["path"] == "/ssh/import"
}

struct SshImport<'a> {
    target: &'a str,
    address: String,
    user: &'a str,
    workspace: &'a str,
    host_fingerprint: &'a str,
}

fn ssh_import(action: &Value) -> Option<SshImport<'_>> {
    if !is_ssh_import(action) {
        return None;
    }
    let body = &action["request"]["body"];
    let address = crate::model::deployment_address(body)?;
    let host_fingerprint = shown(body, "host_fingerprint")?;
    let digest = host_fingerprint.strip_prefix("SHA256:")?;
    if address.contains("[redacted]")
        || digest.len() != 43
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
    {
        return None;
    }
    Some(SshImport {
        target: shown(body, "target")?,
        address,
        user: shown(body, "user")?,
        workspace: shown(body, "workspace")?,
        host_fingerprint,
    })
}

fn shown<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key]
        .as_str()
        .filter(|text| !text.is_empty() && !text.contains("[redacted]"))
}

fn ssh_operation(action: &Value) -> Option<(&str, String, &str, &Value)> {
    let request = &action["request"];
    if request["method"] != "SSH" || request["path"] != "/ssh" {
        return None;
    }
    let body = &request["body"];
    let name = shown(body, "target")?;
    let user = shown(body, "user")?;
    let address = crate::model::deployment_address(body)?;
    let operation = &body["request"];
    match operation["operation"].as_str()? {
        "command" => {
            shown(operation, "command")?;
        }
        "upload" => {
            shown(operation, "workspace")?;
            shown(operation, "remote")?;
            if !operation["replace"].is_null() {
                shown(operation, "replace")?;
            }
            shown(body, "file_sha256").filter(|digest| {
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
            })?;
        }
        _ => return None,
    }
    (!address.contains("[redacted]")).then_some((name, address, user, operation))
}

fn deployment(action: &Value) -> Option<(&str, String, &str, &str)> {
    let request = &action["request"];
    if request["method"] != "DEPLOY" || request["path"] != "/deploy" {
        return None;
    }
    let target = &request["body"];
    let address = crate::model::deployment_address(target)?;
    let (name, user) = (shown(target, "target")?, shown(target, "user")?);
    let commit = target["commit"].as_str().filter(|commit| {
        matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
    })?;
    (!address.contains("[redacted]")).then_some((name, address, user, commit))
}

/// Every field that goes, named or not, so the card is the whole report.
fn report(body: &Value, k: &Kit) -> El {
    let facts = ["version", "os", "language"]
        .into_iter()
        .map(|key| value(body, key))
        .filter(|fact| !fact.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let mut rows = DetailRows::new(k);
    rows.copy("approval-report-summary", value(body, "summary"));
    rows.line("approval-report-facts", facts);
    let named = ["steps", "expected", "actual", "error"];
    let fields = body.as_object();
    let rest = fields.into_iter().flatten().map(|(key, _)| key.as_str());
    let rest = rest.filter(|key| {
        !named.contains(key) && !["summary", "version", "os", "language"].contains(key)
    });
    for key in named.into_iter().chain(rest) {
        let Some(field) = body.get(key) else {
            continue;
        };
        let name = match key {
            "steps" => tr("做了什么"),
            "expected" => tr("本来该怎样"),
            "actual" => tr("实际怎样"),
            "error" => tr("报错"),
            other => other.to_owned(),
        };
        // Like everything on an approval, in words: nested fields a line each.
        let mut lines = Vec::new();
        super::approvals::rows("", field, 0, &mut lines);
        let shown = lines
            .into_iter()
            .map(|(depth, name, said)| {
                format!("{}{}", "　".repeat(depth), format!("{name} {said}").trim())
            })
            .collect::<Vec<_>>()
            .join("\n");
        rows.push(label(name, k));
        rows.copy(format!("approval-report-{key}"), shown);
    }
    rows.card("approval-report")
}

fn people(value: &Value) -> String {
    if let Some(single) = value.as_str() {
        single.to_owned()
    } else {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn letter(s: &State, request: &Value, pending: bool, k: &Kit) -> El {
    let body = &request["body"];
    let island = value(request, "path")
        .trim_matches('/')
        .split('/')
        .next()
        .unwrap_or_default();
    let mailbox = s.mail.boxes.get(island);
    let live = mailbox.filter(|b| !b.needs_refresh && !b.relogin);
    let status = live.and_then(|b| b.status.as_ref());
    let read = s
        .mail
        .session
        .filter(|session| s.backend_session == Some(*session))
        .filter(|_| pending && s.ready && !island.is_empty())
        .filter(|_| mailbox.is_none_or(|b| !b.relogin && (b.status.is_none() || b.needs_refresh)))
        .map(|session| Scope {
            session,
            island: island.into(),
            address: mailbox.and_then(|b| b.status.as_ref()?.address.clone()),
            folder: "INBOX".into(),
            revision: mailbox.map(|b| b.revision).unwrap_or(1),
        });
    let sender = status
        .and_then(|status| status.address.as_deref())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            tr(if read.is_some() {
                "正在读取"
            } else if status.is_some() {
                "未登录"
            } else {
                "邮箱尚未打开。"
            })
        });
    let sender = label(format!("{} · {sender}", tr("发件人")), k).key("approval-mail-sender");
    let sender = if let Some(scope) = read {
        col()
            .w_full()
            .key(format!("approval-mail-sender-read-{scope:?}"))
            .child(sender)
            .on_drawn_layout_tx(move |s: &mut State, _, tx| {
                tx.live_only();
                s.mail.read_approval(scope.clone(), None);
            })
    } else {
        sender
    };
    let forward = body.get("forward").is_some_and(|id| !id.is_null());
    let subject = body["subject"]
        .as_str()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        // The server titles it "Fwd: " and the original's subject.
        .unwrap_or_else(|| {
            tr(if forward {
                "转发的邮件"
            } else {
                "（无主题）"
            })
        });
    let mut recipients = t("发给 {0}", &[&people(&body["to"])]);
    let cc = people(&body["cc"]);
    if !cc.is_empty() {
        recipients.push_str(&t("，抄送 {0}", &[&cc]));
    }
    let mut rows = DetailRows::new(k);
    rows.copy("approval-mail-subject", subject);
    rows.push(sender);
    rows.line("approval-mail-recipients", recipients);
    let folders = live.map(|b| b.folders.as_slice()).unwrap_or_default();
    let reply = if let Some(id) = body["reply_to"].as_str().filter(|id| !id.is_empty()) {
        let folder = request["query"]["folder"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("INBOX");
        Some(mail_target(
            live,
            Some(folder),
            &folder_name(folder, folders),
            id,
        ))
    } else {
        body["in_reply_to"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    };
    if let Some(reply) = reply {
        rows.dot("approval-mail-reply-target", "回复", reply);
    }
    if let Some(id) = body["draft"].as_str().filter(|id| !id.is_empty()) {
        let folder = live.and_then(|b| b.named("drafts"));
        let target = mail_target(live, folder, &tr("草稿箱"), id);
        rows.dot("approval-mail-draft-target", "替换草稿", target);
        rows.line(
            "approval-mail-replaces-draft",
            tr("完成后，草稿箱里原来那份草稿会删掉"),
        );
    }
    let (plain, quote) = crate::view::mail::split_quote(value(body, "text"));
    if !plain.is_empty() {
        rows.push(copy(plain, k));
    }
    if !quote.is_empty() {
        rows.push(label(quote, k));
    }
    if forward {
        rows.line(
            "approval-mail-forward",
            tr("原来那封邮件和它的附件会附在后面"),
        );
    }
    // Every file by its full path: these leave this computer once approved.
    for (i, path) in body["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .enumerate()
    {
        rows.line(format!("approval-mail-file-{i}"), t("附件：{0}", &[path]));
    }
    rows.card("approval-mail-message")
}

fn mail_target(mailbox: Option<&Mailbox>, folder: Option<&str>, name: &str, id: &str) -> String {
    let subject = mailbox
        .filter(|b| folder == Some(b.folder.as_str()))
        .and_then(Mailbox::page)
        .and_then(|page| page.list.iter().find(|message| message.id == id))
        .and_then(|message| message.subject.as_deref())
        .filter(|subject| !subject.is_empty());
    match subject {
        Some(subject) => format!("{name} · #{id} · {subject}"),
        None => format!("{name} · #{id}"),
    }
}

struct MailChange {
    title: String,
    address: String,
    folder: String,
    count: usize,
    letters: Vec<(String, Option<String>)>,
    /// What the card still has to read while pending.
    reads: Vec<(Scope, Option<String>)>,
}

impl MailChange {
    fn view(self, k: &Kit) -> El {
        let mut account = label(format!("{} · {}", self.address, self.folder), k);
        if !self.reads.is_empty() {
            let reads = self.reads;
            // Drawn-layout callbacks only run for a new node or a changed rect.
            // A new mailbox scope must read even when this card has not moved.
            account = account
                .key(format!("approval-mail-read-{reads:?}"))
                .on_drawn_layout_tx(move |s: &mut State, _, tx| {
                    tx.live_only();
                    for (scope, ids) in &reads {
                        s.mail.read_approval(scope.clone(), ids.clone());
                    }
                });
        }
        let mut body = col()
            .w_full()
            .gap(5.0)
            .key("approval-mail-change")
            .child(account);
        if self.letters.is_empty() {
            body = body.child(label(t("{0} 封邮件", &[&self.count.to_string()]), k));
        }
        for (subject, from) in self.letters {
            body = body.child(copy(subject, k));
            if let Some(from) = from {
                body = body.child(label(from, k));
            }
        }
        body
    }
}

fn mail_change(s: &State, action: &Value) -> Option<MailChange> {
    let request = &action["request"];
    let method = value(request, "method");
    let mut path = request["path"].as_str()?.trim_matches('/').split('/');
    let island = path.next()?;
    let joined = match method {
        "PATCH" | "DELETE" => {
            if path.next()? != "messages" {
                return None;
            }
            path.next()?
        }
        // A forward sends that letter on: shown, and read, as a change shows what it touches.
        "POST" => request["body"]["forward"].as_str()?,
        _ => return None,
    };
    let ids = joined
        .split(',')
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>();
    if (method != "POST" && path.next().is_some()) || ids.is_empty() {
        return None;
    }
    let folder = request["query"]["folder"]
        .as_str()
        .filter(|name| !name.is_empty())
        .unwrap_or("INBOX");
    let pending = action["status"] == "pending";
    let base = format!("/mail/{}", crate::mail_operations::encode(island));
    let folders_path = format!("{base}/folders");
    let letters_path = format!(
        "{base}/messages?folder={}&ids={}",
        crate::mail_operations::encode(folder),
        crate::mail_operations::encode(joined)
    );
    let mailbox = s.mail.boxes.get(island);
    let scope = s
        .mail
        .session
        .filter(|session| s.backend_session == Some(*session))
        .map(|session| Scope {
            session,
            island: island.into(),
            address: mailbox.and_then(|b| b.status.as_ref()?.address.clone()),
            folder: folder.into(),
            revision: mailbox.map(|b| b.revision).unwrap_or(1),
        });
    let fetched = |path: &str| {
        let (asked, value) = mailbox?.approval_reads.get(path)?;
        scope.as_ref().filter(|scope| {
            asked.session == scope.session
                && asked.address == scope.address
                && asked.revision == scope.revision
        })?;
        value.as_ref()
    };
    let fetched_folders = fetched(&folders_path)
        .and_then(|value| serde_json::from_value::<Vec<Folder>>(value.clone()).ok());
    let folders = mailbox
        .map(|mailbox| mailbox.folders.clone())
        .filter(|folders| !folders.is_empty())
        .or(fetched_folders)
        .unwrap_or_default();
    let fetched = fetched(&letters_path);
    let address = mailbox
        .and_then(|mailbox| mailbox.status.as_ref()?.address.as_deref())
        .or_else(|| fetched?["address"].as_str())
        .or_else(|| {
            s.islands
                .iter()
                .find(|entry| entry["id"] == island)?
                .get("name")?
                .as_str()
        })
        .unwrap_or(island)
        .to_owned();
    let body = &request["body"];
    let title = if method == "POST" {
        tr("发邮件")
    } else if method == "DELETE" {
        let trash = folders
            .iter()
            .find(|entry| entry.role.as_deref() == Some("trash"));
        tr(
            if !folders.is_empty() && trash.is_none_or(|trash| trash.name == folder) {
                "彻底删除"
            } else {
                "删除"
            },
        )
    } else {
        let mut changes = Vec::new();
        if let Some(seen) = body["seen"].as_bool() {
            changes.push(tr(if seen { "标为已读" } else { "标为未读" }));
        }
        if let Some(flagged) = body["flagged"].as_bool() {
            changes.push(tr(if flagged { "加星标" } else { "取消星标" }));
        }
        if let Some(to) = body["move_to"].as_str().filter(|to| !to.is_empty()) {
            changes.push(t("移到「{0}」", &[&folder_name(to, &folders)]));
        }
        if changes.is_empty() {
            tr("修改邮件")
        } else {
            changes.join(" · ")
        }
    };
    let subject = |subject: Option<&str>| {
        subject
            .filter(|subject| !subject.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| tr("（无主题）"))
    };
    let cached = mailbox
        .filter(|mailbox| mailbox.folder == folder)
        .and_then(|mailbox| mailbox.pages.get(&mailbox.key()));
    let mut letters = Vec::new();
    for id in &ids {
        if let Some(message) = cached.and_then(|page| page.list.iter().find(|m| m.id == *id)) {
            letters.push((subject(message.subject.as_deref()), message.from.clone()));
        } else if let Some(message) = fetched
            .and_then(|value| value["messages"].as_array())
            .and_then(|list| list.iter().find(|m| m["id"] == *id))
        {
            letters.push((
                subject(message["subject"].as_str()),
                message["from"].as_str().map(str::to_owned),
            ));
        }
    }
    let mut reads = Vec::new();
    if pending
        && s.ready
        && let Some(scope) = scope
    {
        if scope.address.is_none() {
            reads.push((scope, None));
        } else {
            if folders.is_empty() {
                reads.push((scope.clone(), None));
            }
            if letters.len() < ids.len() && fetched.is_none() {
                reads.push((scope, Some(joined.into())));
            }
        }
    }
    Some(MailChange {
        title,
        address,
        folder: folder_name(folder, &folders),
        count: ids.len(),
        letters,
        reads,
    })
}

fn folder_name(name: &str, folders: &[Folder]) -> String {
    if name == "INBOX" {
        return tr(role_name("inbox"));
    }
    let found = folders.iter().find(|folder| folder.name == name);
    if let Some(role) = found.and_then(|folder| folder.role.as_deref()) {
        return tr(role_name(role));
    }
    let label = found.map(|folder| folder.label.as_str()).unwrap_or(name);
    label.trim_start_matches("[Gmail]/").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail_operations::{MailAction, MailStatus, Page, Summary};
    use rune::{Cx, Env, Runtime};
    use serde_json::json;

    fn view(s: &State, _: &mut Cx<State>) -> El {
        super::super::action_card(s, &s.messages[0], &crate::theme::kit(false))
    }

    fn runtime(action: Value) -> Runtime<State> {
        runtime_in(State::default(), action)
    }

    fn runtime_in(mut state: State, action: Value) -> Runtime<State> {
        state.ready = true;
        state.fixture = true;
        state.boot["connectors"] = json!([{"id":"notion","name":"Notion"}]);
        state.messages = vec![json!({"role":"approval","action":action})];
        let mut rt = Runtime::new(state, view, (720.0, 840.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn company_space_approval_shows_the_move_target_without_an_editor() {
        let action = json!({
            "id":"a","connector":COMPANY_SPACE,"status":"pending","can_decide":true,
            "can_keep_grant":false,"payload_hash":"hash",
            "request":{"method":"POST","path":"/space/move",
                "body":{"path":"Drafts/notes.md","to":"Published","name":"notes-v2.md"}}
        });
        assert!(!can_edit(&action));
        let visible: Vec<_> = runtime(action)
            .elements()
            .into_iter()
            .filter_map(|element| element.text.clone())
            .collect();
        assert!(visible.iter().any(|line| line == "Drafts/notes.md"));
        assert!(visible.iter().any(|line| line.contains("Published")));
        assert!(visible.iter().any(|line| line.contains("notes-v2.md")));
    }

    /// A letter's source as the projection hands it to the card.
    fn decoded(raw: &str) -> Value {
        crate::fixtures::gmail_preview(raw)
    }

    /// Every piece of text inside the element keyed `key`, top to bottom.
    fn words(rt: &Runtime<State>, key: &str) -> Vec<String> {
        let all = rt.elements();
        let [x, y, w, h] = all
            .iter()
            .find(|item| item.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        all.iter()
            .filter(|item| {
                let [ix, iy, ..] = item.rect;
                ix >= x && ix <= x + w && iy >= y && iy <= y + h
            })
            .filter_map(|item| item.text.clone())
            .filter(|said| !said.is_empty())
            .collect()
    }

    #[test]
    fn a_deployment_approval_shows_only_the_authorized_target_and_commit() {
        let commit = "aa915dae4986d476a633d34da99e9c3c8ab5c936";
        let action = json!({
            "id":"a", "connector":"ssh-deploy", "status":"pending", "payload_hash":"h",
            "initiator":"田中",
            "request":{"method":"DEPLOY","path":"/deploy","body":{
                "target":"Tokyo production","host":"test.example","port":2222,"user":"deploy","commit":commit,
                "key_id":"key-private-id","host_key":"host-public-key","script":"/srv/wiki/deploy"
            }}
        });
        let rt = runtime(action.clone());
        let texts = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.clone())
            .collect::<Vec<_>>();
        for shown in [
            "SSH 部署",
            "Tokyo production",
            "test.example:2222",
            "田中",
            "deploy",
            commit,
        ] {
            assert!(texts.iter().any(|text| text.contains(shown)), "{shown}");
        }
        for hidden in ["key-private-id", "host-public-key", "/srv/wiki/deploy"] {
            assert!(!texts.iter().any(|text| text.contains(hidden)), "{hidden}");
        }
        assert!(approve_ready(&action));
        assert!(!can_edit(&action));
        assert!(!crate::presentation::can_keep_grant(&action));
        for field in ["target", "commit"] {
            let mut incomplete = action.clone();
            incomplete["request"]["body"][field] = Value::Null;
            assert!(!approve_ready(&incomplete));
        }
    }

    #[test]
    fn a_team_custom_approval_names_the_service_and_only_offers_decisions_to_admins() {
        let mut stored = json!({
            "id":"a","bot_id":"company-bot","task_id":"t","connector":"custom-build",
            "connector_name":"Build tools","admin_only":true,"status":"pending",
            "payload_hash":"h","why":{"reason":"team_custom"},
            "standing":true,"can_keep_grant":false,
            "request":{"method":"TOOL","path":"/check","body":{}}
        });
        let note = t_server("团队自定义连接器的每次操作都需要管理员批准。");
        for role in ["member", "head", "admin"] {
            stored["can_decide"] = json!(role == "admin");
            let action = crate::presentation::waiting(&json!([stored]))
                .pop()
                .unwrap();
            let rt = runtime(action);
            let words: Vec<_> = rt
                .elements()
                .iter()
                .filter_map(|e| e.text.clone())
                .collect();
            assert!(words.iter().any(|text| text == "Build tools"), "{role}");
            assert!(words.iter().any(|text| text == &note), "{role}");
            assert!(rt.find("approval-not-theirs-a").is_none(), "{role}");
            assert_eq!(rt.find("approve-a").is_some(), role == "admin", "{role}");
            assert!(rt.find("approve-always-a").is_none(), "{role}");
        }
    }

    #[test]
    fn a_production_ssh_card_keeps_its_admin_policy_after_projection() {
        let mut stored = json!({
            "id":"a","bot_id":"company-bot","task_id":"t","connector":"ssh-deploy",
            "admin_only":true,"status":"pending","payload_hash":"h","why":{"reason":"production_ssh"},
            "request":{"method":"SSH","path":"/ssh","body":{
                "target":"Site","host":"site.invalid","port":22,"user":"deploy",
                "request":{"operation":"command","command":"pwd"}
            }}
        });
        let note = t_server("正式环境的 SSH 命令和 SFTP 上传需要管理员批准。");
        for role in ["member", "head", "admin"] {
            stored["can_decide"] = json!(role == "admin");
            let action = crate::presentation::waiting(&json!([stored]))
                .pop()
                .unwrap();
            let rt = runtime(action);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(&note)),
                "{role}"
            );
            assert!(rt.find("approval-not-theirs-a").is_none(), "{role}");
            assert_eq!(rt.find("approve-a").is_some(), role == "admin", "{role}");
        }
    }

    #[test]
    fn an_ssh_upload_approval_shows_which_file_and_where() {
        let digest = "a".repeat(64);
        let action = json!({
            "id":"a","connector":"ssh-deploy","status":"pending","payload_hash":"h",
            "initiator":"田中",
            "request":{"method":"SSH","path":"/ssh","body":{
                "target":"QA","host":"test.example.invalid","port":2222,"user":"qa",
                "file_sha256":digest,
                "request":{
                    "operation":"upload","remote":"/qa/draft.txt","workspace":"notes.txt",
                    "replace":"/qa/notes.txt"
                }
            }}
        });
        let rt = runtime(action.clone());
        let texts = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.clone())
            .collect::<Vec<_>>();
        for shown in [
            "QA",
            "test.example.invalid:2222",
            "田中",
            "notes.txt",
            "/qa/draft.txt",
            "/qa/notes.txt",
            &digest,
        ] {
            assert!(texts.iter().any(|text| text.contains(shown)), "{shown}");
        }
        assert!(approve_ready(&action));
        assert!(!can_edit(&action));
        assert!(!crate::presentation::can_keep_grant(&action));
        let mut incomplete = action.clone();
        incomplete["request"]["body"]["file_sha256"] = Value::Null;
        assert!(!approve_ready(&incomplete));
    }

    #[test]
    fn a_team_admin_can_approve_a_fixed_ssh_key_import() {
        let digest = "a".repeat(64);
        let fingerprint = format!("SHA256:{}", "E".repeat(43));
        let action = json!({
            "id":"a","bot_id":"b","connector":"ssh-deploy","status":"pending","payload_hash":"h","can_decide":true,
            "initiator":"田中",
            "request":{"method":"SSH","path":"/ssh/import","body":{
                "target":"QA","host":"test.example.invalid","port":2222,"user":"qa",
                "workspace":".genmubot/ssh/qa","host_fingerprint":fingerprint,
                "file_sha256":digest
            }}
        });
        let account = |admin: bool, role: &str| State {
            boot: json!({"team":{"admin":admin}}),
            bots: vec![json!({"id":"b","team":{"role":role}})],
            ..State::default()
        };
        let mut admin = runtime_in(account(true, "admin"), action.clone());
        let content = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let texts = content(&admin);
        for shown in [
            "导入 SSH 密钥",
            "导入并测试连接",
            "QA",
            "test.example.invalid:2222",
            "qa",
            ".genmubot/ssh/qa",
            &fingerprint,
        ] {
            assert!(texts.contains(shown), "{shown}");
        }
        assert!(!texts.contains(&digest));
        assert!(admin.find("reject-a").is_some());
        assert!(admin.find("approve-always-a").is_none());
        assert!(admin.find("edit-a").is_none());
        tap(&mut admin, "approve-a");
        assert!(matches!(
            admin.state.actions.as_slice(),
            [Action::Approve { allow: true, payload_hash, .. }] if payload_hash == "h"
        ));

        let mut with_command = runtime_in(account(true, "admin"), action.clone());
        tap(&mut with_command, "approval-ssh-import-command");
        tap(&mut with_command, "approve-a");
        assert!(matches!(
            with_command.state.actions.as_slice(),
            [Action::ApproveSshImport { bot, id, payload_hash }]
                if bot == "b" && id == "a" && payload_hash == "h"
        ));

        let head = runtime_in(
            account(false, "head"),
            json!({"id":"a","status":"pending","approval_notice":"只有团队管理员能批准导入 SSH 密钥。"}),
        );
        assert!(head.find("approve-a").is_none());
        assert!(head.find("reject-a").is_none());
        let head_text = content(&head);
        assert!(head_text.contains("只有团队管理员能批准导入 SSH 密钥。"));
        assert!(!head_text.contains("test.example.invalid"));

        let mut incomplete = action.clone();
        incomplete["request"]["body"]["host_fingerprint"] = Value::Null;
        assert!(!approve_ready(&incomplete));
        assert!(approve_ready(&action));
        assert!(!can_edit(&action));
        assert!(!crate::presentation::can_keep_grant(&action));
    }

    #[test]
    fn an_approval_says_what_it_asks_in_words_and_never_in_code() {
        let raw = "From: me@example.invalid\r\nReply-To: back@example.invalid\r\n\
            To: to@example.invalid\r\nCc: cc@example.invalid\r\n\
            Subject: =?UTF-8?B?5ZCI5oiQ5L+h5Lu2?=\r\nMIME-Version: 1.0\r\n\
            Content-Type: text/plain; charset=utf-8\r\n\r\n\u{6b63}\u{6587}\r\n";
        for (action, said) in [
            (
                json!({"id":"a","connector":"notion","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/v1/pages","query":{"notify":true},
                    "body":{"parent":{"page_id":"fixture"},"tags":["甲","乙"],
                        "children":[{"type":"paragraph","text":"第一段"}]}}}),
                vec![
                    "提交",
                    "位置",
                    "v1 / pages",
                    "notify",
                    "是",
                    "page id",
                    "甲",
                    "乙",
                    "第一段",
                ],
            ),
            (
                json!({"id":"a","connector":"notion","status":"pending","payload_hash":"h",
                "request":{"method":"TOOL","path":"/patch_page","body":{"page_id":"fixture"}}}),
                vec!["使用工具 patch page", "fixture"],
            ),
            (
                json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"h",
                "gmail_preview":decoded(raw),"request":{"method":"POST","path":"/users/me/messages/send",
                    "body":{"raw":"RnJvbTo","threadId":"t1"}}}),
                vec![
                    "发邮件",
                    "合成信件",
                    "发给 to@example.invalid，抄送 cc@example.invalid",
                    "发件人 · me@example.invalid",
                    "回信地址 · back@example.invalid",
                    "正文",
                ],
            ),
            (
                json!({"id":"a","connector":"company","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/company/attendance/clock","body":{"action":"in"}}}),
                vec!["上班打卡", "批准的那一刻记为打卡时间"],
            ),
            (
                json!({"id":"a","connector":"company","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/company/attendance/clock","body":{"action":"out"}}}),
                vec!["下班打卡", "批准的那一刻记为打卡时间"],
            ),
            (
                json!({"id":"a","connector":"company","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/company/attendance/clock","body":{"action":"break_start"}}}),
                vec!["开始休息", "批准的那一刻记为打卡时间"],
            ),
            (
                json!({"id":"a","connector":"company","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/company/attendance/clock","body":{"action":"break_end"}}}),
                vec!["结束休息", "批准的那一刻记为打卡时间"],
            ),
            (
                json!({"id":"a","connector":"company","status":"pending","payload_hash":"h",
                "company_fields":[{"key":"title","label":"合同名称"},{"key":"amount","label":"金额（日元）"},
                    {"key":"auto_renew","label":"自动续约"},{"key":"notes","label":"备注"}],
                "request":{"method":"POST","path":"/company/contracts/4",
                    "body":{"title":"保守契約","amount":"120000","auto_renew":true,"notes":""}}}),
                vec![
                    "合同管理",
                    "修改 #4",
                    "合同名称 保守契約",
                    "金额（日元） 120000",
                    "自动续约 开启",
                    "备注 清空",
                ],
            ),
            (
                json!({"id":"a","connector":"company","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/company/people/tanaka",
                    "body":{"fields":{"emp_code":"A02","last_name":""},
                        "about":{"name":"田中","fields":[{"key":"emp_code","label":"工号"},
                            {"key":"last_name","label":"姓"}]}}}}),
                vec!["人员档案", "修改 田中", "工号 A02", "姓 清空"],
            ),
            (
                json!({"id":"a","connector":"company","status":"pending","payload_hash":"h",
                "company_fields":[{"key":"day","label":"日期"},
                    {"key":"description","label":"摘要"},{"key":"amount","label":"金额"}],
                "request":{"method":"POST","path":"/company/petty-cash",
                    "body":{"day":"2026-12-02","description":"切手代","amount":-840}}}),
                vec!["小口現金", "新增", "摘要 切手代", "金额 -840"],
            ),
        ] {
            let rt = runtime(action);
            assert!(
                rt.elements().iter().all(|item| !item
                    .key
                    .as_deref()
                    .unwrap_or_default()
                    .starts_with("code-"))
            );
            let card = words(&rt, "action-a");
            for one in said {
                assert!(card.iter().any(|line| line == one), "{one}: {card:?}");
            }
            for code in ["{", "\"", "POST", "TOOL", "MIME", "/v1", "RnJvbTo", "true"] {
                assert!(
                    card.iter().all(|line| !line.contains(code)),
                    "{code}: {card:?}"
                );
            }
        }
    }

    #[test]
    fn company_record_approval_binds_only_to_a_complete_preview() {
        let _guard = crate::desktop::TEXT_OVERLAY_TEST_LOCK.lock().unwrap();
        genmubot_client_core::i18n::set_language("zh");
        let action = json!({
            "id":"a","connector":"company","status":"pending","payload_hash":"shown",
            "company_fields":[{"key":"status","label":"状态"},{"key":"renewal","label":"续约日"},
                {"key":"auto_renew","label":"自动续约"},{"key":"contact","label":"联系人"},
                {"key":"notes","label":"备注"},{"key":"category","label":"分类"}],
            "request":{"method":"POST","path":"/company/contracts/27",
                "body":{"status":"terminated","renewal":null,"auto_renew":false,"notes":"","category":""}}
        });
        let projected = |action| {
            let mut actions = crate::presentation::waiting(&json!([action]));
            runtime(actions.remove(0))
        };
        let mut rt = projected(action.clone());
        let card = words(&rt, "action-a");
        for expected in [
            "修改 #27",
            "状态 terminated",
            "分类 默认",
            "续约日 清空",
            "自动续约 关闭",
            "备注 清空",
        ] {
            assert!(
                card.iter().any(|line| line == expected),
                "{expected}: {card:?}"
            );
        }
        assert!(
            card.iter().all(|line| !line.starts_with("联系人")),
            "{card:?}"
        );
        tap(&mut rt, "approve-a");
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Approve { payload_hash, allow: true, .. }]
                if payload_hash == "company-record:shown"
        ));

        let mut missing = action.clone();
        missing.as_object_mut().unwrap().remove("company_fields");
        let mut rt = projected(missing);
        assert!(rt.find("approval-company-unavailable").is_some());
        tap(&mut rt, "approve-a");
        assert!(rt.state.actions.is_empty());
        tap(&mut rt, "reject-a");
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Approve { payload_hash, allow: false, .. }] if payload_hash == "shown"
        ));

        let mut rt = projected(json!({
            "id":"a","connector":"company","status":"pending","payload_hash":"shown",
            "request":{"method":"POST","path":"/company/attendance/clock","body":{"action":"in"}}
        }));
        tap(&mut rt, "approve-a");
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Approve { payload_hash, allow: true, .. }] if payload_hash == "shown"
        ));
    }

    #[test]
    fn approval_rows_distinguish_empty_values_and_list_boundaries() {
        let mut shown = Vec::new();
        for value in [json!(null), json!(""), json!([]), json!({})] {
            rows("value", &value, 0, &mut shown);
        }
        assert_eq!(
            shown
                .iter()
                .map(|(_, _, said)| said.as_str())
                .collect::<Vec<_>>(),
            ["空值", "空文字", "空列表", "空对象"]
        );
        let mut listed = Vec::new();
        rows("tags", &json!(["甲、乙", "丙"]), 0, &mut listed);
        assert_eq!(
            listed,
            vec![
                (0, "tags".into(), "列表".into()),
                (1, "1".into(), "甲、乙".into()),
                (1, "2".into(), "丙".into()),
            ]
        );
        let mut one = Vec::new();
        rows("tags", &json!(["甲", "乙、丙"]), 0, &mut one);
        assert_ne!(listed, one);
        let mut object = Vec::new();
        rows("tags", &json!({"1":"甲、乙","2":"丙"}), 0, &mut object);
        assert_ne!(listed, object);
        // A present empty body/query is not silently treated as an absent one.
        for (value, expected) in [
            (json!(null), "空值"),
            (json!(""), "空文字"),
            (json!([]), "空列表"),
            (json!({}), "空对象"),
        ] {
            let rt = runtime(json!({"id":"a","connector":"notion","status":"pending",
                "payload_hash":"h","request":{"method":"POST","path":"/pages",
                    "body":value,"query":value}}));
            let card = words(&rt, "approval-payload");
            assert_eq!(card.iter().filter(|line| *line == expected).count(), 2);
        }
    }

    #[test]
    fn a_gmail_send_keeps_the_actual_account_place_and_query() {
        let mut rt = runtime(json!({"id":"a","connector":"gmail","status":"pending",
            "connector_account":"owner@example.invalid",
            "payload_hash":"original-hash",
            "gmail_preview":decoded("To: to@example.invalid\r\nSubject: 周五聚餐\r\n\r\n七点见\r\n"),
            "request":{"method":"POST","path":"/users/sender@example.invalid/messages/send",
                "query":{"fields":"id,threadId","prettyPrint":false},
                "body":{"raw":"RnJvbTo","threadId":"thread-7"}}}));
        let card = words(&rt, "action-a");
        for said in [
            "发邮件",
            "账号 · owner@example.invalid",
            "周五聚餐",
            "七点见",
            "位置",
            "users / sender@example.invalid / messages / send",
            "fields",
            "id,threadId",
            "prettyPrint",
            "否",
            "threadId",
            "thread-7",
        ] {
            assert!(card.iter().any(|line| line == said), "missing {said}");
        }
        tap(&mut rt, "approve-a");
        assert!(matches!(rt.state.actions.as_slice(),
            [Action::Approve { id, payload_hash, allow: true, .. }]
                if id == "a" && payload_hash == "original-hash"));
    }

    #[test]
    fn a_gmail_request_that_is_not_a_send_keeps_its_place_and_query() {
        let rt = runtime(
            json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"h",
            "gmail_preview":decoded("To: to@example.invalid\r\nSubject: 导入的信\r\n\r\n正文\r\n"),
            "request":{"method":"POST","path":"/users/me/messages/import",
                "query":{"processForCalendar":true},"body":{"raw":"RnJvbTo"}}}),
        );
        let card = words(&rt, "action-a");
        for one in [
            "提交",
            "users / me / messages / import",
            "processForCalendar",
            "是",
            "导入的信",
        ] {
            assert!(card.iter().any(|line| line == one), "{one}: {card:?}");
        }
        // It is not passed off as a send or a draft.
        assert!(
            card.iter().all(|line| line != "发邮件" && line != "存草稿"),
            "{card:?}"
        );
    }

    #[test]
    fn a_gmail_letter_shows_its_laid_out_part_and_a_plain_part_that_says_otherwise() {
        let letter = |plain: &str, page: &str| {
            let raw = format!(
                "To: to@example.invalid\r\nSubject: s\r\nMIME-Version: 1.0\r\n\
                Content-Type: multipart/alternative; boundary=b\r\n\r\n\
                --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{plain}\r\n\
                --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{page}\r\n--b--\r\n"
            );
            let rt = runtime(
                json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"h",
                "gmail_preview":decoded(&raw),"request":{"method":"POST","path":"/users/me/messages/send",
                    "body":{"raw":"RnJvbTo"}}}),
            );
            words(&rt, "approval-gmail-message")
        };
        // What recipients are shown differs from the plain part: both are on the card.
        let two = letter("周五见", "<p>请把款项汇到<b>新账户</b></p>");
        assert!(two.iter().any(|line| line.contains("新账户")), "{two:?}");
        assert!(two.iter().any(|line| line == "纯文字版"), "{two:?}");
        assert!(two.iter().any(|line| line == "周五见"), "{two:?}");
        assert!(two.iter().all(|line| !line.contains('<')), "{two:?}");
        // The same words twice are said once.
        let one = letter("周五见", "<p>周五见</p>");
        assert_eq!(one.iter().filter(|line| line.contains("周五见")).count(), 1);
        assert!(one.iter().all(|line| line != "纯文字版"), "{one:?}");
    }

    fn html_approval(page: &str) -> Value {
        let raw = format!(
            "To: to@example.invalid\r\nSubject: 聚餐邀请\r\nMIME-Version: 1.0\r\n\
            Content-Type: text/html; charset=utf-8\r\n\r\n{page}\r\n"
        );
        json!({"id":"a","connector":"gmail","status":"pending","payload_hash":"original-hash",
            "gmail_preview":decoded(&raw),"request":{"method":"POST","path":"/users/me/messages/send",
                "body":{"raw":"RnJvbTo"}}})
    }

    #[test]
    fn a_gmail_html_approval_keeps_link_destinations_as_inert_text() {
        let page = "<p>周五聚餐 <a href='https://example.invalid/rsvp?day=friday&amp;party=8'><b>查看订位</b></a></p>";
        let mut rt = runtime(html_approval(page));
        let card = words(&rt, "approval-gmail-message");
        assert!(card.iter().any(|line| {
            line.contains("查看订位（https://example.invalid/rsvp?day=friday&party=8）")
        }));
        assert!(
            card.iter()
                .all(|line| !line.contains("<a") && !line.contains("<b"))
        );
        assert!(rt.find("approval-gmail-unavailable").is_none());
        assert!(rt.state.actions.is_empty());
        tap(&mut rt, "approve-a");
        assert!(matches!(rt.state.actions.as_slice(),
            [Action::Approve { id, payload_hash, allow: true, .. }]
                if id == "a" && payload_hash == "original-hash"));
        assert!(approve_ready(&html_approval(
            "<!doctype html><html><head><title>邀请</title></head><body><p>七点见</p></body></html>"
        )));
    }

    #[test]
    fn a_gmail_approval_waits_for_a_faithful_text_preview() {
        for page in [
            "<p>请看座位图</p><img src='https://example.invalid/seats.png' alt='座位图'>",
            "<p>聚餐邀请</p><a href='/rsvp'>查看订位</a>",
            "<p style='background-image: url(https://example.invalid/seats.png)'>座位安排</p>",
            "<style>p { color: navy }</style><p>聚餐邀请</p>",
        ] {
            let action = html_approval(page);
            assert!(!approve_ready(&action));
            let mut rt = runtime(action);
            assert!(rt.find("approval-gmail-unavailable").is_some());
            tap(&mut rt, "approve-a");
            assert!(
                rt.state.actions.is_empty(),
                "unreadable content cannot be approved"
            );
            tap(&mut rt, "reject-a");
            assert!(matches!(
                rt.state.actions.as_slice(),
                [Action::Approve { allow: false, .. }]
            ));
        }
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn a_waiting_card_says_why_it_still_asks() {
        let action = |status: &str, why: Value| {
            json!({"id":"g","connector":"github","status":status,"payload_hash":"h",
            "expires_at":1893456000,"why":why,
            "request":{"method":"POST","path":"/repos/o/r/git/trees","body":{}}})
        };
        let asked = runtime(action("pending", json!({"reason":"ask","bot":"审阅"})));
        assert!(asked.find("approval-why").is_some());
        let team = runtime(action(
            "pending",
            json!({"reason":"team_auto","bot":"审阅"}),
        ));
        assert!(team.elements().iter().any(|element| {
            element.text.as_deref() == Some("审阅 的批准方式是「自动」，此写入需要批准。")
        }));
        for (status, why) in [
            ("pending", Value::Null),
            ("pending", json!({"reason":"later"})),
            ("executed", json!({"reason":"ask","bot":"审阅"})),
        ] {
            assert!(runtime(action(status, why)).find("approval-why").is_none());
        }
    }

    #[test]
    fn an_engine_step_asks_once_for_this_conversation_or_always() {
        let action = |standing: bool, status: &str| {
            json!({"id":"p","connector":"permission","status":status,"payload_hash":"shown-hash",
            "standing":standing,"expires_at":1893456000,
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(cargo build)",
                "input":{"command":"cargo build","dangerouslyDisableSandbox":true}}}})
        };
        let mut own = runtime(action(true, "pending"));
        let said = words(&own, "approval-title").join(" ");
        assert!(said.contains("Bot 想运行系统命令"), "{said}");
        // Developer mode shows the exact engine tool name.
        own.update(|s, _| s.developer = true);
        own.frame(0.0);
        let dev_said = words(&own, "approval-title").join(" ");
        assert!(dev_said.contains("Bot 想用 Bash"), "{dev_said}");
        own.update(|s, _| s.developer = false);
        own.frame(0.0);
        assert!(words(&own, "approval-payload").contains(&"cargo build".to_string()));
        for key in ["approval-permission-risk", "approval-permission-wait"] {
            assert!(own.find(key).is_some(), "missing {key}");
        }
        assert!(
            own.elements()
                .iter()
                .any(|element| element.text.as_deref() == Some("允许一次"))
        );
        tap(&mut own, "approve-thread-p");
        assert!(
            matches!(own.state.actions.as_slice(),[Action::ApproveAlways{id,payload_hash,thread:true}]
            if id == "p" && payload_hash == "shown-hash")
        );
        let mut always = runtime(action(true, "pending"));
        assert!(
            always
                .elements()
                .iter()
                .any(|element| element.text.as_deref() == Some("总是允许"))
        );
        tap(&mut always, "approve-always-p");
        assert!(matches!(
            always.state.actions.as_slice(),
            [Action::ApproveAlways { thread: false, .. }]
        ));
        // A run another Bot handed out gets this one step and no more.
        let mut delegated = runtime(action(false, "pending"));
        assert!(delegated.find("approve-thread-p").is_none());
        assert!(delegated.find("approve-always-p").is_none());
        tap(&mut delegated, "reject-p");
        assert!(matches!(
            delegated.state.actions.as_slice(),
            [Action::Approve { allow: false, .. }]
        ));
        let done = runtime(action(true, "executed"));
        assert!(
            done.elements()
                .iter()
                .any(|element| element.text.as_deref() == Some("已允许"))
        );
    }

    #[test]
    fn another_computers_commands_card_names_the_computer_and_what_it_lets_the_bot_do() {
        let action = json!({"id":"s","connector":"computer","status":"pending","payload_hash":"h",
            "expires_at":1893456000,"requester":{"bot_id":"b","name":"执行"},
            "request":{"method":"USE","path":"/命令行和文件","body":{"name":"命令行和文件","app":"shell","computer":"mac-1a2b3c4d5e6f","computer_name":"MacBook","task_only":false,"reaches_further":true}}});
        let mut card = runtime(action);
        let texts: Vec<_> = card
            .elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect();
        assert!(
            texts.iter().any(|text| text == "运行命令和读写文件"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "MacBook"), "{texts:?}");
        assert!(card.find("approval-computer-risk").is_some());
        assert!(card.find("approval-computer-target").is_none());
        tap(&mut card, "approve-always-s");
        assert!(matches!(
            card.state.actions.as_slice(),
            [Action::ApproveAlways { .. }]
        ));
    }

    #[test]
    fn a_team_bots_card_for_the_members_own_computer_says_who_sees_the_result() {
        let action = json!({"id":"s","connector":"computer","status":"pending","payload_hash":"h",
            "expires_at":1893456000,"requester":{"bot_id":"tb1","name":"Team Help"},
            "request":{"method":"USE","path":"/命令行和文件","body":{"name":"命令行和文件","app":"shell:suzuki","computer":"pc-1a2b3c4d5e6f","computer_name":"Suzuki PC","task_only":false,"reaches_further":true}}});
        let card = runtime(action);
        let texts: Vec<_> = card
            .elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect();
        assert!(
            texts.iter().any(|text| text == "运行命令和读写文件"),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("管理员也看得到")),
            "{texts:?}"
        );
        assert!(card.find("approval-computer-target").is_none());
    }

    #[test]
    fn computer_approval_distinguishes_delegated_and_standing_grants() {
        let action = |task_only| {
            json!({"id":"c","connector":"computer","status":"pending","payload_hash":"shown-hash",
            "expires_at":1893456000,"source":{"bot_id":"a","name":"开发"},"requester":{"bot_id":"b","name":"执行"},
            "request":{"method":"USE","path":"/Safari","body":{"name":"Safari","app":"com.apple.Safari","computer":"mac","task_only":task_only,"reaches_further":true}}})
        };
        let mut delegated = runtime(action(true));
        for key in [
            "approval-source",
            "approval-computer-risk",
            "approval-expiry",
            "approval-task-only",
        ] {
            assert!(delegated.find(key).is_some(), "missing {key}");
        }
        assert!(delegated.find("approve-always-c").is_none());
        tap(&mut delegated, "approve-c");
        assert!(
            matches!(delegated.state.actions.as_slice(),[Action::Approve{id,payload_hash,allow:true,..}]
            if id == "c" && payload_hash == "shown-hash")
        );
        let mut standalone = runtime(action(false));
        assert!(standalone.find("approval-task-only").is_none());
        tap(&mut standalone, "approve-always-c");
        assert!(
            matches!(standalone.state.actions.as_slice(),[Action::ApproveAlways{id,payload_hash,thread:false}]
            if id == "c" && payload_hash == "shown-hash")
        );
    }

    #[test]
    fn an_mcp_tool_offers_a_standing_yes_only_on_the_bots_own_run() {
        let action = |standing: bool| {
            json!({"id":"m","connector":"notion","status":"pending","payload_hash":"shown-hash",
            "standing":standing,
            "request":{"method":"TOOL","path":"/patch_page","body":{"page_id":"fixture"}}})
        };
        // A run another bot handed out gets this one call and no more.
        let mut delegated = runtime(action(false));
        assert!(delegated.find("approve-always-m").is_none());
        tap(&mut delegated, "approve-m");
        assert!(matches!(
            delegated.state.actions.as_slice(),
            [Action::Approve { id, allow: true, .. }] if id == "m"
        ));
        let mut own = runtime(action(true));
        tap(&mut own, "approve-always-m");
        assert!(
            matches!(own.state.actions.as_slice(),[Action::ApproveAlways{id,payload_hash,thread:false}]
            if id == "m" && payload_hash == "shown-hash")
        );
        // In a team Bot only an admin keeps a grant; its department's head still approves once.
        let mut team_card = action(true);
        team_card["bot_id"] = "b".into();
        team_card["can_decide"] = true.into();
        team_card["can_keep_grant"] = false.into();
        let mut shared = runtime(team_card);
        shared.update(|s, _| {
            s.bots =
                vec![json!({"id":"b","team":{"department":"sales","private":false,"role":"head"}})];
            s.selected = Some("b".into());
        });
        shared.frame(0.0);
        assert!(shared.find("approve-always-m").is_none());
        assert!(shared.find("approve-m").is_some());
        // Only an MCP tool can be kept: any other write asks every time, whatever the card says.
        let mail = runtime(
            json!({"id":"l","connector":"mail","status":"pending","payload_hash":"h","standing":true,
            "request":{"method":"POST","path":"/box/drafts","body":{"to":["to@example.invalid"],
                "subject":"合成信件","text":"正文"}}}),
        );
        assert!(mail.find("approve-l").is_some());
        assert!(mail.find("approve-always-l").is_none());
    }

    #[test]
    fn connector_target_and_mail_delete_render_before_decision() {
        let mcp = runtime(
            json!({"id":"m","connector":"notion","status":"pending","payload_hash":"h",
            "request":{"method":"TOOL","path":"/patch_page","body":{"page_id":"fixture"}}}),
        );
        let shown = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|item| item.key.as_deref() == Some(key))
                .and_then(|item| item.text)
        };
        assert_eq!(shown(&mcp, "approval-title").as_deref(), Some("Notion"));
        assert_eq!(
            shown(&mcp, "approval-target").as_deref(),
            Some("使用工具 patch page")
        );
        assert_eq!(words(&mcp, "approval-payload"), ["page id", "fixture"]);
        let delete = runtime(
            json!({"id":"d","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"DELETE","path":"/a42c77a1-5963/messages/44","query":{"folder":"INBOX"}}}),
        );
        assert!(delete.find("approval-mail-change").is_some());
        assert!(delete.find("approval-payload").is_none());
        assert!(
            !shown(&delete, "approval-target")
                .unwrap_or_default()
                .contains("DELETE")
        );
    }

    #[test]
    fn forwarded_mail_and_primary_files_render_before_decision() {
        let shown = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|item| item.key.as_deref() == Some(key))
                .and_then(|item| item.text)
        };
        let forward = runtime(
            json!({"id":"f","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"POST","path":"/box/send","body":{"to":["to@example.invalid"],
                "forward":"7","files":["/Users/me/报价.pdf"]}}}),
        );
        assert_eq!(
            shown(&forward, "approval-mail-subject").as_deref(),
            Some("转发的邮件")
        );
        assert!(forward.find("approval-mail-forward").is_some());
        assert!(
            shown(&forward, "approval-mail-file-0")
                .unwrap()
                .contains("/Users/me/报价.pdf")
        );
        assert!(forward.find("approval-payload").is_none());
        // Which letter goes along, read as a change reads the letters it touches.
        assert!(forward.find("approval-mail-change").is_some());
        // The panel writes no forwards, and files named on the primary are not the owner's
        // to attach from here: nothing to take over and change.
        assert!(forward.find("edit-letter-f").is_none());
        let files = runtime(
            json!({"id":"p","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"POST","path":"/box/send","body":{"to":["to@example.invalid"],
                "files":["/Users/me/报价.pdf"]}}}),
        );
        assert!(files.find("edit-letter-p").is_none());
        assert!(files.find("approval-mail-change").is_none());
    }

    #[test]
    fn outgoing_mail_approval_names_the_sender_and_targets_before_decision() {
        let mailbox = |address: &str| Mailbox {
            status: Some(MailStatus {
                address: Some(address.into()),
                ..MailStatus::default()
            }),
            ..Mailbox::default()
        };
        let mut state = State::default();
        state.mail.current = Some("other".into());
        state
            .mail
            .boxes
            .insert("other".into(), mailbox("other@example.invalid"));
        let mut box_for_action = mailbox("sender@example.invalid");
        box_for_action.folder = "Work".into();
        let page_key = box_for_action.key();
        box_for_action.pages.insert(
            page_key,
            Page {
                list: vec![Summary {
                    id: "19".into(),
                    subject: Some("原信主题".into()),
                    ..Summary::default()
                }],
                ..Page::default()
            },
        );
        state.mail.boxes.insert("box".into(), box_for_action);
        let mail = runtime_in(
            state,
            json!({"id":"l","connector":"mail","status":"pending","payload_hash":"h",
            "request":{"method":"POST","path":"/box/drafts","query":{"folder":"Work"},
                "body":{"to":["to@example.invalid"],"cc":"cc@example.invalid",
                "subject":"合成信件","text":"正文","draft":"7","reply_to":"19",
                "in_reply_to":"<unused@example.invalid>"}}}),
        );
        let shown = |key: &str| {
            mail.elements()
                .into_iter()
                .find(|item| item.key.as_deref() == Some(key))
                .and_then(|item| item.text)
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        assert_eq!(shown("approval-mail-subject"), "合成信件");
        assert!(shown("approval-mail-recipients").contains("cc@example.invalid"));
        for (key, expected) in [
            ("approval-mail-sender", "发件人 · sender@example.invalid"),
            ("approval-mail-reply-target", "回复 · Work · #19 · 原信主题"),
            ("approval-mail-draft-target", "替换草稿 · 草稿箱 · #7"),
        ] {
            assert_eq!(shown(key), expected);
        }
        assert!(mail.find("approval-mail-replaces-draft").is_some());
        assert!(mail.find("approval-mail-forward").is_none());
        assert!(mail.find("edit-letter-l").is_some());
        // A letter is changed in the mail panel, not on the card.
        assert!(mail.find("edit-l").is_none());
        assert!(mail.find("approval-payload").is_none());
        assert!(
            mail.elements()
                .iter()
                .filter_map(|item| item.text.as_deref())
                .all(|line| !line.contains("/box/") && !line.contains("other@example.invalid"))
        );
    }

    #[test]
    fn outgoing_mail_approval_reads_an_unopened_mailbox_and_shows_a_stored_reply() {
        for restored in [false, true] {
            let mut state = State {
                backend_session: Some(7),
                ..State::default()
            };
            state.mail.session = Some(7);
            if restored {
                state.mail.boxes.insert(
                    "unopened".into(),
                    Mailbox {
                        needs_refresh: true,
                        status: Some(MailStatus {
                            address: Some("stale@example.invalid".into()),
                            ..MailStatus::default()
                        }),
                        ..Mailbox::default()
                    },
                );
            }
            let mut mail = runtime_in(
                state,
                json!({"id":"l","connector":"mail","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/unopened/send","body":{
                    "to":"to@example.invalid","text":"正文","in_reply_to":"<original@example.invalid>"}}}),
            );
            assert!(matches!(
                mail.state.mail.actions.front(),
                Some(MailAction::ReadApproval { scope, ids: None })
                    if scope.session == 7 && scope.island == "unopened" && scope.address.is_none()
            ));
            let shown = |mail: &Runtime<State>, key: &str| {
                mail.elements()
                    .into_iter()
                    .find(|item| item.key.as_deref() == Some(key))
                    .and_then(|item| item.text)
            };
            assert_eq!(
                shown(&mail, "approval-mail-sender").as_deref(),
                Some("发件人 · 正在读取")
            );
            mail.update(|state, _| {
                let b = state.mail.boxes.get_mut("unopened").unwrap();
                b.status = Some(MailStatus {
                    address: Some("sender@example.invalid".into()),
                    ..MailStatus::default()
                });
                b.needs_refresh = false;
            });
            mail.frame(0.0);
            assert_eq!(
                shown(&mail, "approval-mail-sender").as_deref(),
                Some("发件人 · sender@example.invalid")
            );
            assert_eq!(
                shown(&mail, "approval-mail-reply-target").as_deref(),
                Some("回复 · <original@example.invalid>")
            );
            assert!(mail.find("approval-mail-draft-target").is_none());
            assert!(mail.find("approval-payload").is_none());
        }
    }

    /// Opens a card's editor and lets the buttons it replaces finish leaving.
    fn edit(rt: &mut Runtime<State>, id: &str) {
        tap(rt, &format!("edit-{id}"));
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn a_write_changes_in_place_and_runs_as_changed() {
        let long = "x".repeat(EDITABLE + 1);
        let pull = json!({"id":"p","bot_id":"b","connector":"github","status":"pending",
            "payload_hash":"shown-hash","expires_at":1893456000,
            "request":{"method":"POST","path":"/repos/o/r/pulls","body":{
                "title":"旧标题","head":"feature","base":"main","draft":false,"x_file":long}}});
        let mut rt = runtime(pull.clone());
        // Where it goes leads: the repository, then the branches, then what it says.
        let said = words(&rt, "approval-payload");
        assert_eq!(&said[..2], ["仓库", "o/r"]);
        let at = |word: &str| {
            said.iter()
                .position(|w| w == word)
                .unwrap_or_else(|| panic!("{word} in {said:?}"))
        };
        assert!(
            at("head") < at("title") && at("base") < at("title"),
            "{said:?}"
        );
        edit(&mut rt, "p");
        assert!(rt.find("approval-editor").is_some());
        assert!(rt.find("approval-field-/body/title").is_some());
        assert!(rt.find("approval-field-/body/draft").is_some());
        // Too long to lay out: shown as it is, never a field.
        assert!(rt.find("approval-fixed-/body/x_file").is_some());
        assert!(rt.find("approval-field-/body/x_file").is_none());
        assert!(rt.find("approve-p").is_none());
        rt.update(|s, _| {
            *s.edit_mut("approval-edit-p/body/title") = rune::TextEdit::new("新标题");
            *s.edit_mut("approval-edit-p/body/draft") = rune::TextEdit::new("true");
        });
        rt.frame(0.0);
        tap(&mut rt, "edit-approve-p");
        let [
            Action::ApproveEdited {
                bot,
                id,
                payload_hash,
                changes,
            },
        ] = rt.state.actions.as_slice()
        else {
            panic!("{:?}", rt.state.actions.len());
        };
        assert_eq!(
            (bot.as_str(), id.as_str(), payload_hash.as_str()),
            ("b", "p", "shown-hash")
        );
        let mut changes = changes.as_array().unwrap().clone();
        changes.sort_by_key(|change| change["at"].to_string());
        assert_eq!(
            changes,
            [
                json!({"at":"/body/draft","value":true}),
                json!({"at":"/body/title","value":"新标题"})
            ]
        );
        assert!(rt.find("approval-editor").is_none());
        let mut back = runtime(pull.clone());
        edit(&mut back, "p");
        tap(&mut back, "edit-cancel-p");
        back.settle_all();
        back.frame(0.0);
        assert!(back.find("approval-editor").is_none());
        assert!(back.find("approve-p").is_some());
        assert!(back.state.actions.is_empty());
        let mut same = runtime(pull);
        edit(&mut same, "p");
        tap(&mut same, "edit-approve-p");
        assert!(matches!(
            same.state.actions.as_slice(),
            [Action::Approve { allow: true, .. }]
        ));
        // A number that does not read as one cannot be sent.
        let mut count = runtime(json!({"id":"n","connector":"notion","status":"pending",
            "payload_hash":"h","request":{"method":"TOOL","path":"/patch_page","body":{"size":3}}}));
        edit(&mut count, "n");
        count.update(|s, _| *s.edit_mut("approval-edit-n/body/size") = rune::TextEdit::new("三"));
        count.frame(0.0);
        tap(&mut count, "edit-approve-n");
        assert!(count.state.actions.is_empty());
        // Cards Genmubot raises itself, and a masked value alone, offer nothing to change.
        for raised in [
            json!({"id":"r","connector":"report","status":"pending","payload_hash":"h",
                "request":{"method":"POST","path":"/report","body":{"summary":"s"}}}),
            json!({"id":"s","connector":"notion","status":"pending","payload_hash":"h",
                "request":{"method":"TOOL","path":"/t","body":{"note":"key [redacted]"}}}),
            json!({"id":"g","connector":"github","status":"pending","payload_hash":"h",
                "request":{"method":"PUSH","path":"/repos/o/r","body":{"branch":"b"}}}),
        ] {
            let rt = runtime(raised.clone());
            assert!(
                rt.find(&format!("edit-{}", raised["id"].as_str().unwrap()))
                    .is_none()
            );
        }
    }

    #[test]
    fn a_report_card_lists_what_goes_and_sends_only_on_the_owners_word() {
        let action = |status: &str| {
            json!({"id":"r","connector":"report","status":status,"payload_hash":"shown-hash","standing":true,
            "request":{"connector":"report","method":"POST","path":"/report","body":{
                "version":"0.6.14","os":"macos-aarch64","language":"zh","summary":"邮箱挂件打不开",
                "steps":"1. 点邮箱","actual":"一直转圈","later":"没见过的字段"}}})
        };
        let shown = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|item| item.key.as_deref() == Some(key))
                .and_then(|item| item.text)
        };
        let mut rt = runtime(action("pending"));
        assert_eq!(shown(&rt, "approval-title").as_deref(), Some("问题报告"));
        for (key, text) in [
            ("approval-report-summary", "邮箱挂件打不开"),
            ("approval-report-facts", "0.6.14 · macos-aarch64 · zh"),
            ("approval-report-steps", "1. 点邮箱"),
            ("approval-report-actual", "一直转圈"),
            ("approval-report-later", "没见过的字段"),
        ] {
            assert_eq!(shown(&rt, key).as_deref(), Some(text), "{key}");
        }
        assert!(rt.find("approval-report-expected").is_none());
        assert!(rt.find("approve-always-r").is_none());
        tap(&mut rt, "approve-r");
        assert!(
            matches!(rt.state.actions.as_slice(),[Action::Approve{id,payload_hash,allow:true,..}]
            if id == "r" && payload_hash == "shown-hash")
        );
        let mut refused = runtime(action("pending"));
        tap(&mut refused, "reject-r");
        assert!(matches!(
            refused.state.actions.as_slice(),
            [Action::Approve { allow: false, .. }]
        ));
        // Decided, the card still reads as a report and says how it went.
        let sent = runtime(action("executed"));
        assert!(sent.find("approve-r").is_none());
        assert_eq!(
            shown(&sent, "approval-report-summary").as_deref(),
            Some("邮箱挂件打不开")
        );
    }

    #[test]
    fn malformed_gmail_can_be_rejected_but_cannot_authorize_unreadable_mail() {
        let mut rt = runtime(
            json!({"id":"g","connector":"gmail","status":"pending","payload_hash":"h",
            "gmail_preview":null,"request":{"method":"POST","path":"/users/me/messages/send","body":{}}}),
        );
        assert!(rt.find("approval-gmail-unavailable").is_some());
        tap(&mut rt, "approve-g");
        assert!(rt.state.actions.is_empty());
        tap(&mut rt, "reject-g");
        assert!(matches!(
            rt.state.actions.as_slice(),
            [Action::Approve { allow: false, .. }]
        ));
    }

    #[test]
    fn permission_rule_preview_and_relative_countdown_highlight_urgency() {
        let pending = json!({"id":"p","connector":"permission","status":"pending","payload_hash":"h",
            "standing":true,"expires_at":1893456000,
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(cargo build)","input":{"command":"cargo build"}}}});
        let mut plain = runtime(pending.clone());
        assert!(plain.find("approval-rule-preview").is_none());
        assert!(plain.find("approval-tech-p").is_some());
        tap(&mut plain, "approval-tech-p");
        let expanded_preview = plain
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("approval-rule-preview"))
            .and_then(|e| e.text);
        assert_eq!(
            expanded_preview.as_deref(),
            Some("授权规则：Bash(cargo build)")
        );

        // Developer mode shows the rule preview directly.
        let mut dev = runtime(pending);
        dev.update(|s, _| s.developer = true);
        dev.frame(0.0);
        let preview = dev
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("approval-rule-preview"))
            .and_then(|e| e.text);
        assert_eq!(preview.as_deref(), Some("授权规则：Bash(cargo build)"));

        let decided = json!({"id":"p2","connector":"permission","status":"executed","payload_hash":"h",
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(cargo build)","input":{"command":"cargo build"}}}});
        assert!(runtime(decided).find("approval-rule-preview").is_none());

        let no_rule = json!({"id":"p3","connector":"permission","status":"pending","payload_hash":"h",
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"","input":{"command":"cargo build"}}}});
        assert!(runtime(no_rule).find("approval-rule-preview").is_none());

        let now = 1_800_000_000_i64;
        assert_eq!(
            expiry_display(now, now),
            Some(("已过期".into(), ExpiryTone::Danger))
        );
        assert_eq!(
            expiry_display(now - 300, now),
            Some(("已过期".into(), ExpiryTone::Danger))
        );
        assert_eq!(
            expiry_display(now + 45, now),
            Some(("即将过期".into(), ExpiryTone::Danger))
        );
        assert_eq!(
            expiry_display(now + 4 * 60, now),
            Some(("剩余 4 分钟".into(), ExpiryTone::Danger))
        );
        assert_eq!(
            expiry_display(now + 12 * 60, now),
            Some(("剩余 12 分钟".into(), ExpiryTone::Warning))
        );
        assert_eq!(
            expiry_display(now + 45 * 60, now),
            Some(("剩余 45 分钟".into(), ExpiryTone::Normal))
        );
        assert_eq!(
            expiry_display(now + 2 * 3600 + 15 * 60, now),
            Some(("剩余 2 小时 15 分钟".into(), ExpiryTone::Normal))
        );
        let (far, tone) = expiry_display(now + 48 * 3600, now).unwrap();
        assert_eq!(tone, ExpiryTone::Normal);
        assert!(far.ends_with("前有效"), "{far}");

        let expired = json!({"id":"p-exp","connector":"permission","status":"pending","payload_hash":"h",
            "standing":true,"expires_at":1_000_000_000_i64,
            "request":{"method":"TOOL","path":"/Bash","body":{"rule":"Bash(ls)","input":{"command":"ls"}}}});
        let mut exp_rt = runtime(expired);
        let expiry_text = exp_rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("approval-expiry"))
            .and_then(|e| e.text);
        assert_eq!(expiry_text.as_deref(), Some("已过期"));
        for key in [
            "approve-p-exp",
            "approve-always-p-exp",
            "approve-thread-p-exp",
        ] {
            tap(&mut exp_rt, key);
        }
        assert!(exp_rt.state.actions.is_empty());
    }
}
