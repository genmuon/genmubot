use super::*;
use crate::mail_operations::{Filter, MailRef, Mailbox, Scope};
use serde_json::json;

pub(super) struct Row {
    pub title: String,
    pub detail: String,
    pub end: String,
    pub item: Option<chat_drop::Item>,
    visit: Visit,
}

enum Visit {
    Collaboration(String),
    Letter(MailRef, Scope),
    Resource(Value),
    Connector(Value),
    Widget,
}

pub(super) fn warm(s: &mut State, id: &str) {
    if !s.ready || !allowed(s, id) {
        return;
    }
    let target = links::destination(s, id);
    let pane = target.as_ref().map_or(id, Destination::pane);
    if pane == USAGE {
        if s.moves_bots() && !s.panel_cache.contains_key("/computers") {
            s.dispatch(crate::model::Action::ReadPanel("/computers".into()));
        }
        s.dispatch(crate::model::Action::ReadPanel(s.edge_limits()));
        return;
    }
    if pane == SPACE {
        let path = match &target {
            Some(Destination::Folder { path }) => path.clone(),
            _ => s.space.folder().to_owned(),
        };
        if s.space.session == s.backend_session {
            space::warm_folder(s, &path);
        }
    } else if island(s, pane).is_some_and(|item| item["kind"] == "mail") {
        if s.mail.busy_for(pane) {
            return;
        }
        let b = s.mail.boxes.entry(pane.to_owned()).or_default();
        if let Some(Destination::Mail { folder, filter, .. }) = &target
            && !b.needs_refresh
            && !b.relogin
            && !b.behind
            && b.status
                .as_ref()
                .and_then(|status| status.address.as_ref())
                .is_some()
        {
            if !b
                .pages
                .contains_key(&Mailbox::list_key(folder, *filter, ""))
                && let Some(scope) = s.mail.folder_scope(pane, folder)
            {
                s.mail.enqueue(crate::mail_operations::MailAction::List {
                    scope,
                    q: String::new(),
                    filter: *filter,
                    skip: 0,
                });
            }
        } else if b.needs_refresh || b.page().is_none() || b.behind {
            // Refresh a list only. Do not open a message, switch the active
            // mailbox, clear a selection or interrupt a draft.
            let previous = s.mail.current.clone();
            s.mail.activate(Some(pane.to_owned()));
            s.mail.refresh();
            s.mail.activate(previous);
        }
    } else if island(s, pane).and_then(connector_widget::kind).is_some() {
        connector_widget::read(s);
    }
}

fn in_mail(s: &State, pane: &str, dest: Option<&Destination>, limit: usize) -> Vec<Row> {
    let Some(b) = s.mail.boxes.get(pane) else {
        return vec![];
    };
    let (folder, filter) = match dest {
        Some(Destination::Mail { folder, filter, .. }) => (folder, *filter),
        _ => (&b.folder, b.filter),
    };
    let Some(scope) = s.mail.folder_scope(pane, folder) else {
        return vec![];
    };
    if scope.session
        != s.backend_session
            .or(s.fixture.then_some(0))
            .unwrap_or_default()
        || b.relogin
    {
        return vec![];
    }
    let page = if dest.is_some() {
        b.pages
            .get(&Mailbox::list_key(folder, filter, ""))
            .or_else(|| b.pages.get(&Mailbox::list_key(folder, Filter::All, "")))
    } else {
        b.page()
    };
    let Some(page) = page else { return vec![] };
    page.list
        .iter()
        .filter(|m| match filter {
            Filter::All => true,
            Filter::Starred => m.flagged == Some(true),
            Filter::Unread => m.seen != Some(true),
            Filter::Read => m.seen == Some(true),
        })
        .take(limit)
        .map(|m| {
            let reference = MailRef {
                island: pane.to_owned(),
                folder: folder.clone(),
                id: m.id.clone(),
            };
            let sender = mail::display_name(m.from.as_deref().unwrap_or_default());
            Row {
                title: if sender.is_empty() {
                    tr("邮件")
                } else {
                    sender
                },
                detail: m
                    .subject
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| tr("（无主题）")),
                end: mail::when(m.date.as_deref(), &s.language, false),
                item: (!b.needs_refresh && scope.address.is_some())
                    .then(|| chat_drop::Item::Letter(reference.clone(), scope.clone())),
                visit: Visit::Letter(reference, scope.clone()),
            }
        })
        .collect()
}

