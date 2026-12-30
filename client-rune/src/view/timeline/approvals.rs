//! Approval details from the redacted chat projection.
use super::super::{icon_key::keeps_typing, quota::PHONE};
use super::*;
use crate::mail_operations::{Folder, Mailbox, Scope, role_name};
use genmubot_client_core::i18n::t;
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

/// Why a write waits for this card although a Bot may be set to go ahead on its own.
pub(super) fn why(_action: &Value, _k: &Kit) -> Option<El> {
    None
}

pub(in crate::view) fn connector<'a>(s: &'a State, id: &'a str) -> &'a str {
    s.boot
        .list("connectors")
        .iter()
        .find(|connector| connector["id"] == id)
        .and_then(|connector| connector["name"].as_str())
        .unwrap_or(id)
}

pub(super) fn is_connected(s: &State, id: &str) -> bool {
    s.boot
        .list("connectors")
        .iter()
        .any(|connector| connector["id"] == id && connector["status"] == "connected")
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
    if is_mail_letter(action) && s.mail.session.is_some() {
        let island = mail_island(&action["request"]);
        if s.mail.session != s.backend_session
            || !s.mail.boxes.get(island).is_some_and(|b| {
                !b.relogin
                    && !b.needs_refresh
                    && b.status
                        .as_ref()
                        .is_some_and(|status| status.address.is_some())
            })
        {
            return false;
        }
    }
    if action["request"]["method"] == "RESOURCE_CHANGE" {
        let p = &action["request"]["body"];
        let has = |key| !value(p, key).trim().is_empty();
        return action["connector"] == COMPANY_SPACE
            && has("name")
            && match value(&action["request"], "path") {
                "/service/draft" | "/service/publish" => {
                    let publish = action["request"]["path"] == "/service/publish";
                    has("title")
                        && has("locale")
                        && has("project")
                        && value(p, "link").starts_with("https://")
                        && p["action"] == if publish { "publish" } else { "draft" }
                        && ((!publish && p["id"].is_null() && p["revision"].is_null())
                            || (p["id"].is_u64() && p["revision"].is_u64()))
                        && p["changes"].as_array().is_some_and(|list| {
                            (publish || !list.is_empty())
                                && list.iter().all(|item| {
                                    !value(item, "field").is_empty()
                                        && item["before"].is_string()
                                        && item["after"].is_string()
                                })
                        })
                }
                "/reports/daily" | "/reports/widget" => {
                    let daily = action["request"]["path"] == "/reports/daily";
                    has("member")
                        && match value(p, "source") {
                            "links" => {
                                matches!(p["days"].as_u64(), Some(1 | 3 | 7 | 14 | 30 | 60 | 90))
                            }
                            "google_ads" | "meta_ads" | "x_ads" => {
                                p["days"].is_null() && has("customer_id")
                            }
                            _ => false,
                        }
                        && if daily {
                            p["action"] == "daily"
                                && chrono::NaiveTime::parse_from_str(value(p, "time"), "%H:%M")
                                    .is_ok()
                        } else {
                            p["action"] == "widget" && p["time"].is_null()
                        }
                }
                "/files/select" => p["action"] == "select" && has("path") && p["size"].is_u64(),
                "/files/deliver" => {
                    p["action"] == "deliver"
                        && has("path")
                        && has("destination")
                        && p["size"].is_u64()
                }
                _ => false,
            };
    }
    if action["request"]["method"] == "AD_CHANGE" {
        let preview = &action["request"]["body"];
        let provider = value(action, "connector");
        let op = value(preview, "action");
        let target = value(preview, "proposed_status");
        let lines = provider == "x_ads" && preview["budget_scope"] == "line_item";
        let present = |key| !value(preview, key).trim().is_empty();
        if !matches!(provider, "google_ads" | "meta_ads" | "x_ads")
            || value(&action["request"], "path") != format!("/campaign/{op}")
            || ![
                "customer_id",
                "account",
                "name",
                "time_zone",
                "currency",
                "proposed_status",
            ]
            .into_iter()
            .all(present)
            || (!lines && (!present("start") || !present("proposed_budget")))
            || (op != "create"
                && (!present("campaign_id")
                    || !present("status")
                    || !lines && !present("current_budget")))
        {
            return false;
        }
        return match op {
            "create" => match provider {
                "x_ads" => target == "DRAFT" && lines && present("funding_id"),
                "google_ads" => {
                    target == "PAUSED" && present("end") && preview["eu_political"].is_boolean()
                }
                _ => target == "PAUSED" && present("end") && present("objective"),
            },
            "budget" => !lines && preview["status"] == target,
            "enable" => {
                if provider == "google_ads" {
                    target == "ENABLED"
                } else {
                    target == "ACTIVE"
                }
            }
            "pause" => target == "PAUSED",
            _ => false,
        };
    }
    if let Some(card) = s.hooks.decorators().approval_card(action) {
        return card.ready;
    }
    !(action
        .get("gmail_preview")
        .is_some_and(|preview| !preview["body"].is_object())
        || action["connector"] == "computer" && computer(action).is_none()
        || action["connector"] == SSH_DEPLOY && ssh_request(action).is_none())
}

/// What the card says on top (app mark, title, what it does in small type) and in its middle.
/// All of it in words: an approval never shows code, so no method, no path, no JSON.
pub(super) struct Parts {
    pub app: El,
    pub title: El,
    pub detail: Option<El>,
    pub body: Vec<El>,
    // The action and the visible target, resolved by the same branch as the preview.
    pub confirm: Option<(String, String)>,
}

impl Parts {
    fn confirming(mut self, verb: String, target: &str) -> Self {
        self.confirm = Some((verb, target.to_owned()));
        self
    }
}

/// One value a request carries under its name; a list's items stay apart.
#[derive(Debug, PartialEq)]
struct Fact {
    name: String,
    said: Vec<Said>,
}

/// What one item says, and in the column beside it what else it carries, each value under its
/// name (a paragraph's kind needs none).
#[derive(Debug, Default, PartialEq)]
struct Said {
    words: String,
    more: Vec<(String, String)>,
}

impl Fact {
    fn new(name: impl Into<String>, words: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            said: vec![Said {
                words: words.into(),
                more: Vec::new(),
            }],
        }
    }
}

/// A field's name in words: the ones most services share in the reader's language, any other as
/// the service writes it.
fn field_name(key: &str) -> String {
    tr(match key {
        "parent" => "上级",
        "page" | "page_id" => "页面",
        "database" | "database_id" => "数据库",
        "title" | "summary" => "标题",
        "name" => "名称",
        "children" | "content" | "text" | "markdown" => "内容",
        "body" => "正文",
        "description" => "说明",
        "tags" | "labels" => "标签",
        "public" => "公开",
        "status" => "状态",
        "date" => "日期",
        "start" | "start_time" => "开始时间",
        "end" | "end_time" => "结束时间",
        "timeZone" | "time_zone" | "timezone" => "时区",
        "location" => "地点",
        "attendees" => "参与者",
        "url" | "link" => "链接",
        "branch" => "分支",
        "authors" => "作者",
        "notes" => "备注",
        "type" => "类型",
        // A name that cannot be seen is quoted.
        _ if key.replace('_', " ").trim().is_empty() => return format!("{key:?}"),
        _ => return key.replace('_', " "),
    })
}

/// Names that only say "the value is here": inside a named field they add nothing.
fn is_plain_name(key: &str) -> bool {
    matches!(key, "content" | "text" | "dateTime" | "date_time")
}

/// A nested field's name after the one it is in.
fn name_in(name: &str, key: &str) -> String {
    // What holds a record's own fields is not a field.
    if name.is_empty() || name == "properties" {
        return field_name(key);
    }
    let inner = field_name(key);
    // Chinese and Japanese words need no space between them.
    let wide = |c: Option<char>| c.is_some_and(|c| ('\u{3040}'..='\u{9fff}').contains(&c));
    // Its last word already, and not only the end of one (`unpublish`, `publish`).
    let said = name.strip_suffix(&inner).is_some_and(|rest| {
        let last = rest.chars().last();
        wide(last) || !last.is_some_and(char::is_alphanumeric)
    });
    if is_plain_name(key) || said {
        return name.to_owned();
    }
    let gap = if wide(name.chars().last()) && wide(inner.chars().next()) {
        ""
    } else {
        " "
    };
    format!("{name}{gap}{inner}")
}

/// `{"type": "text", "text": …}`: a kind that only repeats the name of the field beside it.
/// `{"object": "block"}` is what a page's service calls each of its parts; alone it is all there is.
fn repeats(fields: &serde_json::Map<String, Value>, key: &str, value: &Value) -> bool {
    if key == "object" && value == "block" && fields.len() > 1 {
        return true;
    }
    key == "type"
        && value.as_str().is_some_and(|kind| {
            fields.contains_key(kind) && field_name(kind) != kind.replace('_', " ")
        })
}

/// What a part of a page is, in words. They need no name before them.
fn part_kind(key: &str, value: &Value) -> Option<String> {
    let kind = value.as_str().filter(|_| key == "type")?;
    Some(tr(match kind {
        "paragraph" => "段落",
        "heading_1" | "heading_2" | "heading_3" => {
            return Some(format!("{} {}", tr("标题"), &kind[8..]));
        }
        "bulleted_list_item" | "numbered_list_item" => "列表",
        "to_do" => "待办",
        "quote" => "引用",
        "code" => "代码",
        "image" => "图片",
        "table" => "表格",
        "divider" => "分隔线",
        _ => return None,
    }))
}

