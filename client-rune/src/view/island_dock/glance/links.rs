use super::*;
use crate::mail_operations::Filter;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::view) enum Destination {
    Folder {
        path: String,
    },
    Repository {
        pane: String,
        repo: String,
    },
    Mail {
        pane: String,
        folder: String,
        filter: Filter,
    },
}

#[derive(Serialize, Deserialize)]
pub(in crate::view::island_dock) struct Link {
    pub id: String,
    pub target: Destination,
}

impl Link {
    pub(super) fn valid(&self) -> bool {
        self.id
            .strip_prefix("link-")
            .is_some_and(|id| crate::composition::valid_id(id, 128))
            && self.target.valid()
    }
}

impl Destination {
    pub(super) fn pane(&self) -> &str {
        match self {
            Self::Folder { .. } => SPACE,
            Self::Repository { pane, .. } | Self::Mail { pane, .. } => pane,
        }
    }

    fn valid(&self) -> bool {
        crate::composition::valid_id(self.pane(), 128)
            && match self {
                Self::Folder { path } => {
                    path.len() <= 2048 && space::valid_link_path(path).as_ref() == Some(path)
                }
                Self::Repository { repo, .. } => crate::view::repositories::valid_repo(repo),
                Self::Mail { folder, .. } => {
                    !folder.is_empty() && folder.len() <= 1024 && !folder.contains(char::is_control)
                }
            }
    }

    pub(super) fn available(&self, s: &State) -> bool {
        let pane = self.pane();
        if !visible_pane(s, pane) {
            return false;
        }
        match self {
            Self::Folder { path } => {
                (!path.starts_with("company/") && path != "company" || s.team().is_some())
                    && (!space::outputs(path)
                        || s.work_bots().any(|b| {
                            b["deleted"] != true
                                && b["hidden"] != true
                                && b["id"].as_str() == path.split('/').nth(1)
                        }))
            }
            Self::Repository { repo, .. } => island(s, pane)
                .and_then(connector_widget::kind)
                .is_some_and(|k| connector_widget::has_project(s, k, repo)),
            Self::Mail { .. } => island(s, pane).is_some_and(|i| i["kind"] == "mail"),
        }
    }

    fn listed(&self, s: &State) -> bool {
        match self {
            Self::Folder { path } => s.space.lists(path),
            Self::Repository { pane, repo } => connector_widget::lists_project(s, pane, repo),
            Self::Mail {
                pane,
                folder,
                filter,
            } => {
                s.mail.boxes.get(pane).is_some_and(|b| {
                    b.folder == *folder && b.filter == *filter && b.query.is_empty()
                })
            }
        }
    }

    fn name(&self, s: &State) -> String {
        match self {
            Self::Folder { path } => space::trail_of(s, path)
                .pop()
                .map(|(_, n)| n)
                .unwrap_or_else(|| tr("资料空间")),
            Self::Repository { repo, .. } => repo.clone(),
            Self::Mail {
                pane,
                folder,
                filter,
            } => {
                let mailbox = pane_bookmark(s, pane).map(|p| p.name).unwrap_or_default();
                let label = match filter {
                    Filter::All if folder.eq_ignore_ascii_case("inbox") => tr("收件箱"),
                    Filter::All => folder.clone(),
                    Filter::Read => tr("已读"),
                    Filter::Unread => tr("未读"),
                    Filter::Starred => tr("星标"),
                };
                format!("{label}\u{2003}{mailbox}")
            }
        }
    }

    pub(super) fn open(self, s: &mut State) {
        if !self.available(s) {
            return;
        }
        match self {
            Self::Folder { path } => {
                show_space(s);
                let name = path.rsplit('/').next().unwrap_or(&path);
                space::go(
                    s,
                    &serde_json::json!({"kind":"folder","path":path,"name":name}),
                );
            }
            Self::Repository { pane, repo } => {
                show(s, &pane);
                connector_widget::focus_project(s, &pane, repo);
            }
            Self::Mail {
                pane,
                folder,
                filter,
            } => open_mail_at(s, &pane, Some((folder, filter))),
        }
    }
}

pub(in crate::view::island_dock) fn link<'a>(s: &'a State, id: &str) -> Option<&'a Link> {
    (id.starts_with("link-") && island(s, id).is_none())
        .then(|| s.island_dock.glance.saved.links.iter().find(|l| l.id == id))
        .flatten()
}

pub(super) fn target<'a>(s: &'a State, id: &'a str) -> &'a str {
    link(s, id).map_or(id, |l| l.target.pane())
}

