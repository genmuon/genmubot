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
    Letter(MailRef, Scope),
    Resource(Value),
    Connector(Value),
    Widget,
}

pub(super) fn warm(s: &mut State, id: &str) {
    if !s.ready || !allowed(s, id) {
        return;
    }
    let target = link(s, id).map(|l| l.target.clone());
    let pane = target.as_ref().map_or(id, Destination::pane);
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

pub(super) fn list(s: &State, id: &str, limit: usize) -> Vec<Row> {
    let dest = link(s, id).map(|l| &l.target);
    let pane = links::target(s, id);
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
