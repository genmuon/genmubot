//! Approval details from the redacted chat projection.
use super::super::{icon_key::keeps_typing, quota::PHONE};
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
    s.boot
        .list("connectors")
        .iter()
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

pub(crate) fn approve_ready(s: &State, action: &Value) -> bool {
    if let Some(card) = s.hooks.decorators().approval_card(action) {
        return card.ready;
    }
    !(action
        .get("gmail_preview")
        .is_some_and(|preview| !preview["body"].is_object())
        || action["connector"] == "computer" && computer(action).is_none()
        || action["connector"] == SSH_DEPLOY
            && ssh_operation(action).is_none()
            && deployment(action).is_none()
            && ssh_import(action).is_none())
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
    for (index, item) in value.as_list().iter().enumerate() {
        rows(&(index + 1).to_string(), item, depth + 1, out);
    }
    for (name, item) in value.as_object().into_iter().flatten() {
        rows(name, item, depth + 1, out);
    }
}

fn fact(k: &Kit, depth: usize, name: String, said: String) -> El {
    panels::settings_line()
        .py(4.)
        .pl(10. + depth.min(4) as f32 * 12.)
        .gaps(2., 8.)
        .flex_wrap()
        .child(
            text(name)
                .font(panels::general::label_font(k))
                .color(k.c.text_base)
                .wrap_anywhere()
                .shrink(),
        )
        .child(
            copy(said, k)
                .selectable(true)
                .grow(1.)
                .shrink()
                .align(rune::Align::End),
        )
}

