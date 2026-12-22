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
                        || s.bots.iter().any(|b| {
                            b["deleted"] != true
                                && b["hidden"] != true
                                && b["id"].as_str() == path.split('/').nth(1)
                        }))
            }
            Self::Repository { repo, .. } => island(s, pane)
                .and_then(connector_widget::kind)
                .is_some_and(|kind| connector_widget::has_project(s, kind, repo)),
            Self::Mail { .. } => island(s, pane).is_some_and(|item| item["kind"] == "mail"),
        }
    }

    /// Its pane, if open, lists exactly this.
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
                .map(|(_, name)| name)
                .unwrap_or_else(|| tr("资料空间")),
            Self::Repository { repo, .. } => repo.clone(),
            Self::Mail {
                pane,
                folder,
                filter,
            } => {
                let mailbox = pane_bookmark(s, pane).map(|p| p.name).unwrap_or_default();
                let label = match filter {
                    Filter::All => {
                        if folder.eq_ignore_ascii_case("inbox") {
                            tr("收件箱")
                        } else {
                            folder.clone()
                        }
                    }
                    Filter::Read => tr("已读"),
                    Filter::Unread => tr("未读"),
                    Filter::Starred => tr("星标"),
                };
                format!("{label} · {mailbox}")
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
    if !id.starts_with("link-") || island(s, id).is_some() {
        return None;
    }
    s.island_dock.glance.saved.links.iter().find(|l| l.id == id)
}

pub(super) fn target<'a>(s: &'a State, id: &'a str) -> &'a str {
    link(s, id).map_or(id, |l| l.target.pane())
}

/// What this bookmark opens inside its widget. A widget's own keeps the view it was left with,
/// unless that is the filter of a saved bookmark: then it shows everything again.
pub(super) fn destination(s: &State, id: &str) -> Option<Destination> {
    if let Some(l) = link(s, id) {
        return Some(l.target.clone());
    }
    let mut saved = s.island_dock.glance.saved.links.iter().map(|l| &l.target);
    let filter = saved.find(|target| target.pane() == id && target.listed(s))?;
    let pane = id.to_owned();
    let whole = match filter {
        // A place, not a filter.
        Destination::Folder { .. } => return None,
        Destination::Repository { .. } => Destination::Repository {
            pane,
            repo: String::new(),
        },
        Destination::Mail { .. } => {
            // An open letter stays.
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

/// An open pane already shows what this bookmark opens.
pub(super) fn showing(s: &State, id: &str) -> bool {
    let pane = target(s, id);
    columns(s).into_iter().flatten().any(|shown| shown == pane)
        && destination(s, id).is_none_or(|target| target.listed(s))
}

pub(super) fn entry<'a>(s: &'a State, id: &str) -> Option<Bookmark<'a>> {
    if let Some(l) = link(s, id) {
        if !l.target.available(s) {
            return None;
        }
        let mut b = pane_bookmark(s, l.target.pane())?;
        b.id = &l.id;
        b.name = l.target.name(s);
        b.pinned = false;
        return Some(b);
    }
    pane_bookmark(s, id)
}

pub(super) fn family(s: &State, item: &Bookmark<'_>) -> Option<&'static str> {
    if pinned_space(s, item.id) {
        // The owner's Space button must still go straight to the root.
        None
    } else if item.mail {
        Some("mail")
    } else if target(s, item.id) == SPACE {
        Some(SPACE)
    } else {
        item.connector
    }
}

pub(super) fn members<'a>(s: &'a State, family_id: &str) -> Vec<Bookmark<'a>> {
    all(s)
        .into_iter()
        .filter(|b| family(s, b) == Some(family_id))
        .collect()
}

fn all(s: &State) -> Vec<Bookmark<'_>> {
    let mut rows = items(s);
    rows.retain(|b| !pinned_space(s, b.id) && !pinned_usage(s, b.id));
    rows.extend(
        s.island_dock
            .glance
            .saved
            .links
            .iter()
            .filter_map(|l| entry(s, &l.id)),
    );
    rows.sort_by_key(|item| {
        (
            !item.pinned,
            s.island_dock
                .order
                .iter()
                .position(|id| id == item.id)
                .unwrap_or(usize::MAX),
        )
    });
    rows
}

pub(in crate::view::island_dock) fn group(s: &State, id: &str) -> Option<&'static str> {
    if s.island_dock.glance.saved.stacks.is_empty() {
        return None;
    }
    let kind = family(s, &entry(s, id)?)?;
    (s.island_dock.glance.saved.stacks.contains(kind) && members(s, kind).len() > 1).then_some(kind)
}