fn in_space(s: &State, dest: Option<&Destination>, limit: usize) -> Vec<Row> {
    let folder = match dest {
        Some(Destination::Folder { path }) => path.as_str(),
        _ => s.space.folder(),
    };
    space::first_items(s, folder, limit)
        .into_iter()
        .filter_map(|file| {
            let name = space::title(&file);
            let path = file["path"].as_str()?;
            let directory = file["kind"] == "folder";
            let item = (file["fixed"] != true).then(|| chat_drop::Item::File {
                path: path.to_owned(),
                name: if directory {
                    name.clone()
                } else {
                    file["name"].as_str().unwrap_or(&name).to_owned()
                },
                folder: directory,
            });
            Some(Row {
                title: name,
                detail: if directory {
                    tr("文件夹")
                } else {
                    tr("文件")
                },
                end: file["size"]
                    .as_u64()
                    .map(crate::view::composer_attachments::file_size)
                    .unwrap_or_default(),
                item,
                visit: Visit::Resource(file),
            })
        })
        .collect()
}

fn card_row(
    pane: &str,
    kind: &str,
    name: &str,
    node: &Value,
    part: &Value,
    readonly: bool,
) -> Option<Row> {
    let p = &part["p"];
    let title = p["title"].as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    let root = node["p"]["title"]
        .as_str()
        .or_else(|| node["p"]["source"].as_str())
        .unwrap_or(name);
    let mut quoted = json!({"t":"card","p":{"title":root}});
    quoted["c"] = Value::Array(vec![part.clone()]);
    let card = source_card::describe(kind, &quoted, name);
    let quote = widget::markdown(&quoted);
    let item = (!readonly && !quote.trim().is_empty()).then(|| chat_drop::Item::Card {
        island: pane.to_owned(),
        name: name.to_owned(),
        card: card.clone(),
        quote,
    });
    let meta = p["meta"].as_str().unwrap_or_default();
    let github = connector_widget::app(kind) == "github";
    Some(Row {
        title: title.into(),
        detail: if github || meta.is_empty() {
            card.meta
        } else {
            meta.to_owned()
        },
        end: if github {
            meta.to_owned()
        } else {
            String::new()
        },
        item,
        visit: if kind == "widget" {
            Visit::Widget
        } else {
            Visit::Connector(p.clone())
        },
    })
}

fn reply_value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => if *b { "✓" } else { "—" }.to_owned(),
        _ => String::new(),
    }
}

fn reply_item(
    pane: &str,
    name: &str,
    title: String,
    detail: String,
    end: String,
    quote_line: String,
    readonly: bool,
) -> Option<Row> {
    let title = title.trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let mut quoted = json!({"t":"card","p":{"title":name}});
    quoted["c"] = Value::Array(vec![json!({"t":"text","p":{"value":quote_line}})]);
    let meta = if end.is_empty() {
        name.to_owned()
    } else {
        format!("{end}\u{2003}{name}")
    };
    let card = source_card::summary("widget", &title, &meta);
    let quote = widget::markdown(&quoted);
    let item = (!readonly && !quote.trim().is_empty()).then(|| chat_drop::Item::Card {
        island: pane.to_owned(),
        name: name.to_owned(),
        card,
        quote,
    });
    Some(Row {
        title,
        detail,
        end,
        item,
        visit: Visit::Widget,
    })
}

