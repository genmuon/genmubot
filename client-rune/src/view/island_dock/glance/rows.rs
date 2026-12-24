use super::*;
use crate::mail_operations::{Filter, MailRef, Mailbox, Page, Scope};
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::view::island_dock) struct CardQuote(
    String,
    String,
    String,
    String,
    Value,
    Option<(String, String)>,
);

#[derive(Clone)]
pub(in crate::view::island_dock) struct Row {
    pub title: String,
    pub detail: String,
    pub end: String,
    pub item: Option<RowQuote>,
    visit: Visit,
}

#[derive(Clone)]
pub(in crate::view::island_dock) enum RowQuote {
    Direct(chat_drop::Item),
    Card(Box<CardQuote>),
}

impl RowQuote {
    pub(super) fn resolve(&self) -> Option<chat_drop::Item> {
        let Self::Card(c) = self else {
            return match self {
                Self::Direct(i) => Some(i.clone()),
                Self::Card(_) => unreachable!(),
            };
        };
        let q = json!({"t": "card", "p": {"title": c.3}, "c": [&c.4]});
        let quote = widget::markdown(&q);
        if quote.trim().is_empty() {
            return None;
        }
        let card = match &c.5 {
            Some((t, e)) if e.is_empty() => source_card::summary(&c.1, t, &c.2),
            Some((t, e)) => source_card::summary(&c.1, t, &format!("{e}\u{2003}{}", c.2)),
            None => source_card::describe(&c.1, &q, &c.2),
        };
        Some(chat_drop::Item::Card {
            island: c.0.clone(),
            name: c.2.clone(),
            card,
            quote,
        })
    }

    pub(super) fn included(&self, s: &State) -> bool {
        match self {
            Self::Direct(i) => i.included(s),
            Self::Card(_) => {
                s.composition_scope()
                    .and_then(|sc| s.composition.reply(&sc.conversation))
                    .is_some()
                    && self.resolve().is_some_and(|i| i.included(s))
            }
        }
    }

    pub(super) fn available(&self, s: &State) -> bool {
        match self {
            Self::Direct(i) => i.available(s),
            Self::Card(c) => widget::island(s, &c.0)
                .or_else(|| s.replies.pin(&c.0))
                .is_some_and(|i| {
                    !connector_widget::read_only(i)
                        && connector_widget::kind(i).unwrap_or("widget") == c.1
                }),
        }
    }

    pub(super) fn add(self, s: &mut State) {
        if let Some(item) = self.resolve() {
            item.add(s);
        }
    }
}

#[derive(Clone)]
enum Visit {
    OpenPane,
    Bot(String),
    Collaboration(String),
    Letter(MailRef, Scope),
    Resource(Value),
    Connector(Value),
    Widget,
}

type RowEntry = (u64, Arc<Vec<Row>>);

#[derive(Default)]
pub(in crate::view::island_dock) struct RowCache {
    entries: HashMap<(String, usize), RowEntry>,
    #[cfg(test)]
    pub(in crate::view::island_dock) builds: u64,
}

fn work_bot(b: &Value) -> bool {
    b["deleted"] != true && b["hidden"] != true && !sidebar::listed_room(b)
}

fn mail_ok(m: &crate::mail_operations::Summary, f: Filter) -> bool {
    match f {
        Filter::All => true,
        Filter::Starred => m.flagged == Some(true),
        Filter::Unread => m.seen != Some(true),
        Filter::Read => m.seen == Some(true),
    }
}

fn mail_view<'a>(
    s: &'a State,
    pane: &str,
    dest: Option<&'a Destination>,
) -> Option<(&'a Mailbox, &'a str, Filter, Scope, &'a Page)> {
    let b = s.mail.boxes.get(pane)?;
    let (folder, filter) = match dest {
        Some(Destination::Mail { folder, filter, .. }) => (folder.as_str(), *filter),
        _ => (b.folder.as_str(), b.filter),
    };
    let sc = s.mail.folder_scope(pane, folder)?;
    if sc.session != s.backend_session.or(s.fixture.then_some(0)).unwrap_or(0) || b.relogin {
        return None;
    }
    let page = if dest.is_some() {
        b.pages
            .get(&Mailbox::list_key(folder, filter, ""))
            .or_else(|| b.pages.get(&Mailbox::list_key(folder, Filter::All, "")))
    } else {
        b.page()
    }?;
    Some((b, folder, filter, sc, page))
}