/// Reuse the settings rows and keep the whole redacted payload scrollable.
fn facts(rows: Vec<(usize, String, String)>, k: &Kit) -> El {
    let lines = rows
        .into_iter()
        .map(|(depth, name, said)| fact(k, depth, name, said))
        .collect();
    let list = panels::list(k, lines)
        .key("approval-payload")
        .w_full()
        .min_w(0.)
        .max_h(260.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    crate::view::parts::bare_scrollbar(k, list)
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
    for (i, name) in letter.list("files").iter().enumerate() {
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
                // Keep the signed invitation payload unchanged.
                if request["connector"] == "room_invite" && name == "群聊" {
                    rows(&tr("协作"), value, 0, &mut shown);
                } else {
                    rows(name, value, 0, &mut shown);
                }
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
fn leaves(action: &Value) -> Vec<(String, String, Value)> {
    let request = &action["request"];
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
    // The decoded letter is the source of truth in both views.
    if action.get("gmail_preview").is_some() {
        out.retain(|(at, _, _)| at != "/body/raw");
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
fn can_edit(s: &State, action: &Value) -> bool {
    !matches!(
        value(action, "connector"),
        "question" | "computer" | "report" | COMPANY_SPACE | PERMISSION
    ) && s.hooks.decorators().approval_card(action).is_none()
        && ["POST", "PUT", "PATCH", "DELETE", "TOOL"].contains(&value(&action["request"], "method"))
        && action["status"] == "pending"
        && action["request"].is_object()
        && approve_ready(s, action)
        && leaves(action)
            .iter()
            .any(|(at, _, value)| editable(action, at, value))
}

/// What the owner changed, as `{at, value}`. `None` while a number does not read as one.
fn changes(s: &State, action: &Value, id: &str) -> Option<Vec<Value>> {
    let mut changed = Vec::new();
    for (at, _, was) in leaves(action) {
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
    let mut fields = Vec::new();
    let shown = place(&action["request"]);
    for (at, name, was) in leaves(action) {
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
            fact(k, 0, name, said).key(format!("approval-fixed-{at}"))
        } else if was.is_boolean() {
            let yes = s.edit(&key).text == "true";
            let flip = key.clone();
            crate::theme::Toggle::new(yes)
                .label(name)
                .disabled(disabled)
                .on_toggle(move |s: &mut State| {
                    let yes = s.edit(&flip).text == "true";
                    *s.edit_mut(&flip) = rune::TextEdit::new(if yes { "false" } else { "true" });
                })
                .build(k)
                .w_full()
                .min_h(32.)
                .px(10.)
                .py(4.)
                .key(format!("approval-field-{at}"))
        } else {
            let (bind, line) = (key.clone(), key.clone());
            col()
                .w_full()
                .min_w(0.)
                .px(10.)
                .py(4.)
                .gap(4.)
                .child(
                    text(name.clone())
                        .font(panels::general::label_font(k))
                        .color(k.c.text_base)
                        .wrap_anywhere(),
                )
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
        fields.push(field);
    }
    col()
        .w_full()
        .min_w(0.)
        .gap(8.)
        .key("approval-editor")
        .focus_return(format!("edit-{id}"))
        .children((!shown.is_empty()).then(|| facts(shown, k)))
        .children((!fields.is_empty()).then(|| panels::list(k, fields)))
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

    fn card(self, key: &str) -> El {
        col().w_full().gap(5.0).key(key).children(self.body)
    }

    fn unavailable(&mut self, key: impl rune::memo::IntoMemoKey, what: &str) {
        self.body.push(
            super::super::notice::danger(self.k, t("无法读取{0}，请重试。", &[&tr(what)])).key(key),
        );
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

pub(super) fn details(s: &State, action: &Value, k: &Kit) -> Parts {
    let request = &action["request"];
    let method = value(request, "method");
    let path = value(request, "path");
    let id = value(action, "connector");
    let name = action
        .str_nonempty("connector_name")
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
                                s.toggle_edit_flag(&key);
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
            app.str_nonempty("computer_name").unwrap_or(device).into()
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
    if let Some(card) = s.hooks.decorators().approval_card(action) {
        let mut fields = Vec::new();
        for line in card.lines {
            if !line.danger
                && let Some(name) = line.label
            {
                fields.push(fact(k, 0, name, line.text).key(line.key));
                continue;
            }
            if !fields.is_empty() {
                rows.push(panels::list(k, std::mem::take(&mut fields)));
            }
            if line.danger {
                rows.push(super::super::notice::danger(k, line.text).key(line.key));
            } else {
                rows.line(line.key, line.text);
            }
        }
        if !fields.is_empty() {
            rows.push(panels::list(k, fields));
        }
        return rows.company_parts(card.title, &card.detail_key, card.detail);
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
    if editing(s, value(action, "id")) && can_edit(s, action) {
        if let Some(preview) = action.get("gmail_preview") {
            rows.push(gmail(preview, k));
        }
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
    if editing(s, id) && can_edit(s, action) {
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
                .build_wrapped(k)
                .key(format!("edit-letter-{id}")),
        );
    } else if can_edit(s, action) {
        // Every other write changes in place on the card, then runs as changed.
        let (start, action) = (editing_key(id), action.clone());
        choices.push(keeps_typing(
            crate::theme::Button::new(tr("修改"))
                .variant(ButtonVariant::Neutral)
                .disabled(disabled)
                .on_press(move |s: &mut State| {
                    for (at, _, was) in leaves(&action) {
                        if editable(&action, &at, &was) {
                            *s.edit_mut(&format!("{start}{at}")) = rune::TextEdit::new(typed(&was));
                        }
                    }
                    s.edits.insert(start.clone(), rune::TextEdit::default());
                })
                .build_wrapped(k)
                .key(format!("edit-{id}"))
                .focus_return(format!("edit-cancel-{id}")),
            PHONE,
        ));
    }
    let custom_card = s.hooks.decorators().approval_card(action);
    choices.push(decision(
        format!("approve-{id}"),
        caption(action),
        ButtonVariant::Submit,
        disabled || expired || !approve_ready(s, action),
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
                payload_hash: custom_card
                    .and_then(|card| card.payload_hash)
                    .unwrap_or_else(|| hash.into()),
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
        let mut typed = false;
        s.edits.retain(|key, edit| {
            let form = key == &prefix || key.starts_with(&format!("{prefix}/"));
            typed |= form && edit.focused;
            !form
        });
        // Whoever typed in the form goes on in the message box, as after a queued message.
        s.composer.focused |= typed && !PHONE;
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
        keeps_typing(
            crate::theme::Button::new(tr("取消"))
                .variant(ButtonVariant::Ghost)
                .disabled(disabled)
                .on_press(cancel)
                .build_wrapped(k)
                .key(format!("edit-cancel-{id}"))
                .focus_return(format!("edit-{id}")),
            PHONE,
        ),
        keeps_typing(
            crate::theme::Button::new(tr("保存并批准"))
                .variant(ButtonVariant::Submit)
                .disabled(disabled || is_expired(&action) || !ready)
                .on_press(move |s: &mut State| {
                    let Some(changes) =
                        changes(s, &action, &approval).filter(|_| s.ready && !s.busy)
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
                .build_wrapped(k)
                .key(format!("edit-approve-{id}"))
                .focus_return(format!("edit-{id}")),
            PHONE,
        ),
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
    keeps_typing(
        crate::theme::Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press(move |s: &mut State| {
                if s.ready && !s.busy {
                    s.dispatch(action.clone());
                }
            })
            .build_wrapped(k)
            .key(key),
        PHONE,
    )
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
                    s.toggle_edit_flag(&toggle_flag);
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
            .as_list()
            .iter()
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
    let subject = body
        .str_nonempty("subject")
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
    let reply = if let Some(id) = body.str_nonempty("reply_to") {
        let folder = request["query"].str_nonempty("folder").unwrap_or("INBOX");
        Some(mail_target(
            live,
            Some(folder),
            &folder_name(folder, folders),
            id,
        ))
    } else {
        body.str_nonempty("in_reply_to").map(str::to_owned)
    };
    if let Some(reply) = reply {
        rows.dot("approval-mail-reply-target", "回复", reply);
    }
    if let Some(id) = body.str_nonempty("draft") {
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
    for (i, path) in body
        .list("files")
        .iter()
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
    let folder = request["query"].str_nonempty("folder").unwrap_or("INBOX");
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
        if let Some(to) = body.str_nonempty("move_to") {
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
mod tests;