/// A value that holds nothing further, in words.
fn plain(value: &Value) -> String {
    match value {
        Value::String(said) if said.is_empty() => tr("空文字"),
        Value::String(said) => said.clone(),
        Value::Bool(yes) => tr(if *yes { "是" } else { "否" }),
        Value::Number(n) => n.to_string(),
        Value::Null => tr("空值"),
        Value::Array(_) => tr("空列表"),
        Value::Object(_) => tr("空对象"),
    }
}

/// A request's fields as facts. What only holds others (an object, a list) gets no line of its
/// own, and every value it holds is still said.
fn read(name: &str, value: &Value, out: &mut Vec<Fact>) {
    match value {
        Value::Object(fields) if !fields.is_empty() => {
            for (key, item) in ordered(fields) {
                if !repeats(fields, key, item) {
                    read(&name_in(name, key), item, out);
                }
            }
        }
        Value::Array(items) if !items.is_empty() => out.push(Fact {
            name: name.to_owned(),
            said: items.iter().map(item).collect(),
        }),
        value => out.push(Fact::new(name, plain(value))),
    }
}

/// Whether a field only holds what its item says, so its name may go unsaid. Any other name can
/// change what the value means (`insert` or `delete`, `from` or `to`).
fn only_holds(fields: &serde_json::Map<String, Value>, key: &str) -> bool {
    matches!(key, "content" | "text" | "rich_text")
        // `{"type": "paragraph", "paragraph": …}`: the kind is said instead.
        || fields
            .get("type")
            .is_some_and(|kind| kind == key && !repeats(fields, "type", kind))
}

/// One item of a list: its text first, the rest as names and values.
fn item(value: &Value) -> Said {
    /// `name` is what has to be said of the way to `value`, `at` the way itself.
    fn walk(name: &str, at: &str, value: &Value, lead: &mut Option<String>, said: &mut Said) {
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                for (key, item) in ordered(fields) {
                    if repeats(fields, key, item) {
                        continue;
                    }
                    if let Some(kind) = part_kind(key, item) {
                        said.more.push((name.to_owned(), kind));
                        continue;
                    }
                    // What an item is called needs no name either, unless something leads already.
                    let unsaid = only_holds(fields, key)
                        || at.is_empty()
                            && lead.is_none()
                            && item.is_string()
                            && matches!(key.as_str(), "title" | "name" | "email");
                    let inner = if unsaid {
                        name.to_owned()
                    } else {
                        format!("{name} {}", field_name(key)).trim().to_owned()
                    };
                    walk(&inner, &format!("{at}/{key}"), item, lead, said);
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for item in items {
                    walk(name, at, item, lead, said);
                }
            }
            // Only one field goes without its name, or two would read as one text.
            value if name.is_empty() && lead.as_deref().is_none_or(|lead| lead == at) => {
                if lead.replace(at.to_owned()).is_some() {
                    said.words.push('\n');
                }
                said.words.push_str(&plain(value));
            }
            value => {
                let name = match at.rsplit_once('/') {
                    Some((_, own)) if name.is_empty() => field_name(own),
                    _ => name.to_owned(),
                };
                said.more.push((name, plain(value)));
            }
        }
    }
    let mut said = Said::default();
    walk("", "", value, &mut None, &mut said);
    said
}

/// The names' column, as wide as the longest of them asks, within reason.
fn names_width<'a>(k: &Kit, names: impl Iterator<Item = &'a str>) -> f32 {
    let face = panels::general::label_font(k);
    names
        .map(|name| rune::text::measure(name, &[], face, None).0.ceil())
        .fold(32., f32::max)
        .min(crate::theme::line(k, 128.))
}

/// A name in its column, level with the first `high` points of what stands beside it, wrapping
/// cleanly onto two lines when the card is too narrow for side-by-side columns.
fn named(k: &Kit, width: f32, high: f32, name: String, beside: El) -> El {
    let name = text(name)
        .font(panels::general::label_font(k))
        .color(k.c.text_muted)
        .wrap_anywhere()
        .shrink()
        .min_w(0.);
    panels::settings_line()
        .flex_wrap()
        .items_start()
        .py(4.)
        .gaps(2., crate::view::field::BETWEEN)
        .child(
            row()
                .grow(0.001)
                .flex_basis(width)
                .min_w(0.)
                .min_h(high)
                .center_y()
                .child(name),
        )
        .child(
            row()
                .grow(1.)
                .flex_basis(crate::view::field::CONTROL)
                .min_w(0.)
                .child(beside.grow(1.).shrink().min_w(0.)),
        )
}

fn fact(k: &Kit, width: f32, fact: Fact) -> El {
    let face = rune::TextStyle {
        weight: 400.,
        ..panels::general::label_font(k)
    };
    let words = |words: String| {
        text(words)
            .font(face)
            .color(k.c.text_base)
            .wrap_anywhere()
            .selectable(true)
    };
    // Short items of a list (tags, names) stand side by side, each on its own chip, so where one
    // ends is plain; longer ones each take a line.
    let chips = fact.said.len() > 1
        && fact
            .said
            .iter()
            .all(|one| one.more.is_empty() && one.words.chars().count() <= 24);
    let beside = if chips {
        row()
            .gap(6.)
            .flex_wrap()
            .children(fact.said.into_iter().map(|one| {
                row()
                    .my(-1.)
                    .px(6.)
                    .py(1.)
                    .radius(crate::theme::radius::SM)
                    .fill(crate::theme::raised_fill(k).alpha(1.))
                    .child(words(one.words))
            }))
    } else {
        // What else an item carries has a column of its own; a phone has no room for one.
        let wide = |words: &str| rune::text::measure(words, &[], face, None).0.ceil();
        let more = fact.said.iter().filter(|one| !one.words.is_empty());
        let more = more
            .flat_map(|one| &one.more)
            .map(|(name, value)| wide(name) + 8. + wide(value))
            .fold(0., f32::max)
            .min(240.);
        col().gap(6.).children(fact.said.into_iter().map(|one| {
            // A name and its value are pieces of their own: no value can look like another field.
            let basis = match one.more.as_slice() {
                [(label, _)] if label.is_empty() => wide(&one.words).min(140.),
                _ => 140.,
            };
            let side = (!one.more.is_empty()).then(|| {
                col()
                    .min_w(0.)
                    .gap(2.)
                    .children(one.more.into_iter().map(|(name, value)| {
                        let kind = name.is_empty();
                        let value = words(value).shrink().min_w(0.);
                        let value = if kind {
                            value.color(k.c.text_muted)
                        } else {
                            value
                        };
                        let name = words(name).color(k.c.text_muted).max_w_frac(0.5);
                        row()
                            .w_full()
                            .min_w(0.)
                            .gap(8.)
                            .items_start()
                            .children((!kind).then_some(name))
                            .child(value)
                    }))
            });
            let said = !one.words.is_empty();
            if !said {
                return col()
                    .w_full()
                    .min_w(0.)
                    .items_start()
                    .children(side.map(|side| side.w_full()));
            }
            row()
                .w_full()
                .min_w(0.)
                .gaps(4., 16.)
                .flex_wrap()
                .items_start()
                .child(
                    words(one.words)
                        .grow(1.)
                        .flex_basis(basis)
                        .shrink()
                        .min_w(0.),
                )
                .children(side.map(|side| side.grow(0.001).flex_basis(more).min_w(0.)))
        }))
    };
    named(k, width, 24., fact.name, beside.py(2.9))
}

/// The whole redacted payload, names in one column and values in the next, scrollable.
fn facts(rows: Vec<Fact>, k: &Kit) -> El {
    let width = names_width(k, rows.iter().map(|row| row.name.as_str()));
    let lines = rows.into_iter().map(|row| fact(k, width, row)).collect();
    let list = panels::inset_list(k, lines)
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
    let mut rows = CardBuilder::default();
    // Who it says it is from and where an answer goes are part of what is approved.
    for (field, name, key) in [
        ("from", "发件人", "approval-mail-sender"),
        ("reply_to", "回信地址", "approval-mail-reply-to"),
    ] {
        rows.fact(key, name, said(field));
    }
    mail_recipients(&mut rows, said("to"), said("cc"), said("bcc"));
    rows.fact(
        "approval-mail-subject",
        "邮件主题",
        &mail_subject(Some(said("subject")), "（无主题）"),
    );
    // Every part that is read as the letter. A reader shows the laid-out one, so that comes
    // first; a plain one that says something else is shown too, under its name.
    let body = &letter["body"];
    if !body.is_object() {
        rows.danger(
            "approval-gmail-unavailable",
            tr("无法完整展示这封邮件，请改用纯文字或简化内容后重新申请批准。"),
        );
        return rows.section(k, "approval-gmail-message");
    }
    let (laid_out, plain) = (value(body, "laid_out"), value(body, "plain"));
    let both = !laid_out.trim().is_empty();
    if both {
        rows.fact("approval-mail-laid-out", "正文", laid_out.trim());
    }
    if !plain.trim().is_empty() && !plain.split_whitespace().eq(laid_out.split_whitespace()) {
        let name = if both { "纯文字版" } else { "正文" };
        rows.fact("approval-mail-plain", name, plain.trim());
    }
    push_mail_files(&mut rows, letter.list("files"), false);
    rows.section(k, "approval-gmail-message")
}