fn source_fingerprint(s: &State, id: &str, limit: usize) -> Option<u64> {
    let mut h = DefaultHasher::new();
    let rev = |k: &str| {
        s.panel_cache
            .contains_key(k)
            .then(|| s.panel_cache.revision(k))
    };
    let (dest, pane) = (links::destination(s, id), links::target(s, id));
    (
        &s.language,
        genmubot_client_core::i18n::current(),
        s.backend_session,
        s.fixture,
        s.island_dock.layouts_revision,
        pane,
        std::mem::discriminant(&dest),
        // Rows show a time for today and a date for other days.
        chrono::Local::now().date_naive(),
    )
        .hash(&mut h);
    match &dest {
        Some(Destination::Folder { path }) => path.hash(&mut h),
        Some(Destination::Repository { pane, repo }) => (pane, repo).hash(&mut h),
        Some(Destination::Mail {
            pane,
            folder,
            filter,
        }) => {
            (pane, folder, std::mem::discriminant(filter)).hash(&mut h);
        }
        None => {}
    }
    match pane {
        BOT => {
            for b in s.work_bots().filter(|b| work_bot(b)) {
                (b["id"].as_str(), b["name"].as_str()).hash(&mut h);
            }
            return Some(h.finish());
        }
        COLLAB => {
            for b in s.bots.iter().filter(|b| sidebar::listed_room(b)) {
                (
                    b["id"].as_str(),
                    b["name"].as_str(),
                    b["pinned"] == true,
                    sidebar::bot_subtitle(b),
                )
                    .hash(&mut h);
            }
            return Some(h.finish());
        }
        USAGE => {
            (
                s.moves_bots(),
                &s.usage_edge_computer,
                &s.usage_edge_hidden,
                rev(&s.edge_limits()),
                rev(crate::model::USAGE_LIMITS),
                rev("/computers"),
            )
                .hash(&mut h);
            return Some(h.finish());
        }
        SPACE => return None,
        _ => {}
    }
    let entry = pane_bookmark(s, pane)?;
    entry.name.hash(&mut h);
    if entry.mail {
        if let Some((b, folder, f, sc, page)) = mail_view(s, pane, dest.as_ref()) {
            (
                folder,
                std::mem::discriminant(&f),
                b.needs_refresh,
                // A row opens its letter only within the scope it was built for.
                (&sc.address, sc.revision, &sc.login_id),
                page.list.len(),
            )
                .hash(&mut h);
            for m in page.list.iter().filter(|m| mail_ok(m, f)).take(limit) {
                (&m.id, &m.from, &m.subject, &m.date, m.seen, m.flagged).hash(&mut h);
            }
        }
        return Some(h.finish());
    }
    island(s, pane)
        .is_none_or(connector_widget::read_only)
        .hash(&mut h);
    let Some(kind) = entry.connector else {
        (s.replies.revision, s.replies.pin(pane)?["source"].as_str()).hash(&mut h);
        return Some(h.finish());
    };
    let app = connector_widget::app(kind);
    if app == "github"
        && !matches!(dest, Some(Destination::Repository { .. }))
        && !s.island_dock.windows.get(pane).is_some_and(|w| w.compact())
    {
        return None;
    }
    kind.hash(&mut h);
    for p in connector_widget::paths(s, kind) {
        (&p, rev(&p)).hash(&mut h);
    }
    if app == "github" {
        let slot = usize::from(connector_widget::team(kind));
        (
            std::mem::discriminant(&s.connector_widgets.pr_filter[slot]),
            s.connector_widgets.pr_query[slot].text.trim(),
            &s.repositories.chosen,
            s.repositories.pr_count,
        )
            .hash(&mut h);
    }
    Some(h.finish())
}