fn stacked_family(s: &State, item: &Bookmark<'_>) -> Option<&'static str> {
    family(s, item).filter(|kind| s.island_dock.glance.saved.stacks.contains(*kind))
}

pub(in crate::view::island_dock) fn bookmarks(s: &State) -> Vec<Bookmark<'_>> {
    sort_groups(s)
        .into_iter()
        .filter_map(|mut group| (!group.is_empty()).then(|| group.swap_remove(0)))
        .collect()
}

// Only a committed move needs the hidden members behind each visible bookmark.
// A real widget always leads its stack even when a saved shortcut was ordered ahead of it.
pub(in crate::view::island_dock) fn sort_groups(s: &State) -> Vec<Vec<Bookmark<'_>>> {
    let mut slots = HashMap::new();
    let mut groups: Vec<Vec<Bookmark<'_>>> = Vec::new();
    for item in all(s) {
        if let Some(kind) = stacked_family(s, &item) {
            let slot = *slots.entry(kind).or_insert(groups.len());
            if let Some(group) = groups.get_mut(slot) {
                if group[0].id.starts_with("link-") && !item.id.starts_with("link-") {
                    group.insert(0, item);
                } else {
                    group.push(item);
                }
                continue;
            }
        }
        groups.push(vec![item]);
    }
    groups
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
            g.stack = Some(kind.into());
            g.held = true;
        }
    } else if stay {
        enter(s, id, true);
    }
    s.island_dock.flyout = None;
    changed(s);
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
    changed(s);
}

/// What a saved bookmark is called while its destination is there.
pub(in crate::view::island_dock) fn saved_name(s: &State, id: &str) -> Option<String> {
    link(s, id).and_then(|l| entry(s, &l.id)).map(|b| b.name)
}

pub(super) fn ask_remove(s: &mut State, id: &str) {
    // A card in its own window would otherwise get the question.
    s.panel = None;
    if passing(s) {
        // Without the pointer nothing would close the list after the answer.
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
    let g = &mut s.island_dock.glance;
    g.saved.links.retain(|l| l.id != id);
    g.dismiss();
    s.island_dock.flyout = None;
    changed(s);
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
    if !over_rail(s, at) {
        return false;
    }
    add(
        s,
        Destination::Repository {
            pane: pane.into(),
            repo: repo.into(),
        },
    );
    true
}

pub(in crate::view) struct DragLink {
    target: Destination,
    pub(super) point: [f32; 2],
    pub(super) workbench: Option<[f32; 2]>,
    session: Option<u32>,
}

pub(in crate::view::island_dock) fn over_rail(s: &State, p: [f32; 2]) -> bool {
    if narrow(s) || s.island_dock.collapsed {
        return false;
    }
    let Some([left, top, w, h]) = s.motion.anchor("island-shelf") else {
        return false;
    };
    let [x, y] = p.map(|v| v * crate::theme::zoom(s));
    (left..left + w).contains(&x) && (top..top + h).contains(&y)
}

pub(in crate::view) fn folder_menu(
    s: &State,
    menu: crate::view::menu::Menu,
    path: String,
) -> crate::view::menu::Menu {
    let target = Destination::Folder { path };
    let id = s
        .island_dock
        .glance
        .saved
        .links
        .iter()
        .find(|l| l.target == target)
        .map(|l| l.id.clone());
    let label = if id.is_some() {
        tr("移除书签")
    } else {
        tr("添加书签")
    };
    let session = s.backend_session;
    menu.item("space-bookmark-folder", label, move |s| {
        crate::view::panels::close(s);
        if session != s.backend_session {
            return;
        }
        if let Some(id) = &id {
            remove(s, id);
        } else {
            add(s, target.clone());
        }
    })
}

pub(in crate::view) fn pin_button(s: &State, k: &Kit, key: &str, target: Destination) -> El {
    let id = s
        .island_dock
        .glance
        .saved
        .links
        .iter()
        .find(|l| l.target == target)
        .map(|l| l.id.clone());
    let saved = id.is_some();
    let label = if saved {
        tr("移除书签")
    } else {
        tr("添加书签")
    };
    let drag = target.clone();
    let session = s.backend_session;
    let mut key = icon_button(
        key.to_owned(),
        label.clone(),
        &icons::BOOKMARK,
        28.0,
        k,
        move |s| {
            if s.backend_session != session {
                return;
            }
            if let Some(id) = &id {
                remove(s, id)
            } else {
                add(s, target.clone());
            }
        },
    )
    .help(label);
    if saved {
        key = key.fill(k.c.bg_accent.alpha(0.14));
    }
    if narrow(s) {
        return key;
    }
    key.on_drag(move |s: &mut State, d, tx| {
        let loc = chat_drop::locate(s, d, tx);
        match d.phase {
            Phase::Move if d.dx.hypot(d.dy) >= 6.0 || s.island_dock.glance.dragging.is_some() => {
                // Crossing the window boundary must also repaint the old chip owner.
                if tx.window_key().is_none_or(|key| key == "main")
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