pub(super) fn destination(s: &State, id: &str) -> Option<Destination> {
    if let Some(l) = link(s, id) {
        return Some(l.target.clone());
    }
    let filter = s
        .island_dock
        .glance
        .saved
        .links
        .iter()
        .map(|l| &l.target)
        .find(|t| t.pane() == id && t.listed(s))?;
    let pane = id.to_owned();
    let whole = match filter {
        Destination::Folder { .. } => return None,
        Destination::Repository { .. } => Destination::Repository {
            pane,
            repo: String::new(),
        },
        Destination::Mail { .. } => {
            let b = s.mail.boxes.get(id).filter(|b| b.letter.is_none())?;
            Destination::Mail {
                pane,
                folder: b.named("inbox").unwrap_or("INBOX").to_owned(),
                filter: if b.unread_only {
                    Filter::Unread
                } else {
                    Filter::All
                },
            }
        }
    };
    (!whole.listed(s) && !detached(s, id)).then_some(whole)
}

pub(super) fn showing_in(s: &State, id: &str, open_columns: &[Vec<&str>]) -> bool {
    let pane = target(s, id);
    open_columns.iter().any(|c| c.contains(&pane)) && destination(s, id).is_none_or(|t| t.listed(s))
}

pub(super) fn showing(s: &State, id: &str) -> bool {
    showing_in(s, id, &columns(s))
}

pub(super) fn entry<'a>(s: &'a State, id: &str) -> Option<Bookmark<'a>> {
    if let Some(l) = link(s, id) {
        if !l.target.available(s) {
            return None;
        }
        let mut b = pane_bookmark(s, l.target.pane())?;
        (b.id, b.name, b.pinned) = (&l.id, l.target.name(s), false);
        return Some(b);
    }
    pane_bookmark(s, id)
}

pub(in crate::view::island_dock) fn family(s: &State, item: &Bookmark<'_>) -> Option<&'static str> {
    if pinned_space(s, item.id) {
        None
    } else if item.mail {
        Some("mail")
    } else if target(s, item.id) == SPACE {
        Some(SPACE)
    } else {
        item.connector
    }
}

pub(in crate::view::island_dock) fn all(s: &State) -> Vec<Bookmark<'_>> {
    let mut rows = items_unsorted(s, true);
    rows.extend(
        s.island_dock
            .glance
            .saved
            .links
            .iter()
            .filter_map(|l| entry(s, &l.id)),
    );
    sort_by_order(s, &mut rows);
    rows
}

pub(super) fn members<'a>(s: &'a State, family_id: &str) -> Vec<Bookmark<'a>> {
    all(s)
        .into_iter()
        .filter(|b| family(s, b) == Some(family_id))
        .collect()
}

pub(in crate::view::island_dock) fn group(s: &State, id: &str) -> Option<&'static str> {
    let stacks = &s.island_dock.glance.saved.stacks;
    if stacks.is_empty() {
        return None;
    }
    let kind = family(s, &entry(s, id)?)?;
    (stacks.contains(kind) && members(s, kind).len() > 1).then_some(kind)
}

pub(in crate::view::island_dock) fn sort_groups(s: &State) -> Vec<Vec<Bookmark<'_>>> {
    let stacks = &s.island_dock.glance.saved.stacks;
    let mut slots: HashMap<&'static str, usize> = HashMap::new();
    let mut groups: Vec<Vec<Bookmark<'_>>> = Vec::new();
    for item in all(s) {
        if let Some(kind) = family(s, &item).filter(|k| stacks.contains(*k)) {
            let slot = *slots.entry(kind).or_insert(groups.len());
            if let Some(g) = groups.get_mut(slot) {
                if g[0].id.starts_with("link-") && !item.id.starts_with("link-") {
                    g.insert(0, item);
                } else {
                    g.push(item);
                }
                continue;
            }
        }
        groups.push(vec![item]);
    }
    groups
}

pub(in crate::view::island_dock) fn bookmarks(s: &State) -> Vec<Bookmark<'_>> {
    sort_groups(s)
        .into_iter()
        .filter_map(|mut g| (!g.is_empty()).then(|| g.swap_remove(0)))
        .collect()
}

pub(in crate::view::island_dock) fn toggle_stack(s: &mut State, id: &str) {
    let Some(kind) = entry(s, id).and_then(|b| family(s, &b)) else {
        return;
    };
    let stay = narrow(s) && s.selected.is_some();
    let g = &mut s.island_dock.glance;
    let split = g.saved.stacks.remove(kind);
    g.dismiss();
    if !split {
        g.saved.stacks.insert(kind.into());
        if stay {
            (g.stack, g.held) = (Some(kind.into()), true);
        }
    } else if stay {
        enter(s, id, true);
    }
    s.island_dock.flyout = None;
    s.island_dock.bump_layouts();
}

pub(super) fn add(s: &mut State, target: Destination) {
    if !s.ready || !target.valid() || !target.available(s) {
        return;
    }
    let saved = &mut s.island_dock.glance.saved.links;
    if saved.iter().any(|l| l.target == target) {
        return;
    }
    if saved.len() >= 64 {
        s.error = Some(tr("书签已满"));
        return;
    }
    saved.push(Link {
        id: format!("link-{}", genmubot_client_core::Api::request_id()),
        target,
    });
    s.island_dock.bump_layouts();
}