pub(in crate::view::island_dock) fn cached(s: &State, id: &str, limit: usize) -> Arc<Vec<Row>> {
    let (key, fp) = ((id.to_owned(), limit), source_fingerprint(s, id, limit));
    if let Some(fp) = fp
        && let Some((saved, rows)) = s.island_dock.caches.borrow().rows.entries.get(&key)
        && *saved == fp
    {
        return rows.clone();
    }
    let rows = Arc::new(list(s, id, limit));
    let mut c = s.island_dock.caches.borrow_mut();
    if let Some(fp) = fp {
        cache_put(&mut c.rows.entries, 32, key, (fp, rows.clone()));
    }
    #[cfg(test)]
    {
        c.rows.builds += 1;
    }
    rows
}

pub(in crate::view::island_dock) fn warm(s: &mut State, id: &str) {
    if !s.ready || !allowed(s, id) {
        return;
    }
    let target = links::destination(s, id);
    let pane = target.as_ref().map_or(id, Destination::pane);
    match pane {
        USAGE => {
            if s.moves_bots() && !s.panel_cache.contains_key("/computers") {
                s.dispatch(Action::ReadPanel("/computers".into()));
            }
            s.dispatch(Action::ReadPanel(s.edge_limits()));
        }
        SPACE if s.space.session == s.backend_session => {
            let path = match &target {
                Some(Destination::Folder { path }) => path.clone(),
                _ => s.space.folder().into(),
            };
            space::warm_folder(s, &path);
        }
        _ if island(s, pane).is_some_and(|i| i["kind"] == "mail") && !s.mail.busy_for(pane) => {
            let b = s.mail.boxes.entry(pane.to_owned()).or_default();
            let ready = !b.needs_refresh
                && !b.relogin
                && !b.behind
                && b.status
                    .as_ref()
                    .and_then(|st| st.address.as_ref())
                    .is_some();
            if let Some(Destination::Mail { folder, filter, .. }) = &target
                && ready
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
                s.mail.refresh_for(pane);
            }
        }
        _ if island(s, pane).and_then(connector_widget::kind).is_some() => {
            connector_widget::read(s)
        }
        _ => {}
    }
}

fn card_row(
    pane: &str,
    kind: &str,
    name: &str,
    node: &Value,
    part: &Value,
    ro: bool,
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
    let (meta, app) = (
        p["meta"].as_str().unwrap_or_default(),
        connector_widget::app(kind),
    );
    let gh = app == "github";
    let detail = if gh
        && let (Some(repo), Some(num)) = (p["pull"]["repo"].as_str(), p["pull"]["number"].as_u64())
    {
        let st = p["notes"][0][0].as_str().unwrap_or("");
        let sub = if st.is_empty() {
            format!("{repo} #{num}")
        } else {
            format!("{repo} #{num}\u{2003}{st}")
        };
        source_card::summary(kind, title, &sub).meta
    } else if !gh && !meta.is_empty() {
        meta.into()
    } else {
        source_card::summary(
            kind,
            title,
            if app == "calendar" || root != title {
                root
            } else {
                name
            },
        )
        .meta
    };
    Some(Row {
        title: title.into(),
        detail,
        end: if gh { meta.into() } else { String::new() },
        item: (!ro).then(|| {
            RowQuote::Card(Box::new(CardQuote(
                pane.into(),
                kind.into(),
                name.into(),
                root.into(),
                part.clone(),
                None,
            )))
        }),
        visit: if kind == "widget" {
            Visit::Widget
        } else {
            Visit::Connector(p.clone())
        },
    })
}

fn reply_val(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().into(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => if *b { "✓" } else { "—" }.into(),
        _ => String::new(),
    }
}