fn collect_reply_rows(
    pane: &str,
    name: &str,
    root: &Value,
    node: &Value,
    readonly: bool,
    limit: usize,
    out: &mut Vec<Row>,
) {
    if out.len() >= limit {
        return;
    }
    if let Some(s) = node.as_str() {
        let first = s
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if !first.is_empty()
            && first != name
            && let Some(r) = reply_item(
                pane,
                name,
                first.to_owned(),
                String::new(),
                String::new(),
                s.trim().to_owned(),
                readonly,
            )
        {
            out.push(r);
        }
        return;
    }
    let p = &node["p"];
    match node["t"].as_str() {
        Some("row") => {
            if let Some(r) = card_row(pane, "widget", name, root, node, readonly) {
                out.push(r);
            }
            return;
        }
        Some("stat") => {
            let label = reply_value_text(&p["label"]);
            let val = reply_value_text(&p["value"]);
            let (title, end) = if label.is_empty() {
                (val.clone(), String::new())
            } else {
                (label, val)
            };
            let quote = if end.is_empty() {
                title.clone()
            } else {
                format!("{title}: {end}")
            };
            if let Some(r) = reply_item(pane, name, title, String::new(), end, quote, readonly) {
                out.push(r);
            }
            return;
        }
        Some("pairs") => {
            for pair in p.list("items") {
                if out.len() >= limit {
                    break;
                }
                let k = reply_value_text(&pair[0]);
                let v = reply_value_text(&pair[1]);
                let quote = if v.is_empty() {
                    k.clone()
                } else {
                    format!("{k}: {v}")
                };
                if let Some(r) = reply_item(pane, name, k, String::new(), v, quote, readonly) {
                    out.push(r);
                }
            }
            return;
        }
        Some("slider" | "input" | "filter") => {
            let mut label = reply_value_text(&p["label"]);
            if label.is_empty() {
                label = reply_value_text(&p["placeholder"]);
            }
            let val = reply_value_text(&p["value"]);
            let (title, end) = if label.is_empty() {
                (val.clone(), String::new())
            } else {
                (label, val)
            };
            let quote = if end.is_empty() {
                title.clone()
            } else {
                format!("{title}: {end}")
            };
            if let Some(r) = reply_item(pane, name, title, String::new(), end, quote, readonly) {
                out.push(r);
            }
            return;
        }
        Some("check" | "toggle") => {
            let label = reply_value_text(&p["label"]);
            let on = p["value"] == true;
            let mark = if on { "✓" } else { "—" }.to_owned();
            let quote = format!("[{}] {label}", if on { "x" } else { " " });
            if let Some(r) = reply_item(pane, name, label, String::new(), mark, quote, readonly) {
                out.push(r);
            }
            return;
        }
        Some("progress" | "ring") => {
            let label = reply_value_text(&p["label"]);
            let val = reply_value_text(&p["value"]);
            let max = reply_value_text(&p["max"]);
            let end = if max.is_empty() {
                val
            } else {
                format!("{val}/{max}")
            };
            let (title, end) = if label.is_empty() {
                (end, String::new())
            } else {
                (label, end)
            };
            let quote = if end.is_empty() {
                title.clone()
            } else {
                format!("{title}: {end}")
            };
            if let Some(r) = reply_item(pane, name, title, String::new(), end, quote, readonly) {
                out.push(r);
            }
            return;
        }
        Some("text") => {
            let val = reply_value_text(&p["value"]);
            let first = val
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            if !first.is_empty()
                && first != name
                && let Some(r) = reply_item(
                    pane,
                    name,
                    first.to_owned(),
                    String::new(),
                    String::new(),
                    val,
                    readonly,
                )
            {
                out.push(r);
            }
            return;
        }
        _ => {}
    }
    for child in node.list("c") {
        if out.len() >= limit {
            break;
        }
        collect_reply_rows(pane, name, root, child, readonly, limit, out);
    }
}