/// The tools services share, in the reader's language; any other keeps the name it came with.
fn tool_name(path: &str) -> Option<String> {
    let name = path.trim_start_matches('/').replace('-', "_");
    let name = name.trim_start_matches("notion_").trim_end_matches('s');
    Some(tr(match name {
        "create_page" => "新建页面",
        "update_page" | "patch_page" => "编辑页面",
        "delete_page" => "删除页面",
        "create_event" => "创建日程",
        "send_message" | "post_message" => "发送消息",
        "create_comment" | "add_comment" => "写评论",
        _ => return None,
    }))
}

fn use_tool(path: &str) -> String {
    t(
        "使用工具 {0}",
        &[&path.trim_start_matches('/').replace('_', " ")],
    )
}

/// What a request does, as one verb. A widget's own confirm card says it the same way.
pub(in crate::view) fn doing(method: &str, path: &str) -> String {
    match method {
        "TOOL" => tool_name(path).unwrap_or_else(|| use_tool(path)),
        "POST" => tr("提交"),
        "PUT" | "PATCH" => tr("修改"),
        "DELETE" => tr("删除"),
        _ => tr("操作"),
    }
}

/// Where a write goes comes before what it says: fields named so lead, in this order, wherever a
/// service puts them (mail's recipients, a Slack channel, a calendar and its event, a repository
/// and its branch or number, the page a new one goes under), then its title and its words.
const LEADING: [&str; 32] = [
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
    "parent",
    "properties",
    "title",
    "subject",
    "summary",
    "name",
    "body",
    "content",
    "text",
    "children",
    "start",
    "start_time",
    "end",
    "end_time",
];

/// An object's fields: where, then what, then the rest.
fn ordered(fields: &serde_json::Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut all: Vec<_> = fields.iter().collect();
    all.sort_by_key(|(name, _)| {
        LEADING
            .iter()
            .position(|first| first == name)
            .unwrap_or(LEADING.len())
    });
    all
}