fn collect_reply_rows(ctx: (&str, &str, &Value, bool, usize), node: &Value, out: &mut Vec<Row>) {
    let (pane, name, root, ro, limit) = ctx;
    if out.len() >= limit {
        return;
    }
    let push = |out: &mut Vec<Row>, title: String, end: String, line: String| {
        let title = title.trim().to_owned();
        if title.is_empty() || out.len() >= limit {
            return;
        }
        let item = (!ro && !crate::composition::trim_js(&line).is_empty()).then(|| {
            RowQuote::Card(Box::new(CardQuote(
                pane.into(),
                "widget".into(),
                name.into(),
                name.into(),
                json!({"t":"text","p":{"value":line}}),
                Some((title.clone(), end.clone())),
            )))
        });
        out.push(Row {
            title,
            detail: String::new(),
            end,
            item,
            visit: Visit::Widget,
        });
    };
    let pair = |out: &mut Vec<Row>, l: String, v: String| {
        let (t, e) = if l.is_empty() {
            (v, String::new())
        } else {
            (l, v)
        };
        let q = if e.is_empty() {
            t.clone()
        } else {
            format!("{t}: {e}")
        };
        push(out, t, e, q);
    };
    let raw_line = |out: &mut Vec<Row>, raw: &str| {
        if let Some(first) = raw.lines().map(str::trim).find(|l| !l.is_empty())
            && first != name
        {
            push(out, first.into(), String::new(), raw.trim().into());
        }
    };
    if let Some(raw) = node.as_str() {
        return raw_line(out, raw);
    }
    let p = &node["p"];
    match node["t"].as_str() {
        Some("row") => {
            if let Some(r) = card_row(pane, "widget", name, root, node, ro) {
                out.push(r);
            }
        }
        Some("pairs") => {
            for item in p.list("items") {
                let name = reply_val(&item[0]);
                if !name.is_empty() {
                    pair(out, name, reply_val(&item[1]));
                }
            }
        }
        Some("stat") => pair(out, reply_val(&p["label"]), reply_val(&p["value"])),
        Some("slider" | "input" | "filter") => {
            let l = reply_val(&p["label"]);
            pair(
                out,
                if l.is_empty() {
                    reply_val(&p["placeholder"])
                } else {
                    l
                },
                reply_val(&p["value"]),
            );
        }
        Some("check" | "toggle") => {
            let (l, on) = (reply_val(&p["label"]), p["value"] == true);
            push(
                out,
                l.clone(),
                if on { "✓" } else { "—" }.into(),
                format!("[{}] {l}", if on { "x" } else { " " }),
            );
        }
        Some("progress" | "ring") => {
            let (v, m) = (reply_val(&p["value"]), reply_val(&p["max"]));
            pair(
                out,
                reply_val(&p["label"]),
                if m.is_empty() { v } else { format!("{v}/{m}") },
            );
        }
        Some("text") => raw_line(out, &reply_val(&p["value"])),
        _ => {
            for child in node.list("c") {
                if out.len() >= limit {
                    break;
                }
                collect_reply_rows(ctx, child, out);
            }
        }
    }
}