pub(super) fn list(s: &State, id: &str, limit: usize) -> Vec<Row> {
    let dest = links::destination(s, id);
    let dest = dest.as_ref();
    let pane = links::target(s, id);
    if pane == COLLAB {
        return [true, false]
            .into_iter()
            .flat_map(|pinned| {
                s.bots.iter().filter(move |bot| {
                    (bot["pinned"] == true) == pinned && sidebar::listed_room(bot)
                })
            })
            .filter_map(|bot| {
                Some(Row {
                    title: bot.str_nonempty("name")?.to_owned(),
                    detail: sidebar::bot_subtitle(bot),
                    end: String::new(),
                    item: None,
                    visit: Visit::Collaboration(bot.str_nonempty("id")?.to_owned()),
                })
            })
            .take(limit)
            .collect();
    }
    if pane == USAGE {
        return crate::view::panels::usage::widget_rows(s)
            .into_iter()
            .take(limit)
            .map(|(title, detail, end)| Row {
                title,
                detail,
                end,
                item: None,
                visit: Visit::Widget,
            })
            .collect();
    }
    if pane == SPACE {
        return in_space(s, dest, limit);
    }
    let Some(entry) = pane_bookmark(s, pane) else {
        return vec![];
    };
    if entry.mail {
        return in_mail(s, pane, dest, limit);
    }
    let kind = entry.connector.unwrap_or("widget");
    let readonly = island(s, pane).is_none_or(connector_widget::read_only);
    if let Some(tree) = widget::reply_tree(s, pane) {
        let mut result = Vec::new();
        collect_reply_rows(
            pane,
            &entry.name,
            &tree,
            &tree,
            readonly,
            limit,
            &mut result,
        );
        return result;
    }
    let mut result = Vec::new();
    let mut collect = |node: &Value| {
        for part in node.list("c").iter().flat_map(|c| {
            if c["t"] == "rows" {
                c.list("c")
            } else {
                std::slice::from_ref(c)
            }
        }) {
            if result.len() >= limit {
                break;
            }
            if let Some(Destination::Repository { repo, .. }) = dest
                && !repo.is_empty()
                && part["p"]["pull"]["repo"] != *repo
            {
                continue;
            }
            if part["t"] == "row"
                && let Some(r) = card_row(pane, kind, &entry.name, node, part, readonly)
            {
                result.push(r);
            }
        }
        result.len() < limit
    };
    if entry.connector.is_some() {
        let repo = match dest {
            Some(Destination::Repository { repo, .. }) => Some(repo.as_str()),
            _ => None,
        };
        connector_widget::visit_cards(s, kind, repo, limit, collect);
    } else if let Some(tree) = widget::displayed(s, pane)
        && collect(tree)
    {
        for node in tree.list("c") {
            if !collect(node) {
                break;
            }
        }
    }
    result
}

impl Row {
    pub(super) fn opens_chat(&self) -> bool {
        matches!(self.visit, Visit::Collaboration(_))
    }

    pub(super) fn visit(&self, s: &mut State, id: &str) {
        if !allowed(s, id) {
            return;
        }
        let pane = links::target(s, id).to_owned();
        if let Visit::Letter(reference, scope) = &self.visit
            && (s.mail.folder_scope(&pane, &reference.folder).as_ref() != Some(scope)
                || !s.mail.matches_account(scope)
                || s.mail.busy_for(&pane))
        {
            return;
        }
        s.island_dock.glance.dismiss();
        match &self.visit {
            Visit::Collaboration(room) => {
                if s.bots
                    .iter()
                    .any(|b| b["id"] == room.as_str() && sidebar::listed_room(b))
                {
                    sidebar::open_row(s, room);
                }
            }
            Visit::Letter(reference, _) => {
                s.mail.activate(Some(pane));
                if s.mail
                    .mailbox()
                    .is_some_and(|b| b.folder != reference.folder)
                {
                    s.mail.folder(reference.folder.clone());
                }
                s.mail.read(reference.id.clone());
                mail::open_card(s);
            }
            Visit::Connector(p) => {
                if !connector_widget::open(s, &pane, p) {
                    expand(s, id);
                }
            }
            Visit::Resource(file) => {
                expand(s, SPACE);
                space::go(s, file);
            }
            Visit::Widget => expand(s, id),
        }
    }
}