pub(in crate::view::island_dock) fn saved_name(s: &State, id: &str) -> Option<String> {
    link(s, id).and_then(|l| entry(s, &l.id)).map(|b| b.name)
}

pub(super) fn ask_remove(s: &mut State, id: &str) {
    if passing(s) {
        s.island_dock.glance.dismiss();
    }
    s.island_dock.popup = Some(Popup::Bookmark {
        id: id.to_owned(),
        session: s.backend_session,
        menu: Menu::Delete,
        from_header: false,
    });
}

pub(in crate::view::island_dock) fn remove(s: &mut State, id: &str) {
    s.island_dock.glance.saved.links.retain(|l| l.id != id);
    s.island_dock.glance.dismiss();
    s.island_dock.flyout = None;
    s.island_dock.bump_layouts();
}

pub(in crate::view) fn drop_folder(s: &mut State, path: &str, at: [f32; 2]) {
    if over_rail(s, at) {
        add(
            s,
            Destination::Folder {
                path: path.to_owned(),
            },
        );
    }
}

pub(in crate::view) fn drop_repository(
    s: &mut State,
    pane: &str,
    repo: &str,
    at: [f32; 2],
) -> bool {
    let ok = over_rail(s, at);
    if ok {
        add(
            s,
            Destination::Repository {
                pane: pane.into(),
                repo: repo.into(),
            },
        );
    }
    ok
}

pub(in crate::view) struct DragLink {
    target: Destination,
    pub(super) point: [f32; 2],
    pub(super) workbench: Option<[f32; 2]>,
    session: Option<u32>,
}

pub(in crate::view::island_dock) fn over_rail(s: &State, p: [f32; 2]) -> bool {
    !narrow(s)
        && !s.island_dock.collapsed
        && s.motion
            .anchor("island-shelf")
            .is_some_and(|r| gesture::contains_open(r, p.map(|v| v * crate::theme::zoom(s))))
}

fn link_state(s: &State, target: &Destination) -> (Option<String>, String) {
    let id = s
        .island_dock
        .glance
        .saved
        .links
        .iter()
        .find(|l| l.target == *target)
        .map(|l| l.id.clone());
    let label = tr(if id.is_some() {
        "从边栏移除"
    } else {
        "添加书签"
    });
    (id, label)
}

fn toggle_saved_link(s: &mut State, session: Option<u32>, id: Option<&str>, target: &Destination) {
    if session != s.backend_session {
        return;
    }
    if let Some(id) = id {
        remove(s, id);
    } else {
        add(s, target.clone());
    }
}

pub(in crate::view) fn folder_menu(
    s: &State,
    menu: crate::view::menu::Menu,
    path: String,
) -> crate::view::menu::Menu {
    let target = Destination::Folder { path };
    let ((id, label), session) = (link_state(s, &target), s.backend_session);
    menu.item("space-bookmark-folder", label, move |s| {
        crate::view::panels::close(s);
        toggle_saved_link(s, session, id.as_deref(), &target);
    })
}

pub(in crate::view) fn pin_button(s: &State, k: &Kit, key: &str, target: Destination) -> El {
    let ((id, label), drag, session) = (link_state(s, &target), target.clone(), s.backend_session);
    let saved = id.is_some();
    let mut btn = icon_button(
        key.to_owned(),
        label.clone(),
        &icons::BOOKMARK,
        28.0,
        k,
        move |s| {
            toggle_saved_link(s, session, id.as_deref(), &target);
        },
    )
    .help(label);
    if saved {
        btn = btn.fill(k.c.bg_accent.alpha(0.14));
    }
    if narrow(s) {
        return btn;
    }
    btn.on_drag(move |s: &mut State, d, tx| {
        let loc = chat_drop::locate(s, d, tx);
        match d.phase {
            Phase::Move if d.dx.hypot(d.dy) >= 6.0 || s.island_dock.glance.dragging.is_some() => {
                if tx.window_key().is_none_or(|k| k == "main")
                    || (loc.owner != "main" && s.carry_window.as_deref() != Some("main"))
                {
                    tx.local_only();
                }
                s.carry_window = Some(loc.owner);
                s.island_dock.glance.dragging = Some(DragLink {
                    target: drag.clone(),
                    point: loc.chip,
                    workbench: loc.workbench,
                    session,
                });
                tx.instant();
            }
            Phase::Up => {
                s.carry_window = None;
                if let Some(carry) = s.island_dock.glance.dragging.take()
                    && !d.cancelled()
                    && carry.session == s.backend_session
                    && loc.workbench.is_some_and(|at| over_rail(s, at))
                {
                    add(s, carry.target);
                }
            }
            _ => (),
        }
    })
}