pub(super) fn list(s: &State, id: &str, limit: usize) -> Vec<Row> {
    let (dest, pane) = (links::destination(s, id), links::target(s, id));
    let dest = dest.as_ref();
    let plain = |title, detail, end, visit| Row {
        title,
        detail,
        end,
        item: None,
        visit,
    };
    match pane {
        BOT => {
            return s
                .work_bots()
                .filter(|b| work_bot(b))
                .filter_map(|b| {
                    let (bid, name) = (b["id"].as_str()?.trim(), b["name"].as_str()?.trim());
                    (!bid.is_empty() && !name.is_empty()).then(|| {
                        plain(
                            name.into(),
                            String::new(),
                            String::new(),
                            Visit::Bot(bid.into()),
                        )
                    })
                })
                .take(limit)
                .collect();
        }
        COLLAB => {
            return [true, false]
                .into_iter()
                .flat_map(|pin| {
                    s.bots
                        .iter()
                        .filter(move |b| (b["pinned"] == true) == pin && sidebar::listed_room(b))
                })
                .filter_map(|b| {
                    Some(plain(
                        b.str_nonempty("name")?.into(),
                        sidebar::bot_subtitle(b),
                        String::new(),
                        Visit::Collaboration(b.str_nonempty("id")?.into()),
                    ))
                })
                .take(limit)
                .collect();
        }
        USAGE => {
            return panels::usage::widget_rows(s)
                .into_iter()
                .take(limit)
                .map(|(t, d, e)| plain(t, d, e, Visit::Widget))
                .collect();
        }
        SPACE => {
            let folder = match dest {
                Some(Destination::Folder { path }) => path.as_str(),
                _ => s.space.folder(),
            };
            return space::first_items(s, folder, limit)
                .into_iter()
                .filter_map(|f| {
                    let (name, path, dir) =
                        (space::title(&f), f["path"].as_str()?, f["kind"] == "folder");
                    let item = (f["fixed"] != true).then(|| {
                        RowQuote::Direct(chat_drop::Item::File {
                            path: path.into(),
                            name: if dir {
                                name.clone()
                            } else {
                                f["name"].as_str().unwrap_or(&name).into()
                            },
                            folder: dir,
                        })
                    });
                    let end = f["size"]
                        .as_u64()
                        .map(crate::view::composer_attachments::file_size)
                        .unwrap_or_default();
                    Some(Row {
                        title: name,
                        detail: tr(if dir { "文件夹" } else { "文件" }),
                        end,
                        item,
                        visit: Visit::Resource(f),
                    })
                })
                .collect();
        }
        _ => {}
    }
    let Some(entry) = pane_bookmark(s, pane) else {
        return vec![];
    };
    if entry.mail {
        let Some((b, folder, filter, sc, page)) = mail_view(s, pane, dest) else {
            return vec![];
        };
        return page
            .list
            .iter()
            .filter(|m| mail_ok(m, filter))
            .take(limit)
            .map(|m| {
                let r = MailRef {
                    island: pane.into(),
                    folder: folder.into(),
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
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| tr("（无主题）")),
                    end: mail::when(m.date.as_deref(), &s.language, false),
                    item: (!b.needs_refresh && sc.address.is_some())
                        .then(|| RowQuote::Direct(chat_drop::Item::Letter(r.clone(), sc.clone()))),
                    visit: Visit::Letter(r, sc.clone()),
                }
            })
            .collect();
    }
    let (kind, ro, mut out) = (
        entry.connector.unwrap_or("widget"),
        island(s, pane).is_none_or(connector_widget::read_only),
        Vec::new(),
    );
    if let Some(tree) = widget::reply_tree(s, pane) {
        collect_reply_rows((pane, &entry.name, &tree, ro, limit), &tree, &mut out);
        return out;
    }
    let mut collect = |node: &Value| {
        for part in node.list("c").iter().flat_map(|c| {
            if c["t"] == "rows" {
                c.list("c")
            } else {
                std::slice::from_ref(c)
            }
        }) {
            if out.len() >= limit {
                break;
            }
            if let Some(Destination::Repository { repo, .. }) = dest
                && !repo.is_empty()
                && part["p"]["pull"]["repo"] != *repo
            {
                continue;
            }
            if part["t"] == "row"
                && let Some(r) = card_row(pane, kind, &entry.name, node, part, ro)
            {
                out.push(r);
            }
        }
        out.len() < limit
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
    out
}

impl Row {
    pub(in crate::view::island_dock) fn open_pane(title: String) -> Self {
        Self {
            title,
            detail: String::new(),
            end: String::new(),
            item: None,
            visit: Visit::OpenPane,
        }
    }
    pub(super) fn opens_chat(&self) -> bool {
        matches!(self.visit, Visit::Collaboration(_))
    }

    pub(in crate::view::island_dock) fn visit(&self, s: &mut State, id: &str) {
        match &self.visit {
            Visit::OpenPane => return show(s, id),
            Visit::Bot(bid) => {
                if s.work_bots()
                    .any(|b| b["id"].as_str() == Some(bid.as_str()) && work_bot(b))
                {
                    s.select_bot(bid.clone());
                    if !s.fixture {
                        crate::desktop::return_to_window();
                    }
                } else {
                    show(s, BOT);
                }
                return;
            }
            _ => {}
        }
        if !allowed(s, id) {
            return;
        }
        let pane = links::target(s, id).to_owned();
        if let Visit::Letter(r, sc) = &self.visit
            && (s.mail.folder_scope(&pane, &r.folder).as_ref() != Some(sc)
                || !s.mail.matches_account(sc)
                || s.mail.busy_for(&pane))
        {
            return;
        }
        s.island_dock.glance.dismiss();
        match &self.visit {
            Visit::OpenPane | Visit::Bot(_) => unreachable!(),
            Visit::Collaboration(room) => {
                if s.bots
                    .iter()
                    .any(|b| b["id"] == room.as_str() && sidebar::listed_room(b))
                {
                    sidebar::open_row(s, room);
                }
            }
            Visit::Letter(r, _) => {
                s.mail.activate(Some(pane));
                if s.mail.mailbox().is_some_and(|b| b.folder != r.folder) {
                    s.mail.folder(r.folder.clone());
                }
                s.mail.read(r.id.clone());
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