/// Where in the service a path lands, read in words: a GitHub repository with its PR, issue or
/// branch, a calendar with its event.
fn place(request: &Value) -> Vec<Fact> {
    let parts: Vec<&str> = value(request, "path")
        .trim_matches('/')
        .split('/')
        .collect();
    let mut shown = Vec::new();
    if let ["repos", owner, repo, rest @ ..] = parts.as_slice() {
        shown.push(Fact::new(tr("仓库"), format!("{owner}/{repo}")));
        match rest {
            ["pulls", number, ..] => shown.push(Fact::new("PR", format!("#{number}"))),
            ["issues", number, ..] => shown.push(Fact::new("Issue", format!("#{number}"))),
            ["git", "refs", "heads", branch @ ..] if !branch.is_empty() => {
                shown.push(Fact::new(tr("分支"), branch.join("/")))
            }
            _ => {}
        }
    }
    for pair in parts.windows(2) {
        match pair {
            ["calendars", calendar] => shown.push(Fact::new(tr("日历"), (*calendar).to_owned())),
            ["events", event] => shown.push(Fact::new(tr("日程"), (*event).to_owned())),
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
        // A tool's own name is in the verb. A letter read out of its source (`raw`) is called one
        // above, which says the owner's own outbox.
        let path = value(request, "path").trim_matches('/');
        if value(request, "method") != "TOOL"
            && !path.is_empty()
            && !(omit.contains(&"raw") && path == "users/me/messages/send")
        {
            let place = match path {
                "files" => tr("文件"),
                _ => path.replace('/', " › "),
            };
            shown.push(Fact::new(tr("位置"), place));
        }
        if let Some(query) = request.get("query") {
            if let Some(fields) = query.as_object().filter(|fields| !fields.is_empty()) {
                for (name, value) in ordered(fields) {
                    read(&field_name(name), value, &mut shown);
                }
            } else {
                read(&tr("查询参数"), query, &mut shown);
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
                    read(&tr("协作"), value, &mut shown);
                } else {
                    read(&field_name(name), value, &mut shown);
                }
            }
        }
    } else if let Some(body) = request.get("body") {
        read(&tr("内容"), body, &mut shown);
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
    fn walk(
        at: String,
        name: String,
        value: &Value,
        out: &mut Vec<(String, String, Value)>,
        notion: bool,
    ) {
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                for (key, item) in ordered(fields) {
                    if notion && repeats(fields, key, item) {
                        continue;
                    }
                    let pointer = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
                    let label = if notion && !name.is_empty() && only_holds(fields, key) {
                        name.clone()
                    } else {
                        name_in(&name, key)
                    };
                    walk(pointer, label, item, out, notion);
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for (index, item) in items.iter().enumerate() {
                    // An only item needs no number.
                    let name = if items.len() == 1 {
                        name.clone()
                    } else {
                        format!("{name} {}", index + 1).trim().to_owned()
                    };
                    walk(format!("{at}/{index}"), name, item, out, notion);
                }
            }
            _ => out.push((at, name, value.clone())),
        }
    }
    let mut out = Vec::new();
    if request["query"].as_object().is_some_and(|q| !q.is_empty()) {
        walk(
            "/query".into(),
            String::new(),
            &request["query"],
            &mut out,
            false,
        );
    }
    match &request["body"] {
        Value::Null => {}
        body if body.is_object() || body.is_array() => walk(
            "/body".into(),
            String::new(),
            body,
            &mut out,
            action["connector"] == "notion",
        ),
        body => out.push(("/body".into(), tr("内容"), body.clone())),
    }
    // The decoded letter is the source of truth in both views.
    if action.get("gmail_preview").is_some() {
        out.retain(|(at, _, _)| at != "/body/raw");
    }
    if action["connector"] == "mail" {
        for (at, label, _) in &mut out {
            *label = tr(match at.as_str() {
                "/query/folder" => "文件夹",
                "/body/seen" => "已读",
                "/body/flagged" => "星标",
                "/body/move_to" => "移动到…",
                "/body/to" => "收件人",
                "/body/cc" => "抄送",
                "/body/bcc" => "密送",
                "/body/subject" => "邮件主题",
                "/body/text" => "正文",
                "/body/draft" => "草稿",
                "/body/forward" => "转发",
                _ => continue,
            });
        }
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
    // The letter IDs belong to this folder. A different source can mean different mail.
    if is_attached(action, at) || (action["connector"] == "mail" && at == "/query/folder") {
        return false;
    }
    if action["connector"] == "notion"
        && at.ends_with("/type")
        && part_kind("type", value).is_some()
    {
        // A typed Notion block includes a payload under its type's key. Only the
        // shorthand text blocks can change kind without restructuring that payload.
        let parent = action["request"].pointer(at.trim_end_matches("/type"));
        return parent.is_some_and(|block| {
            block["text"].is_string()
                && block.get(value.as_str().unwrap_or_default()).is_none()
                && TEXT_KINDS.contains(&value.as_str().unwrap_or_default())
        });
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
    // Letters have their own composer. The generic field editor cannot take over
    // a forward or attachments that live on another computer.
    if is_mail_letter(action) {
        return false;
    }
    !matches!(
        value(action, "connector"),
        "question" | "computer" | "report" | COMPANY_SPACE | PERMISSION
    ) && s.hooks.decorators().approval_card(action).is_none()
        && ["POST", "PUT", "PATCH", "DELETE", "TOOL"].contains(&value(&action["request"], "method"))
        && action["status"] == "pending"
        && action["request"].is_object()
        && approve_ready(s, action)
        && leaves(action).iter().any(|(at, _, value)| {
            editable(action, at, value)
                && options(s, action, at, value).is_none_or(|choices| choices.len() > 1)
        })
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

fn valid_number_text(text: &str) -> bool {
    serde_json::from_str::<Value>(text.trim())
        .ok()
        .is_some_and(|v| v.is_number())
}

fn first_invalid_number(s: &State, action: &Value, id: &str) -> Option<String> {
    for (at, _, was) in leaves(action) {
        if editable(action, &at, &was) && was.is_number() {
            let key = format!("{}{at}", editing_key(id));
            if !valid_number_text(&s.edit(&key).text) {
                return Some(key);
            }
        }
    }
    None
}

const TEXT_KINDS: [&str; 5] = ["paragraph", "heading_1", "heading_2", "heading_3", "quote"];

// Pair the connector's original value with the same localized name as the summary.
fn options(s: &State, action: &Value, at: &str, was: &Value) -> Option<Vec<(String, String)>> {
    let raw = was.as_str()?;
    if action["connector"] == "notion" && at.ends_with("/type") && TEXT_KINDS.contains(&raw) {
        return Some(
            TEXT_KINDS
                .into_iter()
                .map(|kind| {
                    (
                        kind.to_owned(),
                        part_kind("type", &Value::from(kind)).unwrap(),
                    )
                })
                .collect(),
        );
    }
    if action["connector"] != "mail" || at != "/body/move_to" {
        return None;
    }
    let folders = mail_change(s, action)
        .map(|change| change.folders)
        .unwrap_or_default();
    let source = action["request"]["query"]
        .str_nonempty("folder")
        .unwrap_or("INBOX");
    let mut choices = vec![(raw.to_owned(), folder_name(raw, &folders))];
    for folder in &folders {
        if folder.name != raw && folder.name != source {
            choices.push((folder.name.clone(), folder_name(&folder.name, &folders)));
        }
    }
    Some(choices)
}

/// The open list is a sibling of the timeline so it can extend beyond the card.
pub(in crate::view) fn editor_menu(s: &State, k: &Kit) -> Option<[El; 2]> {
    let key = &s.edits.get(crate::view::SELECT_OPEN)?.text;
    let (id, path) = key.strip_prefix("approval-edit-")?.split_once('/')?;
    let at = format!("/{path}");
    let action = s
        .messages
        .iter()
        .rev()
        .map(|m| &m["action"])
        .chain(&s.waiting)
        .find(|a| a["id"] == id && a["status"] == "pending")?;
    if !editing(s, id) || s.busy || !s.ready || !can_edit(s, action) {
        return None;
    }
    let (_, label, was) = leaves(action).into_iter().find(|(p, _, _)| p == &at)?;
    let choices = options(s, action, &at, &was)?;
    let current = choices.iter().position(|(raw, _)| *raw == s.edit(key).text);
    let (values, labels): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
    let bind = key.clone();
    Some(crate::view::select_menu(
        s,
        k,
        key,
        &label,
        &labels,
        current,
        132.,
        move |s, i, _| {
            if let Some(edit) = s.edits.get_mut(&bind) {
                *edit = rune::TextEdit::new(&values[i]);
            }
        },
    ))
}

/// The request's values laid out to change in place: the text and numbers in fields, a yes or no
/// as a switch, what cannot change (too long to show, masked) as it is.
fn editor(s: &State, action: &Value, k: &Kit) -> El {
    let id = value(action, "id").to_owned();
    let disabled = !s.ready || s.busy;
    let mut fields = Vec::new();
    let shown = place(&action["request"]);
    let values = leaves(action);
    let width = names_width(k, values.iter().map(|(_, name, _)| name.as_str()));
    for (at, name, was) in values {
        let key = format!("{}{at}", editing_key(&id));
        let field = if !editable(action, &at, &was) {
            let said = if action["connector"] == "mail" && at == "/query/folder" {
                mail_change(s, action)
                    .map(|change| change.folder)
                    .unwrap_or_else(|| folder_name(was.as_str().unwrap_or_default(), &[]))
            } else if action["connector"] == "notion" && at.ends_with("/type") {
                part_kind("type", &was).unwrap_or_else(|| plain(&was))
            } else {
                plain(&was)
            };
            let said = if said.chars().count() > EDITABLE {
                t(
                    "{0} 字，太长，不能在这里改",
                    &[&said.chars().count().to_string()],
                )
            } else {
                said
            };
            fact(k, width, Fact::new(name, said)).key(format!("approval-fixed-{at}"))
        } else if let Some(choices) = options(s, action, &at, &was) {
            let current = &s.edit(&key).text;
            let shown = choices
                .iter()
                .find(|(raw, _)| raw == current)
                .map_or(current, |(_, name)| name);
            if choices.len() == 1 {
                fact(k, width, Fact::new(name, shown.clone())).key(format!("approval-fixed-{at}"))
            } else {
                let control = crate::view::select_field(
                    k,
                    &format!("{key}-trigger"),
                    &name,
                    shown,
                    crate::view::select_open(s, &key),
                    disabled,
                    move |s| crate::view::toggle_select(s, &key),
                );
                panels::settings_line()
                    .py(4.)
                    .child(crate::view::field::field(k, name, false, control))
                    .key(format!("approval-field-{at}"))
            }
        } else if was.is_boolean() {
            let yes = s.edit(&key).text == "true";
            let flip = key.clone();
            let toggle = crate::theme::Toggle::new(yes)
                .label(name)
                .disabled(disabled)
                .on_toggle(move |s: &mut State| {
                    let yes = s.edit(&flip).text == "true";
                    *s.edit_mut(&flip) = rune::TextEdit::new(if yes { "false" } else { "true" });
                })
                .build(k)
                .w_full()
                .min_h(32.);
            panels::settings_line()
                .py(4.)
                .child(toggle)
                .key(format!("approval-field-{at}"))
        } else {
            let (bind, line) = (key.clone(), key.clone());
            let edit = s.edit(&key);
            let bad_number = was.is_number() && !valid_number_text(&edit.text);
            let area = rune_kit::TextArea::new(&edit)
                .label(name.clone())
                .width(None)
                .auto_grow(1, 8)
                .plain()
                .disabled(disabled)
                .on_edit(move |s: &mut State| s.edit_mut(&bind))
                // Return is a new line here, as in any text a letter or a page carries.
                .on_key(move |s: &mut State, event, _| {
                    if s.edits.get(&line).is_some_and(|e| e.preedit().is_some())
                        || event.key != rune::Key::Enter
                        || event.mods.cmd
                        || event.mods.ctrl
                    {
                        return false;
                    }
                    s.edit_mut(&line).insert("\n");
                    true
                })
                .build(k)
                .w_full();
            let mut state = crate::view::field::state(s, &key, &edit).disabled(disabled);
            if bad_number {
                state = state.invalid(true);
            }
            let mut well = crate::theme::well_state(k, area, state).px(8.);
            if !edit.focused && !state.invalid {
                // Paper on the tint, as a form in a reply.
                well = well.fill(crate::theme::raised_fill(k).alpha(1.));
            }
            let control = if bad_number {
                col()
                    .w_full()
                    .gap(4.)
                    .child(well)
                    .child(crate::view::field::field_error(k, tr("回答格式无效")))
            } else {
                well
            };
            panels::settings_line()
                .py(4.)
                .child(crate::view::field::field(k, name, false, control))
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
        .children((!fields.is_empty()).then(|| panels::inset_list(k, fields)))
}

/// Declarative approval detail row shared across all connector renderers.
#[derive(Default)]
struct DetailLine {
    key: Option<String>,
    label: Option<String>,
    secondary: Option<String>,
    text: String,
    danger: bool,
    mono: bool,
    copy: bool,
    accent: bool,
}

fn render_detail_lines(k: &Kit, lines: impl IntoIterator<Item = DetailLine>) -> Vec<El> {
    let (mut out, mut fields) = (Vec::new(), Vec::new());
    for line in lines {
        if !line.danger
            && let Some(name) = line.label
        {
            let mut fact = Fact::new(name, line.text);
            if let Some(id) = line.secondary {
                fact.said[0].more.push((String::new(), id));
            }
            fields.push((line.key, fact));
            continue;
        }
        if !fields.is_empty() {
            out.push(keyed_facts(k, std::mem::take(&mut fields)));
        }
        let el = if line.danger {
            super::super::notice::danger(k, line.text)
        } else if line.mono {
            label(line.text, k).font(font(k, 12.0, 400.0).mono())
        } else if line.copy {
            copy(line.text, k)
        } else if line.accent {
            label(line.text, k).color(k.c.text_accent)
        } else {
            label(line.text, k)
        };
        out.push(line.key.map_or(el.clone(), |key| el.key(key)));
    }
    if !fields.is_empty() {
        out.push(keyed_facts(k, fields));
    }
    out
}

fn keyed_facts(k: &Kit, fields: Vec<(Option<String>, Fact)>) -> El {
    let width = names_width(k, fields.iter().map(|(_, row)| row.name.as_str()));
    let line = |(key, row): (Option<String>, Fact)| {
        let line = fact(k, width, row);
        match key {
            Some(key) => line.key(key),
            None => line,
        }
    };
    panels::inset_list(k, fields.into_iter().map(line).collect())
}

enum CardItem {
    Line(DetailLine),
    El(El),
}

fn render_card_body(k: &Kit, items: Vec<CardItem>) -> Vec<El> {
    let (mut out, mut pending) = (Vec::new(), Vec::new());
    for item in items {
        match item {
            CardItem::Line(line) => pending.push(line),
            CardItem::El(el) => {
                out.extend(render_detail_lines(k, std::mem::take(&mut pending)));
                out.push(el);
            }
        }
    }
    out.extend(render_detail_lines(k, pending));
    out
}

#[derive(Default)]
struct CardBuilder(Vec<CardItem>);

impl CardBuilder {
    fn line_opt(&mut self, key: &str, text: impl Into<String>, f: impl FnOnce(&mut DetailLine)) {
        let mut line = DetailLine {
            key: (!key.is_empty()).then(|| key.to_owned()),
            text: text.into(),
            ..Default::default()
        };
        f(&mut line);
        self.0.push(CardItem::Line(line));
    }
    fn line(&mut self, key: impl AsRef<str>, words: impl Into<String>) {
        self.line_opt(key.as_ref(), words, |_| {});
    }
    fn accent(&mut self, key: &str, words: impl Into<String>) {
        self.line_opt(key, words, |l| l.accent = true);
    }
    fn copy(&mut self, key: impl AsRef<str>, words: impl Into<String>) {
        self.line_opt(key.as_ref(), words, |l| l.copy = true);
    }
    /// A value under its name, on the block every fact stands on. Nothing for an empty value.
    fn fact(&mut self, key: impl AsRef<str>, name: &str, val: &str) {
        if !val.is_empty() {
            self.line_opt(key.as_ref(), val, |l| l.label = Some(tr(name)));
        }
    }
    fn pair(&mut self, key: &str, label: &str, name: &str, secondary: &str) {
        if name.is_empty() || secondary.is_empty() || name == secondary {
            self.fact(key, label, if name.is_empty() { secondary } else { name });
        } else {
            self.line_opt(key, name, |l| {
                l.label = Some(tr(label));
                l.secondary = Some(secondary.to_owned());
            });
        }
    }
    fn danger(&mut self, key: &str, words: impl Into<String>) {
        self.line_opt(key, words, |l| l.danger = true);
    }
    fn push(&mut self, el: El) {
        self.0.push(CardItem::El(el));
    }
    fn extend(&mut self, els: impl IntoIterator<Item = El>) {
        self.0.extend(els.into_iter().map(CardItem::El));
    }
    fn section(self, k: &Kit, key: &str) -> El {
        col()
            .w_full()
            .gap(5.0)
            .key(key)
            .children(render_card_body(k, self.0))
    }
    fn finish(self, k: &Kit, mark: El, title: String, detail: Option<El>) -> Parts {
        Parts {
            app: super::super::action_card::app_mark(mark, k),
            title: heading(title, k),
            detail,
            body: render_card_body(k, self.0),
            confirm: None,
        }
    }
    fn icon(self, k: &Kit, glyph: &'static rune::Icon, title: String, detail: Option<El>) -> Parts {
        self.finish(
            k,
            rune::icon(glyph, 20.0).color(k.c.icon_base),
            title,
            detail,
        )
    }
}

fn is_mail_letter(action: &Value) -> bool {
    let request = &action["request"];
    let path = value(request, "path");
    action["connector"] == "mail"
        && request["method"] == "POST"
        && (path.ends_with("/send") || path.ends_with("/drafts"))
}

pub(super) fn details(s: &State, action: &Value, k: &Kit) -> Parts {
    let request = &action["request"];
    let (method, path, id) = (
        value(request, "method"),
        value(request, "path"),
        value(action, "connector"),
    );
    let name = action
        .str_nonempty("connector_name")
        .unwrap_or_else(|| connector(s, id));
    let mut rows = CardBuilder::default();
    if method == "RESOURCE_CHANGE" && id == COMPANY_SPACE {
        let p = &request["body"];
        let operation = match path {
            "/service/draft" => "存草稿",
            "/service/publish" => "公开发布",
            "/reports/daily" => "订阅日报",
            "/reports/widget" => "共享报表",
            "/files/select" => "使用原件",
            "/files/deliver" => "交付副本",
            _ => "不可用",
        };
        if path.starts_with("/service/") {
            rows.pair(
                "resource-project",
                "项目",
                value(p, "name"),
                value(p, "project"),
            );
            rows.fact("resource-locale", "语言", value(p, "locale"));
            if !p
                .list("changes")
                .iter()
                .any(|change| change["field"] == "title" && change["after"] == p["title"])
            {
                rows.fact("resource-title", "标题", value(p, "title"));
            }
            if let Some(revision) = p["revision"].as_u64() {
                rows.fact("resource-revision", "版本号", &revision.to_string());
            }
            for (index, change) in p.list("changes").iter().enumerate() {
                let label = match value(change, "field") {
                    "title" => tr("标题"),
                    "excerpt" => tr("简介"),
                    "body" => tr("内容"),
                    "category" => tr("分类"),
                    other => other.to_owned(),
                };
                rows.line_opt(
                    &format!("resource-diff-{index}"),
                    format!("{} → {}", value(change, "before"), value(change, "after")),
                    |l| l.label = Some(label),
                );
            }
            if path == "/service/publish" && action["status"] == "pending" {
                rows.push(
                    super::super::notice::caution(k, tr("批准后将公开发布当前草稿。"))
                        .key("resource-publish"),
                );
            }
            if p["id"].is_u64()
                && let Some(link) = p["link"]
                    .as_str()
                    .filter(|link| link.starts_with("https://"))
            {
                let url = link.to_owned();
                rows.push(
                    super::super::text_link(
                        k,
                        "resource-original",
                        &tr("打开原文"),
                        move |s| s.dispatch(Action::OpenUrl(url.clone())),
                    )
                    .self_start()
                    .press_on_return()
                    .help(link.to_owned()),
                );
            }
        } else if path.starts_with("/reports/") {
            let account = value(p, "customer_id");
            rows.pair(
                "resource-name",
                if account.is_empty() {
                    "名称"
                } else {
                    "广告账户"
                },
                value(p, "name"),
                account,
            );
            if let Some(days) = p["days"].as_u64() {
                rows.fact("resource-days", "首次归因", &format!("D{days}"));
            }
            if path == "/reports/daily" {
                rows.pair(
                    "resource-time",
                    "日程",
                    value(p, "time"),
                    &tr("每天（服务器时间）"),
                );
                rows.pair(
                    "resource-recipient",
                    "发送到",
                    value(p, "member"),
                    &tr("发起人的私聊"),
                );
            } else {
                rows.fact("resource-owner", "发起人", value(p, "member"));
                rows.line(
                    "resource-viewers",
                    tr("可私聊此 Bot 的成员可按本人权限查看报表。"),
                );
            }
        } else {
            if value(p, "path").rsplit('/').next() != Some(value(p, "name")) {
                rows.fact("resource-name", "名称", value(p, "name"));
            }
            rows.fact("resource-file", "文件", value(p, "path"));
            rows.fact("resource-destination", "交付目录", value(p, "destination"));
            if let Some(bytes) = p["size"].as_u64() {
                rows.fact(
                    "resource-size",
                    "大小",
                    &super::super::composer_attachments::file_size(bytes),
                );
            }
            if action["status"] == "executed"
                && path == "/files/deliver"
                && let Some(target) = p.str_nonempty("destination")
                && let Some(original) =
                    super::super::space::valid_link_path(&format!("company/{target}"))
            {
                rows.push(
                    super::super::text_link(
                        k,
                        "resource-delivery",
                        &tr("打开副本"),
                        move |s| super::super::space::go_to(s, &original),
                    )
                    .self_start()
                    .press_on_return()
                    .help(target.to_owned()),
                );
            }
            if action["status"] == "pending" {
                rows.line(
                    "resource-copy",
                    tr(if path == "/files/select" {
                        "将为这次处理暂存一份原件。"
                    } else {
                        "会另存副本，能访问交付目录的成员可以查看。"
                    }),
                );
            }
        }
        if action["status"] == "pending" && !approve_ready(s, action) {
            rows.danger("resource-missing", tr("操作信息不完整，请重新发起。"))
        }
        return rows
            .icon(
                k,
                &super::super::panels::icons::BUILDINGS,
                tr(operation),
                None,
            )
            .confirming(tr(operation), value(p, "name"));
    }
    if method == "AD_CHANGE" {
        let preview = &request["body"];
        let field = |key| value(preview, key);
        let operation = match field("action") {
            "create" if field("proposed_status") == "DRAFT" => "创建草稿",
            "create" => "创建并暂停",
            "budget" => "调整每日预算",
            "pause" => "暂停",
            "enable" => "启用投放",
            _ => "不可用",
        };
        let status = |v: &str| match v {
            "DRAFT" => tr("草稿"),
            "PAUSED" => tr("已暂停"),
            "ACTIVE" | "ENABLED" => tr("已启用"),
            _ => v.to_owned(),
        };
        let transition = |before: String, after: String| {
            if before.is_empty() || before == after {
                after
            } else {
                format!("{before} → {after}")
            }
        };
        rows.fact("ad-platform", "来源", name);
        rows.pair(
            "ad-account",
            "广告账户",
            field("account"),
            field("customer_id"),
        );
        rows.pair(
            "ad-campaign_id",
            "广告活动",
            field("name"),
            field("campaign_id"),
        );
        for (key, title) in [
            ("line_item_id", "广告组"),
            ("funding_id", "资金来源"),
            ("objective", "目标"),
        ] {
            rows.fact(format!("ad-{key}"), title, field(key));
        }
        if let Some(v) = preview["eu_political"].as_bool() {
            rows.fact(
                "ad-political",
                "欧盟政治广告",
                &tr(if v { "是" } else { "否" }),
            );
        }
        rows.fact(
            "ad-status",
            "状态",
            &transition(status(field("status")), status(field("proposed_status"))),
        );
        let unit = field("currency");
        if preview["budget_scope"] == "line_item" {
            rows.fact("ad-currency", "货币", unit);
            rows.fact("ad-budget", "每日预算", &tr("由广告组设置"));
        } else {
            let budget = transition(
                field("current_budget").to_owned(),
                field("proposed_budget").to_owned(),
            );
            rows.fact("ad-budget", "每日预算", &format!("{budget} {unit}"));
        }
        rows.fact("ad-zone", "时区", field("time_zone"));
        if preview["budget_scope"] == "line_item" {
            rows.fact("ad-time", "投放时间", &tr("由广告组设置"));
        } else {
            rows.fact("ad-start", "开始时间", field("start"));
            if field("end").is_empty() {
                rows.fact("ad-end", "结束时间", &tr("无"));
            } else {
                rows.fact("ad-end", "结束时间", field("end"));
            }
        }
        if action["status"] == "pending"
            && (field("action") == "enable"
                || field("action") == "budget" && matches!(field("status"), "ACTIVE" | "ENABLED"))
        {
            rows.push(
                super::super::notice::caution(k, tr("批准后可能产生广告费用。")).key("ad-spend"),
            );
        }
        if action["status"] == "pending" && !approve_ready(s, action) {
            rows.danger("ad-missing", tr("操作信息不完整，请重新发起。"));
        }
        return rows
            .finish(
                k,
                super::super::panels::connections::brand_mark(id, k),
                tr(operation),
                None,
            )
            .confirming(tr(operation), field("name"));
    }
    rows.fact(
        "approval-account",
        "账号",
        value(action, "connector_account"),
    );
    let change = &request["body"];
    let operation = match (id, path) {
        (COMPANY_SPACE, "/space/write") => Some("保存"),
        (COMPANY_SPACE, "/space/table") => Some("修改"),
        (COMPANY_SPACE, "/space/delete") => Some("删除"),
        (COMPANY_SPACE, "/space/move") if change["to"].is_string() => Some("移动"),
        (COMPANY_SPACE, "/space/move") => Some("重命名"),
        _ => None,
    };
    if let Some(operation) = operation {
        for (key, caption) in [("to", "移动到…"), ("name", "名称")] {
            if let Some(val) = change[key].as_str() {
                rows.fact(
                    format!("approval-company-space-{key}"),
                    caption,
                    if val.is_empty() { "/" } else { val },
                );
            }
        }
        let target = value(change, "path");
        let mut detail = label(target, k).key("approval-target");
        // A successful save can open the original through Space's normal reader checks.
        // Pending writes may not exist yet and a move's old path can point elsewhere.
        if action["status"] == "executed"
            && matches!(path, "/space/write" | "/space/table")
            && let Some(original) =
                super::super::space::valid_link_path(&format!("company/{target}"))
        {
            detail = super::super::text_link(k, "approval-target", target, move |s| {
                super::super::space::go_to(s, &original)
            })
            .help(target.to_owned());
        }
        return rows
            .icon(
                k,
                &super::super::panels::icons::BUILDINGS,
                format!("{}\u{2003}{}", tr("公司空间"), tr(operation)),
                Some(detail),
            )
            .confirming(tr(operation), target);
    }
    if id == SSH_DEPLOY {
        let detail = if let Some((target, address, user, kind)) = ssh_request(action) {
            rows.fact("approval-deployment-address", "服务器地址", &address);
            rows.fact(
                "approval-deployment-initiator",
                "发起人",
                value(action, "initiator"),
            );
            rows.fact("approval-deployment-user", "部署账号", user);
            match kind {
                SshRequest::Deploy(commit) => {
                    rows.fact("approval-deployment-commit", "发布提交", commit);
                }
                SshRequest::Operation(op) if op["operation"] == "command" => {
                    rows.fact("approval-ssh-command", "命令", value(op, "command"));
                }
                SshRequest::Operation(op) => {
                    rows.fact(
                        "approval-ssh-file",
                        "上传",
                        &format!("{} → {}", value(op, "workspace"), value(op, "remote")),
                    );
                    if let Some(dest) = op["replace"].as_str() {
                        rows.fact("approval-ssh-replace", "替换", dest);
                    }
                    let digest = value(&request["body"], "file_sha256");
                    rows.fact("approval-ssh-digest", "SHA-256", digest);
                }
                SshRequest::Import {
                    workspace,
                    host_fingerprint,
                } => {
                    rows.fact("approval-ssh-import-file", "密钥文件", workspace);
                    rows.fact("approval-ssh-import-host", "服务器指纹", host_fingerprint);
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
            }
            Some(
                label(format!("{}\u{2003}{target}", tr("SSH 服务器")), k)
                    .key("approval-deployment-target"),
            )
        } else {
            rows.danger(
                "approval-deployment-unavailable",
                t("无法读取{0}，请重试。", &[&tr("内容")]),
            );
            None
        };
        return rows.icon(
            k,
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
        return rows.icon(
            k,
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
        let reason = value(&request["body"], "reason").trim();
        return rows.icon(
            k,
            &super::super::panels::icons::SHIELD_CHECK,
            heading,
            (!reason.is_empty())
                .then(|| label(reason.to_owned(), k).key("approval-permission-wait")),
        );
    }
    if let Some(card) = s.hooks.decorators().approval_card(action) {
        for line in card.lines {
            rows.0.push(CardItem::Line(DetailLine {
                key: Some(line.key),
                label: line.label,
                text: line.text,
                danger: line.danger,
                ..Default::default()
            }));
        }
        return rows.icon(
            k,
            &super::super::panels::icons::BUILDINGS,
            card.title,
            Some(label(card.detail, k).key(card.detail_key)),
        );
    }
    if id == REPORT {
        rows.push(report(&request["body"], k));
        return rows.icon(
            k,
            &super::super::icons::PAW,
            tr("问题报告"),
            Some(label("report.genmubot.com", k).key("approval-target")),
        );
    }
    let is_letter = is_mail_letter(action);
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
    // An added service can choose the very same tool name as a built-in one.
    let unverified_tool = method == "TOOL"
        && !s
            .boot
            .list("connectors")
            .iter()
            .any(|entry| entry["id"] == id && entry["custom"].is_null());
    let detail = if summed_up {
        (!name.is_empty()).then(|| label(name, k).key("approval-target"))
    } else {
        let description = if unverified_tool {
            use_tool(path)
        } else {
            doing(method, path)
        };
        Some(label(description, k).key("approval-target"))
    };
    let brand = if id == "mail" {
        rune::icon(&super::super::panels::icons::MAIL, 20.0).color(k.c.icon_base)
    } else {
        super::super::panels::connections::brand_mark(id, k)
    };
    if editing(s, value(action, "id")) && can_edit(s, action) {
        if let Some(preview) = action.get("gmail_preview") {
            rows.push(gmail(preview, k));
        }
        rows.push(editor(s, action, k));
        return rows.finish(k, brand, title, detail);
    }
    // Only known operations can name a decision. A service's own text can describe
    // the target for readers but must never supply a verb for the button.
    let body = &request["body"];
    let confirm = if is_letter {
        Some((title.clone(), people(&body["to"])))
    } else if gmail_send {
        Some((
            title.clone(),
            value(&action["gmail_preview"], "to").to_owned(),
        ))
    } else if let Some(change) = &change {
        let verb = if method == "PATCH"
            && (body["move_to"].is_string()
                || body["seen"].is_boolean() && body["flagged"].is_boolean())
        {
            tr("修改邮件")
        } else {
            title.clone()
        };
        Some((verb, t("{0} 封邮件", &[&change.count.to_string()])))
    } else if method == "TOOL" && !unverified_tool {
        tool_name(path).map(|verb| (verb, value(body, "title").to_owned()))
    } else {
        None
    };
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
            rows.danger(
                "approval-gmail-unavailable",
                t("无法读取{0}，请重试。", &[&tr("邮件正文")]),
            );
        }
        &["raw"][..]
    } else {
        &[][..]
    };
    // A letter's or a change's folder is in the words already.
    rows.extend(asked(request, gmail_send || !summed_up, omit, k));
    let mut parts = rows.finish(k, brand, title, detail);
    parts.confirm = confirm;
    parts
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

fn approve_action(bot: &str, id: &str, payload_hash: &str, allow: bool) -> Action {
    Action::Approve {
        bot: bot.into(),
        id: id.into(),
        payload_hash: payload_hash.into(),
        allow,
    }
}

/// Reject on the left, approve on the right, after the facts that bind them. `standing` offers
/// Always allow too, where the chat that raised the action is open to check it against.
/// How long it stands, then its keys. The keys keep together: without room beside the time they
/// all go under it.
pub(super) fn foot(
    s: &State,
    action: &Value,
    id: &str,
    hash: &str,
    standing: bool,
    confirm: Option<(String, String)>,
    k: &Kit,
) -> Vec<El> {
    let keys = buttons(s, action, id, hash, standing, confirm, k);
    let keys = (!keys.is_empty()).then(|| {
        row()
            .min_w(0.0)
            .max_w_full()
            .gap(8.0)
            .center_y()
            .justify_end()
            .flex_wrap()
            .children(keys)
    });
    expiry(action, k).into_iter().chain(keys).collect()
}

fn buttons(
    s: &State,
    action: &Value,
    id: &str,
    hash: &str,
    standing: bool,
    confirm: Option<(String, String)>,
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
    let bot = value(action, "bot_id");
    let mut choices = vec![decision(
        format!("reject-{id}"),
        tr(if action["connector"] == REPORT {
            "不发送"
        } else {
            "拒绝"
        }),
        ButtonVariant::Ghost,
        disabled,
        approve_action(bot, id, hash, false),
        k,
    )];
    if standing && crate::presentation::can_keep_grant(action) {
        let grant = |key: String, label: &str, thread: bool| {
            decision(
                key,
                tr(label),
                ButtonVariant::Neutral,
                disabled || expired,
                Action::ApproveAlways {
                    id: id.into(),
                    payload_hash: hash.into(),
                    thread,
                },
                k,
            )
        };
        // An engine's step can be let through for the rest of this conversation, as in the
        // Claude Code and Codex apps.
        if action["connector"] == PERMISSION {
            choices.push(grant(
                format!("approve-thread-{id}"),
                "这个对话都允许",
                true,
            ));
        }
        choices.push(grant(format!("approve-always-{id}"), "总是允许", false));
    }
    let request = &action["request"];
    // The request does not say what a forwarded letter carries, and these files are on the
    // primary, not where the owner may be editing: such a letter is approved or declined as it is.
    let letter = is_mail_letter(action)
        && request["body"]["forward"].is_null()
        && request["body"]["files"].is_null();
    if is_mail_letter(action) && sender_failed(s, request) {
        let island = mail_island(request).to_owned();
        choices.push(card_button(
            format!("retry-letter-{id}"),
            tr("重试"),
            ButtonVariant::Neutral,
            disabled,
            move |s| {
                if let Some(scope) = mail_scope(s, &island, "INBOX", s.mail.boxes.get(&island)) {
                    if let Some(b) = s.mail.boxes.get_mut(&island) {
                        b.approval_reads
                            .retain(|_, (asked, _)| asked.address.is_some());
                    }
                    s.mail.read_approval(scope, None);
                }
            },
            k,
        ));
    } else if letter {
        let (request, approval, payload_hash) = (request.clone(), id.to_owned(), hash.to_owned());
        choices.push(card_button(
            format!("edit-letter-{id}"),
            tr("修改"),
            ButtonVariant::Neutral,
            disabled,
            move |s| {
                if !s.ready || s.busy {
                    return;
                }
                if !s.fixture && s.island_dock.companions.reviewing(&approval, &payload_hash) {
                    crate::desktop::return_to_window();
                }
                if let Some((island, draft)) = super::super::mail::prepare_take_letter(s, &request)
                {
                    s.dispatch(Action::TakeMailApproval {
                        id: approval.clone(),
                        payload_hash: payload_hash.clone(),
                        island,
                        draft,
                    });
                }
            },
            k,
        ));
    } else if can_edit(s, action) {
        // Every other write changes in place on the card, then runs as changed.
        let (start, action) = (editing_key(id), action.clone());
        choices.push(
            card_button(
                format!("edit-{id}"),
                tr("修改"),
                ButtonVariant::Neutral,
                disabled,
                move |s| {
                    for (at, _, was) in leaves(&action) {
                        if editable(&action, &at, &was) {
                            *s.edit_mut(&format!("{start}{at}")) = rune::TextEdit::new(typed(&was));
                        }
                    }
                    s.edits.insert(start.clone(), rune::TextEdit::default());
                },
                k,
            )
            .focus_return(format!("edit-cancel-{id}")),
        );
    }
    let custom_hash = s
        .hooks
        .decorators()
        .approval_card(action)
        .and_then(|card| card.payload_hash);
    let (verb, target) = confirm.unwrap_or_else(|| (caption(action), String::new()));
    let approve = decision(
        format!("approve-{id}"),
        verb.clone(),
        ButtonVariant::Submit,
        disabled || expired || !approve_ready(s, action),
        if is_ssh_import(action) && s.edits.contains_key(&ssh_command_key(id)) {
            Action::ApproveSshImport {
                bot: bot.into(),
                id: id.into(),
                payload_hash: hash.into(),
            }
        } else {
            approve_action(bot, id, custom_hash.as_deref().unwrap_or(hash), true)
        },
        k,
    );
    choices.push(if target.trim().is_empty() {
        approve
    } else {
        approve.label(format!("{verb}, {target}"))
    });
    choices
}

fn edit_buttons(
    _s: &State,
    action: &Value,
    id: &str,
    hash: &str,
    disabled: bool,
    k: &Kit,
) -> Vec<El> {
    let prefix = editing_key(id);
    // The form leaves with the pending request. One the server refuses stays, with all of it.
    let leave = move |s: &mut State, cancelled: bool| {
        let mut typed = false;
        s.edits.retain(|key, edit| {
            let form = key == &prefix || key.starts_with(&format!("{prefix}/"));
            typed |= form && std::mem::take(&mut edit.focused);
            !(form && cancelled)
        });
        // Whoever typed in the form goes on in the message box, as after a queued message.
        s.composer.focused |= typed && !PHONE;
    };
    let (bot, approval, payload_hash) = (
        value(action, "bot_id").to_owned(),
        id.to_owned(),
        hash.to_owned(),
    );
    let action = action.clone();
    let return_key = format!("edit-{id}");
    vec![
        card_button(
            format!("edit-cancel-{id}"),
            tr("取消"),
            ButtonVariant::Ghost,
            disabled,
            {
                let leave = leave.clone();
                move |s| leave(s, true)
            },
            k,
        )
        .focus_return(return_key.clone()),
        card_button(
            format!("edit-approve-{id}"),
            tr("保存并批准"),
            ButtonVariant::Submit,
            disabled || is_expired(&action),
            move |s| {
                if !s.ready || s.busy {
                    return;
                }
                if let Some(bad_key) = first_invalid_number(s, &action, &approval) {
                    crate::view::field::ask_for(s, &bad_key, |s| s.edit_mut(&bad_key));
                    return;
                }
                let Some(changes) = changes(s, &action, &approval) else {
                    return;
                };
                // Nothing changed is a plain yes, so nothing records an edit that was not made.
                s.dispatch(if changes.is_empty() {
                    approve_action(&bot, &approval, &payload_hash, true)
                } else {
                    Action::ApproveEdited {
                        bot: bot.clone(),
                        id: approval.clone(),
                        payload_hash: payload_hash.clone(),
                        changes: Value::Array(changes),
                    }
                });
                leave(s, false);
            },
            k,
        )
        .focus_return(return_key),
    ]
}

fn card_button(
    key: String,
    label: String,
    variant: ButtonVariant,
    disabled: bool,
    on_press: impl Fn(&mut State) + 'static,
    k: &Kit,
) -> El {
    keeps_typing(
        crate::theme::Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press(on_press)
            .build_wrapped(k)
            .key(key),
        PHONE,
    )
}

fn decision(
    key: String,
    label: String,
    variant: ButtonVariant,
    disabled: bool,
    action: Action,
    k: &Kit,
) -> El {
    card_button(
        key,
        label,
        variant,
        disabled,
        move |s| {
            if s.ready && !s.busy {
                s.dispatch(action.clone());
            }
        },
        k,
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
    let line = DetailLine {
        key: Some("approval-rule-preview".into()),
        text: t("授权规则：{0}", &[rule]),
        mono: true,
        ..Default::default()
    };
    let preview = crate::theme::inset(k)
        .px(10.0)
        .py(6.0)
        .child(render_detail_lines(k, [line]).pop()?);
    let id = action["id"].as_str().unwrap_or("permission");
    let flag = format!("approval-tech-open-{id}");
    let open = s.developer ^ s.edits.contains_key(&flag);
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

fn expiry(action: &Value, k: &Kit) -> Option<El> {
    let expires_at = action["expires_at"].as_i64()?;
    let now = chrono::Utc::now().timestamp();
    let (words, tone) = expiry_display(expires_at, now)?;
    let (natural, _) = rune::text::measure(&words, &[], font(k, 12.0, 500.0), None);
    let note = match tone {
        ExpiryTone::Normal => super::super::action_card::shelf_note(words, true, k),
        ExpiryTone::Warning | ExpiryTone::Danger => text(words)
            .font(font(k, 12.0, 500.0))
            .color(if tone == ExpiryTone::Warning {
                k.c.warning.fg
            } else {
                crate::theme::danger(k)
            })
            .wrap_anywhere(),
    };
    // Without room beside the keys it has a line of its own, over them.
    Some(
        note.key("approval-expiry")
            .grow(1.0)
            .flex_basis(natural.ceil()),
    )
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

enum SshRequest<'a> {
    Import {
        workspace: &'a str,
        host_fingerprint: &'a str,
    },
    Operation(&'a Value),
    Deploy(&'a str),
}

fn shown<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key]
        .as_str()
        .filter(|text| !text.is_empty() && !text.contains("[redacted]"))
}

fn ssh_request(action: &Value) -> Option<(&str, String, &str, SshRequest<'_>)> {
    let request = &action["request"];
    let (method, path, body) = (
        value(request, "method"),
        value(request, "path"),
        &request["body"],
    );
    let address = crate::model::deployment_address(body).filter(|a| !a.contains("[redacted]"))?;
    let (target, user) = (shown(body, "target")?, shown(body, "user")?);
    let kind = match (method, path) {
        ("SSH", "/ssh/import") if is_ssh_import(action) => {
            let host_fingerprint = shown(body, "host_fingerprint")?;
            let digest = host_fingerprint.strip_prefix("SHA256:")?;
            if digest.len() != 43
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
            {
                return None;
            }
            SshRequest::Import {
                workspace: shown(body, "workspace")?,
                host_fingerprint,
            }
        }
        ("SSH", "/ssh") => {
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
            SshRequest::Operation(operation)
        }
        ("DEPLOY", "/deploy") => {
            let commit = body["commit"].as_str().filter(|commit| {
                matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit())
            })?;
            SshRequest::Deploy(commit)
        }
        _ => return None,
    };
    Some((target, address, user, kind))
}

/// Every field that goes, named or not, so the card is the whole report.
fn report(body: &Value, k: &Kit) -> El {
    let facts = ["version", "os", "language"]
        .into_iter()
        .map(|key| value(body, key))
        .filter(|fact| !fact.is_empty())
        .collect::<Vec<_>>()
        .join("\u{2003}");
    let mut rows = CardBuilder::default();
    rows.copy("approval-report-summary", value(body, "summary"));
    rows.line("approval-report-facts", facts);
    let named = [
        ("steps", "做了什么"),
        ("expected", "本来该怎样"),
        ("actual", "实际怎样"),
        ("error", "报错"),
    ];
    let rest = body
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key.as_str())
        .filter(|key| {
            !named.iter().any(|(n, _)| n == key)
                && !["summary", "version", "os", "language"].contains(key)
        })
        .map(|key| (key, key.to_owned()));
    for (key, name) in named.into_iter().map(|(k, l)| (k, tr(l))).chain(rest) {
        let Some(field) = body.get(key) else {
            continue;
        };
        // Like everything on an approval, in words: nested fields a line each.
        let mut lines = Vec::new();
        read("", field, &mut lines);
        let shown = lines
            .into_iter()
            .flat_map(|Fact { name, said }| {
                said.into_iter().map(move |one| {
                    let more = one.more.iter().flat_map(|(name, value)| [name, value]);
                    [&name, &one.words]
                        .into_iter()
                        .chain(more)
                        .filter(|part| !part.is_empty())
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
            })
            .collect::<Vec<_>>()
            .join("\n");
        rows.line("", name);
        rows.copy(format!("approval-report-{key}"), shown);
    }
    rows.section(k, "approval-report")
}

fn mail_subject(subject: Option<&str>, fallback: &str) -> String {
    subject
        .filter(|s| !s.is_empty())
        .map_or_else(|| tr(fallback), str::to_owned)
}

fn mail_recipients(rows: &mut CardBuilder, to: &str, cc: &str, bcc: &str) {
    rows.fact("approval-mail-recipients", "收件人", to);
    rows.fact("approval-mail-cc", "抄送", cc);
    rows.fact("approval-mail-bcc", "密送", bcc);
}

fn push_mail_files(rows: &mut CardBuilder, files: &[Value], skip_non_str: bool) {
    // A file without a name is still sent, so it is still said.
    let unnamed = tr("未命名");
    let names = files
        .iter()
        .filter_map(|item| item.as_str().or((!skip_non_str).then_some("")))
        .map(|name| if name.is_empty() { &unnamed } else { name });
    for (i, name) in names.enumerate() {
        rows.fact(format!("approval-mail-file-{i}"), "附件", name);
    }
}

fn mail_scope(s: &State, island: &str, folder: &str, mailbox: Option<&Mailbox>) -> Option<Scope> {
    s.mail
        .session
        .filter(|session| s.backend_session == Some(*session))
        .map(|session| Scope::new(session, island, folder, mailbox))
}

fn attach_mail_reads(el: El, key: String, reads: Vec<(Scope, Option<String>)>) -> El {
    // Drawn-layout callbacks only run for a new node or a changed rect.
    // A new mailbox scope must read even when this card has not moved.
    el.key(key).on_drawn_layout_tx(move |s: &mut State, _, tx| {
        tx.live_only();
        for (scope, ids) in &reads {
            s.mail.read_approval(scope.clone(), ids.clone());
        }
    })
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

fn mail_island(request: &Value) -> &str {
    value(request, "path")
        .trim_matches('/')
        .split('/')
        .next()
        .unwrap_or_default()
}

fn sender_failed(s: &State, request: &Value) -> bool {
    s.mail.boxes.get(mail_island(request)).is_some_and(|b| {
        b.approval_reads.values().any(|(scope, cached)| {
            scope.address.is_none()
                && Some(scope.session) == s.backend_session
                && scope.revision == b.revision
                && cached.is_some()
        })
    })
}

fn letter(s: &State, request: &Value, pending: bool, k: &Kit) -> El {
    let body = &request["body"];
    let island = mail_island(request);
    let mailbox = s.mail.boxes.get(island);
    let live = mailbox.filter(|b| !b.needs_refresh && !b.relogin);
    let status = live.and_then(|b| b.status.as_ref());
    let read = (pending
        && s.ready
        && !island.is_empty()
        && mailbox.is_none_or(|b| !b.relogin && (b.status.is_none() || b.needs_refresh)))
    .then(|| mail_scope(s, island, "INBOX", mailbox))
    .flatten();
    let sender = status
        .and_then(|status| status.address.as_deref())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            tr(if sender_failed(s, request) {
                "未连接"
            } else if read.is_some() {
                "正在读取"
            } else if status.is_some() {
                "未登录"
            } else {
                "邮箱尚未打开。"
            })
        });
    let forward = body.get("forward").is_some_and(|id| !id.is_null());
    // The server titles a forward "Fwd: " and the original's subject.
    let subject = mail_subject(
        body["subject"].as_str(),
        if forward {
            "转发的邮件"
        } else {
            "（无主题）"
        },
    );
    let mut rows = CardBuilder::default();
    rows.fact("approval-mail-sender", "发件人", &sender);
    mail_recipients(&mut rows, &people(&body["to"]), &people(&body["cc"]), "");
    rows.fact("approval-mail-subject", "邮件主题", &subject);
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
        rows.fact("approval-mail-reply-target", "回复", &reply);
    }
    if let Some(id) = body.str_nonempty("draft") {
        let folder = live.and_then(|b| b.named("drafts"));
        let target = mail_target(live, folder, &tr("草稿箱"), id);
        rows.fact("approval-mail-draft-target", "替换草稿", &target);
    }
    let (plain, quote) = crate::view::mail::split_quote(value(body, "text"));
    if !plain.is_empty() {
        rows.fact("", "正文", &plain);
    }
    if !quote.is_empty() {
        rows.fact("", "引用", &quote);
    }
    // Every file by its full path: these leave this computer once approved.
    push_mail_files(&mut rows, body.list("files"), true);
    if body.str_nonempty("draft").is_some() {
        rows.line(
            "approval-mail-replaces-draft",
            tr("完成后，草稿箱里原来那份草稿会删掉"),
        );
    }
    if forward {
        rows.line(
            "approval-mail-forward",
            tr("原来那封邮件和它的附件会附在后面"),
        );
    }
    let letter = rows.section(k, "approval-mail-message");
    match read {
        Some(scope) => {
            let key = format!("approval-mail-sender-read-{scope:?}");
            attach_mail_reads(col().w_full().child(letter), key, vec![(scope, None)])
        }
        None => letter,
    }
}

fn mail_target(mailbox: Option<&Mailbox>, folder: Option<&str>, name: &str, id: &str) -> String {
    let subject = mailbox
        .filter(|b| folder == Some(b.folder.as_str()))
        .and_then(Mailbox::page)
        .and_then(|page| page.list.iter().find(|message| message.id == id))
        .and_then(|message| message.subject.as_deref())
        .filter(|subject| !subject.is_empty());
    match subject {
        Some(subject) => format!("{name}\u{2003}#{id}\u{2003}{subject}"),
        None => format!("{name}\u{2003}#{id}"),
    }
}

struct MailChange {
    title: String,
    address: Option<String>,
    folder: String,
    folders: Vec<Folder>,
    count: usize,
    letters: Vec<(String, Option<String>)>,
    /// What the card still has to read while pending.
    reads: Vec<(Scope, Option<String>)>,
}

impl MailChange {
    fn view(self, k: &Kit) -> El {
        let address = self.address.unwrap_or_else(|| {
            tr(if self.reads.is_empty() {
                "邮箱尚未打开。"
            } else {
                "正在读取"
            })
        });
        let mut letters: Vec<_> = self
            .letters
            .into_iter()
            .map(|(words, from)| Said {
                words,
                more: from.map(|from| (String::new(), from)).into_iter().collect(),
            })
            .collect();
        let mut name = tr("邮件");
        if letters.is_empty() {
            letters.push(Said {
                words: t("{0} 封邮件", &[&self.count.to_string()]),
                more: Vec::new(),
            });
        } else if letters.len() < self.count {
            name = t("{0} 封邮件", &[&self.count.to_string()]);
        }
        let mail = Fact {
            name,
            said: letters,
        };
        let facts = [
            Fact::new(tr("邮箱"), address),
            Fact::new(tr("文件夹"), self.folder),
            mail,
        ];
        let change = keyed_facts(k, facts.into_iter().map(|fact| (None, fact)).collect())
            .key("approval-mail-change");
        if self.reads.is_empty() {
            return change;
        }
        let key = format!("approval-mail-read-{:?}", self.reads);
        attach_mail_reads(col().w_full().child(change), key, self.reads)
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
    let scope = mail_scope(s, island, folder, mailbox);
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
        .map(str::to_owned);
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
        for (field, yes, no) in [
            ("seen", "标为已读", "标为未读"),
            ("flagged", "加星标", "取消星标"),
        ] {
            if let Some(on) = body[field].as_bool() {
                changes.push(tr(if on { yes } else { no }));
            }
        }
        if let Some(to) = body.str_nonempty("move_to") {
            changes.push(t("移到「{0}」", &[&folder_name(to, &folders)]));
        }
        if changes.is_empty() {
            tr("修改邮件")
        } else {
            changes.join("\u{2003}")
        }
    };
    let cached = mailbox
        .filter(|m| m.folder == folder)
        .and_then(|m| m.pages.get(&m.key()));
    let fetched_list = fetched.and_then(|v| v["messages"].as_array());
    let letters: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            let (subject, from) = cached
                .and_then(|p| p.list.iter().find(|m| m.id == *id))
                .map(|m| (m.subject.as_deref(), m.from.clone()))
                .or_else(|| {
                    let m = fetched_list?.iter().find(|m| m["id"] == *id)?;
                    Some((m["subject"].as_str(), m["from"].as_str().map(str::to_owned)))
                })?;
            Some((mail_subject(subject, "（无主题）"), from))
        })
        .collect();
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
        folders,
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
