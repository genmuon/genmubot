//! Mailbox folder tabs, filter toolbar, message list rows, and context menus.
use super::*;

pub(super) fn folder_icon(role: Option<&str>) -> &'static rune::Icon {
    match role {
        Some("sent") => &crate::view::icons::SEND,
        Some("drafts") => &crate::view::panels::icons::FILE_TEXT,
        Some("junk") => &crate::view::icons::TRIANGLE_ALERT,
        Some("archive") => &crate::view::icons::ARCHIVE,
        Some("trash") => &crate::view::icons::TRASH_2,
        Some("inbox") => &crate::view::icons::INBOX,
        _ => &crate::view::panels::icons::FOLDER,
    }
}

/// The everyday folders that can stand as tabs; drafts and junk always wait in the menu.
pub(super) const TAB_ROLES: [&str; 4] = ["inbox", "sent", "trash", "archive"];

/// The folders that stand as tabs: the everyday four the owner kept, then the ones pinned.
pub(super) fn tab_folders(b: &Mailbox) -> Vec<&Folder> {
    let pins = b.status.as_ref().map_or(&[][..], |status| &status.pins);
    let everyday = TAB_ROLES
        .iter()
        .filter(|role| b.setting_roles.iter().any(|kept| kept == *role))
        .filter_map(|role| b.folders.iter().find(|f| f.role.as_deref() == Some(*role)));
    let pinned = pins
        .iter()
        .filter_map(|name| b.folders.iter().find(|f| &f.name == name));
    let mut tabs: Vec<&Folder> = Vec::new();
    for folder in everyday.chain(pinned) {
        if !tabs.iter().any(|tab| tab.name == folder.name) {
            tabs.push(folder);
        }
    }
    tabs
}

pub(super) fn other_folders<'a>(b: &'a Mailbox, tabs: &[&Folder]) -> Vec<&'a Folder> {
    b.folders
        .iter()
        .filter(|f| !tabs.iter().any(|tab| tab.name == f.name))
        .collect()
}

/// What a folder is called: its role's name, or its own without the server's prefix.
pub(super) fn folder_title(folder: &Folder) -> String {
    match folder.role.as_deref() {
        Some(role) => tr(role_name(role)),
        None => ["INBOX.", "INBOX/", "[Gmail]/"]
            .iter()
            .find_map(|prefix| folder.label.strip_prefix(prefix))
            .unwrap_or(&folder.label)
            .to_owned(),
    }
}

pub(super) fn pin(s: &mut State, name: &str, on: bool) {
    let Some(mut pins) = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .map(|status| status.pins.clone())
    else {
        return;
    };
    pins.retain(|pinned| pinned != name);
    if on {
        pins.push(name.to_owned());
    }
    invoke(s, |scope| MailAction::Settings {
        scope,
        settings: json!({"pins": pins}),
    });
}

pub(in crate::view) const FOLDERS_MENU: &str = "mail-folders";

pub(in crate::view) fn folders_anchor(s: &State) -> Option<String> {
    let id = s.mail.current.as_deref()?;
    Some(format!("mail-folders-more-{id}"))
}

/// Other folders: every folder that is not a tab. A press opens one; carried up into the row of
/// tabs, it stays there as a tab of its own.
pub(in crate::view) fn folders_menu(s: &State, k: &Kit) -> Option<crate::view::menu::Menu> {
    let b = s.mail.mailbox()?;
    let tabs = tab_folders(b);
    let ready = s.ready && s.mail.session.is_some() && !s.mail.busy;
    let face = crate::theme::font(k, 13.0, 500.0);
    let mut list = crate::view::menu::Menu::new(260.0);
    for folder in other_folders(b, &tabs) {
        let title = folder_title(folder);
        let chosen = folder.name == b.folder;
        let (width, _) = rune::text::measure(&title, &[], face, None);
        let rect_key = format!("folder\0{}", folder.name);
        let (store_key, open, carried, kept) = (
            rect_key.clone(),
            folder.name.clone(),
            title.clone(),
            folder.name.clone(),
        );
        let line = crate::view::menu::line(
            k,
            format!("mail-other-{}", folder.name),
            title,
            Some(rune::icon(folder_icon(folder.role.as_deref()), 16.0).color(k.c.icon_base)),
            None,
            false,
            Some(chosen),
            false,
        )
        .on_drawn_layout_tx(move |s: &mut State, rect, tx: &mut rune::Tx| {
            s.mail.row_rects.insert(store_key.clone(), rect);
            tx.live_only();
        });
        let line = if ready {
            line.on_press(move |s: &mut State| {
                crate::view::panels::close(s);
                s.mail.folder(open.clone());
            })
            .on_drag(
                move |s: &mut State, drag: &mut rune::Drag, tx: &mut rune::Tx| {
                    let zoom = crate::theme::zoom(s);
                    match drag.phase {
                        Phase::Down => drag.data = 0.0,
                        Phase::Move if drag.dx.hypot(drag.dy) > 6.0 => {
                            drag.data = 1.0;
                            // A folder chip follows the pointer, and the row of tabs lights up for it.
                            s.carry_window = Some(tx.window_key().unwrap_or("main").to_owned());
                            s.mail.folder_drag = s.mail.row_rects.get(&rect_key).map(|rect| {
                                (
                                    [rect[0] / zoom + drag.x, rect[1] / zoom + drag.y],
                                    carried.clone(),
                                )
                            });
                            tx.instant();
                        }
                        Phase::Move => tx.live_only(),
                        Phase::Up => {
                            s.carry_window = None;
                            let dropped = s.mail.folder_drag.take();
                            if drag.cancelled() || drag.data < 1.0 {
                                return;
                            }
                            let over = |[x, y]: [f32; 2], [left, top, w, h]: [f32; 4]| {
                                (left..left + w).contains(&(x * zoom))
                                    && (top..top + h).contains(&(y * zoom))
                            };
                            if let (Some((point, _)), Some(tabs)) = (dropped, s.mail.tabs_rect)
                                && over(point, tabs)
                            {
                                crate::view::panels::close(s);
                                pin(s, &kept, true);
                            }
                        }
                    }
                },
            )
        } else {
            line.disabled(true)
                .focusable(false)
                .hover(rune::Color::TRANSPARENT)
                .opacity(0.45)
        };
        let glyphs = 1.0 + f32::from(chosen);
        list = list.raw(line, width + 16.0 + glyphs * 24.0, 28.0);
    }
    Some(list)
}

pub(in crate::view) fn folder_menu_items(
    s: &State,
    island: &str,
    name: &str,
) -> Vec<(&'static str, bool, crate::view::context_menu::Pick)> {
    let ready = s.ready && s.mail.session.is_some() && !s.mail.busy_for(island);
    let (island, name) = (island.to_owned(), name.to_owned());
    vec![(
        "取消固定",
        ready,
        Box::new(move |s: &mut State, _: &mut rune::Tx| {
            if s.mail.current.as_deref() != Some(island.as_str()) {
                s.mail.cancel_assistant();
            }
            s.mail.activate(Some(island.clone()));
            s.mail.settings_page = false;
            pin(s, &name, false);
        }),
    )]
}

/// Tabs compact: every folder's glyph, and the chosen one's name beside it.
pub(super) fn folder_tab(
    view: &View<'_>,
    k: &Kit,
    key: String,
    name: String,
    glyph: &'static rune::Icon,
    selected: bool,
    pick: impl Fn(&mut State) + 'static,
) -> El {
    let disabled = view.mail.busy || !view.ready || view.mail.session.is_none();
    let tab = crate::view::tabs::compact(
        k,
        &format!(
            "mail-folders-{}",
            view.mail.current.as_deref().unwrap_or_default()
        ),
        &key,
        (&name, glyph),
        selected,
        disabled,
        view.action(pick),
    );
    crate::view::conversation::goes_on_typing(view, tab)
}

pub(super) fn list_tools(s: &View<'_>, k: &Kit, pane_w: f32) -> El {
    let b = s.mail.mailbox().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let mut body = col().key("mail-folder-body").w_full().gap(8.0);
    // The four everyday boxes and the folders pinned beside them are tabs; every other folder
    // (Notes, Junk, labels, a Sent with a name of its own) waits under Other folders at the end.
    let shown = tab_folders(b);
    let rest = other_folders(b, &shown);
    if shown.len() + rest.len() > 1 {
        let pins = b.status.as_ref().map_or(&[][..], |status| &status.pins);
        let mut folders = row()
            .gap(2.0)
            .center_y()
            .motion(crate::view::tabs::motion())
            .role("tablist")
            .label(tr("文件夹"))
            .focus_group();
        for folder in shown {
            let name = folder.name.clone();
            let mut tab = folder_tab(
                s,
                k,
                format!("mail-folder-{}", folder.name),
                folder_title(folder),
                folder_icon(folder.role.as_deref()),
                b.folder == name,
                move |s| s.mail.folder(name.clone()),
            );
            if pins.contains(&folder.name) {
                let target = crate::view::context_menu::Target::MailFolder {
                    island: s.mail.current.clone().unwrap_or_default(),
                    name: folder.name.clone(),
                };
                tab = tab.on_secondary_press(s.secondary(move |s: &mut State, at, _| {
                    crate::view::context_menu::open(s, target.clone(), at)
                }));
            }
            folders = folders.child(tab);
        }
        let mut line = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .radius(crate::theme::radius::PILL)
            .child(folders.shrink().min_w(0.0).scroll_x())
            .child(el().grow(1.0))
            .on_drawn_layout_tx(s.layout(|s: &mut State, rect, tx| {
                s.mail.tabs_rect = Some(rect);
                tx.live_only();
            }));
        // A folder being carried out of the menu: the row shows it can land here.
        if s.mail.folder_drag.is_some() {
            line = line.fill(k.c.bg_accent.alpha(0.16));
        }
        if !rest.is_empty() {
            // The folder open from the menu shows its name here, as a chosen tab does.
            let open = rest.iter().find(|folder| folder.name == b.folder);
            let anchor = format!(
                "mail-folders-more-{}",
                s.mail.current.as_deref().unwrap_or_default()
            );
            s.motion.mark_mounted_anchor(&anchor);
            let more = folder_tab(
                s,
                k,
                anchor.clone(),
                open.map_or_else(|| tr("其他文件夹"), |folder| folder_title(folder)),
                open.map_or(&crate::view::icons::CHEVRON_DOWN, |folder| {
                    folder_icon(folder.role.as_deref())
                }),
                open.is_some(),
                |s| {
                    s.menu_at = None;
                    s.panel = Some(FOLDERS_MENU.into());
                },
            )
            .role("button")
            .label(tr("其他文件夹"))
            .on_drawn_layout_tx(move |s: &mut State, rect, tx: &mut rune::Tx| {
                s.motion.record_anchor(&anchor, rect);
                tx.live_only();
            });
            line = line.child(more);
        }
        body = body.child(line.key("mail-folder-strip"));
    }
    let search_island = s.mail.current.clone().unwrap_or_default();
    let search_edit_id = search_island.clone();
    let search_key_id = search_island.clone();
    let has_search = !b.search.text.is_empty() || !b.query.is_empty();
    let input = TextInput::new(&b.search)
        .label(tr("搜索邮件"))
        .placeholder(tr("搜索邮件"))
        .on_edit(s.edit(move |s: &mut State| {
            &mut s
                .mail
                .boxes
                .entry(search_edit_id.clone())
                .or_default()
                .search
        }))
        .on_submit(s.tx(|s: &mut State, _| {
            let q = s
                .mail
                .mailbox()
                .map(|b| b.search.text.clone())
                .unwrap_or_default();
            s.mail.search(q);
        }))
        .on_key(move |s: &mut State, event, _| {
            if event.key != rune::Key::Escape {
                return false;
            }
            if s.mail
                .boxes
                .get(&search_key_id)
                .is_some_and(|b| b.search.preedit().is_some())
            {
                return true;
            }
            let has_input = s
                .mail
                .boxes
                .get(&search_key_id)
                .is_some_and(|b| !b.search.text.is_empty() || !b.query.is_empty());
            if !has_input {
                return false;
            }
            if s.mail.current.as_deref() != Some(search_key_id.as_str()) {
                s.mail.cancel_assistant();
            }
            s.mail.activate(Some(search_key_id.clone()));
            s.mail.settings_page = false;
            let needs_refresh = s
                .mail
                .mailbox_mut()
                .map(|b| {
                    let focused = b.search.focused;
                    b.search = rune::TextEdit::new("");
                    b.search.focused = focused;
                    !b.query.is_empty()
                })
                .unwrap_or(false);
            if needs_refresh {
                s.mail.search(String::new());
            }
            true
        });
    let input = if has_search {
        input.trailing(crate::view::panels::search_clear(
            k,
            "mail-search-clear",
            "清空搜索",
            blocked,
            s.action(|s| {
                let needs_refresh = s
                    .mail
                    .mailbox_mut()
                    .map(|b| {
                        let focused = b.search.focused;
                        b.search = rune::TextEdit::new("");
                        b.search.focused = focused;
                        !b.query.is_empty()
                    })
                    .unwrap_or(false);
                if needs_refresh {
                    s.mail.search(String::new());
                }
            }),
        ))
    } else {
        input
    };
    let mut search_bar = row().w_full().gap(4.0).center_y().child(
        crate::theme::search(k, input, b.search.focused)
            .key("mail-search")
            .grow(1.0)
            .min_w(0.0),
    );
    if let Some(pane) = s.mail.current.clone().filter(|_| !has_search && s.docked) {
        let target = crate::view::island_dock::glance::Destination::Mail {
            pane,
            folder: b.folder.clone(),
            filter: b.filter,
        };
        search_bar = search_bar.child(crate::view::island_dock::glance::pin_button(
            s,
            k,
            "mail-bookmark-filter",
            target,
        ));
    }
    body = body.child(search_bar.key("mail-search-row"));
    let empty = b.page().is_none_or(|page| {
        if b.filter == Filter::Starred {
            !page.list.iter().any(|item| item.flagged == Some(true))
        } else {
            page.list.is_empty()
        }
    });
    if !b.pop() {
        let tools = if b.selecting {
            let none = blocked || b.selected.is_empty();
            let all_starred = !b.selected.is_empty()
                && b.selected
                    .iter()
                    .all(|selected_id| b.is_flagged(selected_id));
            let archive_folder = b
                .named("archive")
                .filter(|_| b.role() != Some("archive"))
                .map(str::to_owned);
            let mut actions = row()
                .gap(2.0)
                .center_y()
                .child(tool_corner(
                    s,
                    "mail-mark-true",
                    "标为已读",
                    &crate::view::icons::CHECK,
                    crate::theme::radius::XS,
                    none,
                    k,
                    |s| {
                        let ids = ids(s);
                        invoke(s, |scope| MailAction::Mark {
                            scope,
                            ids,
                            seen: Some(true),
                            flagged: None,
                        });
                    },
                ))
                .child(tool_corner(
                    s,
                    "mail-mark-false",
                    "标为未读",
                    &crate::view::panels::icons::MAIL,
                    crate::theme::radius::XS,
                    none,
                    k,
                    |s| {
                        let ids = ids(s);
                        invoke(s, |scope| MailAction::Mark {
                            scope,
                            ids,
                            seen: Some(false),
                            flagged: None,
                        });
                    },
                ))
                .child(tool_corner(
                    s,
                    "mail-mark-star",
                    if all_starred {
                        "取消标星"
                    } else {
                        "标星"
                    },
                    &crate::view::icons::STAR,
                    crate::theme::radius::XS,
                    none,
                    k,
                    move |s| {
                        let ids = ids(s);
                        invoke(s, |scope| MailAction::Mark {
                            scope,
                            ids,
                            seen: None,
                            flagged: Some(!all_starred),
                        });
                    },
                ));
            if let Some(archive) = archive_folder {
                actions = actions.child(tool_corner(
                    s,
                    "mail-select-archive",
                    "归档",
                    &crate::view::icons::ARCHIVE,
                    crate::theme::radius::XS,
                    none,
                    k,
                    move |s| {
                        let ids = ids(s);
                        let to = archive.clone();
                        invoke(s, |scope| MailAction::Move { scope, ids, to });
                    },
                ));
            }
            actions = actions
                .child(tool_corner(
                    s,
                    "mail-delete",
                    if b.permanent_delete() {
                        "彻底删除"
                    } else {
                        "删除"
                    },
                    &crate::view::icons::TRASH_2,
                    crate::theme::radius::XS,
                    none,
                    k,
                    |s| {
                        let result = s.mail.request_delete(ids(s));
                        action_result(s, result);
                    },
                ))
                .child(tool_corner(
                    s,
                    "mail-select-to-chat",
                    "引用摘要到聊天",
                    &crate::view::icons::QUOTE_TEXT,
                    crate::theme::radius::XS,
                    none,
                    k,
                    |s| {
                        let selected_ids = ids(s);
                        if let Some(island) = s.mail.current.clone() {
                            quote_mails_to_chat(s, &island, &selected_ids);
                        }
                        if let Some(b) = s.mail.mailbox_mut() {
                            b.selecting = false;
                            b.selected.clear();
                        }
                    },
                ));
            let cancel = tool_corner(
                s,
                "mail-select-cancel",
                "取消",
                &crate::view::icons::X,
                crate::theme::radius::XS,
                false,
                k,
                |s| {
                    if let Some(b) = s.mail.mailbox_mut() {
                        b.selecting = false;
                        b.selected.clear();
                    }
                },
            );
            crate::theme::card(k)
                .px(6.0)
                .py(4.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .pl(4.0)
                        .center_y()
                        .child(
                            small(t("已选 {0} 封", &[&b.selected.len().to_string()]), k)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(cancel),
                )
                .child(actions)
        } else {
            const STRIP: &str = "mail-filters";
            let iconic = pane_w < 270.0 + (s.font_size - 14.0).max(0.0) * 10.0;
            let mut filters = crate::view::tabs::choices(k, STRIP, "筛选");
            for (filter, label, glyph) in [
                (Filter::All, "全部", &crate::view::icons::GRID2_X2),
                (Filter::Unread, "未读", &crate::view::panels::icons::MAIL),
                (Filter::Read, "已读", &crate::view::icons::CHECK),
                (Filter::Starred, "星标", &crate::view::icons::STAR),
            ] {
                let pick = std::rc::Rc::new(s.action(move |s: &mut State| s.mail.filter(filter)));
                filters = filters.child(crate::view::tabs::named(
                    s,
                    k,
                    STRIP,
                    &format!("mail-filter-{filter:?}"),
                    &tr(label),
                    glyph,
                    iconic,
                    b.filter == filter,
                    blocked,
                    move |s: &mut State| pick(s),
                ));
            }
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(filters)
                .child(el().grow(1.0))
                .child(tool(
                    s,
                    "mail-select",
                    "多选",
                    &crate::view::icons::LIST_CHECKS,
                    blocked || empty,
                    k,
                    |s| {
                        if let Some(b) = s.mail.mailbox_mut() {
                            b.selecting = true;
                            b.selected.clear();
                        }
                    },
                ))
        };
        body = body.child(tools.key("mail-toolbar-row"));
    }
    body
}

pub(super) fn list(s: &View<'_>, k: &Kit) -> El {
    let b = s.mail.mailbox().unwrap();
    let body = col().w_full().gap(8.);
    let starred_only = b.filter == Filter::Starred;
    let Some(page) = b.page() else {
        if s.mail.error.is_some() {
            return body;
        }
        return body.child(
            crate::view::loading(k)
                .key("mail-loading")
                .instant_changes(),
        );
    };
    let visible_count = if starred_only {
        page.list
            .iter()
            .filter(|item| item.flagged == Some(true))
            .count()
    } else {
        page.list.len()
    };
    if visible_count == 0 && !(starred_only && page.more) {
        let empty_label = if !b.query.is_empty() {
            tr("没有找到匹配的邮件")
        } else if starred_only {
            tr("没有星标邮件")
        } else {
            tr("没有邮件")
        };
        return body.child(
            crate::view::empty_state(s, k, &crate::view::panels::icons::MAIL, &empty_label, true)
                .instant_changes(),
        );
    }
    let list = if visible_count == 0 {
        let empty_label = if !b.query.is_empty() {
            tr("没有找到匹配的邮件")
        } else {
            tr("没有星标邮件")
        };
        crate::view::empty_state(s, k, &crate::view::panels::icons::MAIL, &empty_label, true)
    } else if visible_count > 60 {
        let count = visible_count;
        let current = s.mail.current.clone();
        let settings_page = s.mail.settings_page;
        let docked = s.docked;
        let page_key = b.key();
        let revision = b.revision;
        let row_kit = k.clone();
        let key_current = current.clone();
        let key_page = page_key.clone();
        let row_current = current.clone();
        let row_page = page_key.clone();
        let visible_indices: Option<std::rc::Rc<Vec<usize>>> = starred_only.then(|| {
            std::rc::Rc::new(
                page.list
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, item)| (item.flagged == Some(true)).then_some(idx))
                    .collect(),
            )
        });
        let key_indices = visible_indices.clone();
        let row_indices = visible_indices;
        let row_estimate = 45.0 * (s.font_size / 14.0).clamp(0.85, 1.5);
        crate::view::virtual_column()
            .key("mail-list-rows")
            .w_full()
            .role("list")
            .virtual_rows(
                count,
                row_estimate,
                move |state: &State, i| {
                    let list_idx = match &key_indices {
                        Some(indices) => indices.get(i).copied(),
                        None => Some(i),
                    };
                    let id = list_idx
                        .and_then(|idx| {
                            key_current
                                .as_deref()
                                .and_then(|id| state.mail.boxes.get(id))
                                .and_then(|b| b.pages.get(&key_page))
                                .and_then(|p| p.list.get(idx))
                        })
                        .map(|item| item.id.as_str());
                    std::borrow::Cow::Owned(match id {
                        Some(id) => format!("mail-row-{id}"),
                        None => format!("mail-row-{i}"),
                    })
                },
                move |state: &State, i| {
                    let fallback = MailUi::default();
                    let mut view = View::new(state, row_current.clone(), settings_page, &fallback);
                    view.docked = docked;
                    let Some(list_idx) = (match &row_indices {
                        Some(indices) => indices.get(i).copied(),
                        None => Some(i),
                    }) else {
                        return el();
                    };
                    let Some(item) = view
                        .mail
                        .mailbox()
                        .and_then(|b| b.pages.get(&row_page))
                        .and_then(|p| p.list.get(list_idx))
                    else {
                        return el();
                    };
                    let row_el = mail_row(&view, &row_kit, item);
                    if i > 0 {
                        col()
                            .w_full()
                            .child(crate::theme::hairline(&row_kit))
                            .child(row_el)
                    } else {
                        col().w_full().child(row_el)
                    }
                },
            )
            .virtual_rows_version((
                (current, page_key, b.filter, b.role()),
                (revision, b.list_revision, count),
                (b.selecting, &b.selected),
                (
                    k.dark,
                    s.language.as_str(),
                    docked,
                    settings_page,
                    s.font_size.to_bits(),
                    s.ui_size.to_bits(),
                ),
            ))
    } else {
        // Keep each pane's handlers bound to its mailbox. Page writes and flag changes
        // already bump list_revision, so typing in chat need not rebuild every summary.
        let version = (
            (
                s.mail.session,
                s.mail.settings_page,
                s.docked,
                s.ready,
                s.mail.busy,
                crate::view::conversation::typing(s, crate::view::quota::PHONE),
            ),
            (
                b.revision,
                b.list_revision,
                b.key(),
                b.filter,
                b.role(),
                b.pop(),
            ),
            (b.selecting, &b.selected, visible_count),
            (
                k.dark,
                &k.c,
                &k.ty,
                &s.language,
                chrono::Local::now().date_naive(),
            ),
        );
        let island = s.mail.current.as_deref().unwrap_or_default();
        rune::memo(format!("mail-list-{island}"), version, || {
            crate::view::divided(
                k,
                page.list
                    .iter()
                    .filter(|item| !starred_only || item.flagged == Some(true))
                    .map(|item| mail_row(s, k, item))
                    .collect(),
            )
        })
    };
    let list = if visible_count > 0 {
        crate::theme::card(k)
            .key("mail-messages")
            .px(8.0)
            .py(4.0)
            .child(list)
    } else {
        list
    };
    let mut rows = col().w_full().gap(4.0).instant_changes().child(list);
    if page.more {
        let skip = page.list.len();
        let island = s.mail.current.clone().unwrap_or_default();
        // The list key and revision scope the marker: a new filter, folder or reload asks again.
        let asked = format!("{island}/{}/{}/{skip}", b.key(), b.revision);
        let load = s.action(move |s| s.mail.load_list(skip));
        if s.mail.error.is_some() {
            // A failed page read is not retried by itself; the reader asks again.
            return body.child(rows.child(row().child(text_link(
                s,
                "mail-older-retry",
                tr("重试"),
                s.mail.busy,
                k,
                move |s, _| s.mail.load_list(skip),
            ))));
        }
        rows = rows.child(
            crate::view::parts::spinner(k, 16.0)
                .key("mail-older")
                .role("status")
                .label(tr("正在读取更早的邮件"))
                // Once the end of the list is in view, read the next page.
                .on_drawn_layout_tx(move |s: &mut State, [_, y, _, _], tx| {
                    let near = s
                        .mail_bottoms
                        .get(&island)
                        .is_some_and(|end| y <= end + 200.0);
                    if near
                        && !s.mail.busy_for(&island)
                        && s.mail.session.is_some()
                        && s.mail_older_asked != asked
                    {
                        s.mail_older_asked = asked.clone();
                        load(s);
                    } else {
                        tx.live_only();
                    }
                }),
        );
    }
    body.child(rows)
}

pub(in crate::view) fn menu_items(
    s: &State,
    island: &str,
    id: &str,
) -> Vec<(&'static str, bool, crate::view::context_menu::Pick)> {
    let Some(b) = s.mail.boxes.get(island) else {
        return Vec::new();
    };
    let ready = s.ready && s.mail.session.is_some() && !s.mail.busy_for(island);
    let unread = b
        .page()
        .and_then(|page| page.list.iter().find(|item| item.id == id))
        .is_some_and(|item| item.seen == Some(false));
    let flagged = b.is_flagged(id);
    let bind = |s: &mut State, island: &str| {
        if s.mail.current.as_deref() != Some(island) {
            s.mail.cancel_assistant();
        }
        s.mail.activate(Some(island.to_owned()));
        s.mail.settings_page = false;
    };
    let mut items: Vec<(&'static str, bool, crate::view::context_menu::Pick)> = Vec::new();
    if !b.pop() {
        {
            let (island, id) = (island.to_owned(), id.to_owned());
            let mark_seen = unread;
            items.push((
                if unread {
                    "标为已读"
                } else {
                    "标为未读"
                },
                ready,
                Box::new(move |s: &mut State, _: &mut rune::Tx| {
                    bind(s, &island);
                    let ids = vec![id.clone()];
                    invoke(s, |scope| MailAction::Mark {
                        scope,
                        ids,
                        seen: Some(mark_seen),
                        flagged: None,
                    });
                }),
            ));
        }
        {
            let (island, id) = (island.to_owned(), id.to_owned());
            items.push((
                if flagged { "取消标星" } else { "标星" },
                ready,
                Box::new(move |s: &mut State, _: &mut rune::Tx| {
                    bind(s, &island);
                    let ids = vec![id.clone()];
                    invoke(s, |scope| MailAction::Mark {
                        scope,
                        ids,
                        seen: None,
                        flagged: Some(!flagged),
                    });
                }),
            ));
        }
        if let Some(archive) = b
            .named("archive")
            .filter(|_| b.role() != Some("archive"))
            .map(str::to_owned)
        {
            let (island, id) = (island.to_owned(), id.to_owned());
            items.push((
                "归档",
                ready,
                Box::new(move |s: &mut State, _: &mut rune::Tx| {
                    bind(s, &island);
                    let ids = vec![id.clone()];
                    let to = archive.clone();
                    invoke(s, |scope| MailAction::Move { scope, ids, to });
                }),
            ));
        }
    }
    {
        let (island, id) = (island.to_owned(), id.to_owned());
        items.push((
            "引用摘要到聊天",
            s.ready && (s.backend_session.is_some() || s.fixture),
            Box::new(move |s: &mut State, _: &mut rune::Tx| {
                quote_mails_to_chat(s, &island, std::slice::from_ref(&id));
            }),
        ));
    }
    let (island, id) = (island.to_owned(), id.to_owned());
    items.push((
        if b.permanent_delete() {
            "彻底删除"
        } else {
            "删除"
        },
        ready,
        Box::new(move |s: &mut State, _: &mut rune::Tx| {
            bind(s, &island);
            let result = s.mail.request_delete(vec![id.clone()]);
            action_result(s, result);
        }),
    ));
    items
}

pub(super) fn star_color(k: &Kit) -> rune::Color {
    crate::theme::parse(crate::theme::palette::AMBER_400).unwrap_or(k.c.text_accent)
}

pub(super) fn star_button(
    s: &View<'_>,
    k: &Kit,
    key: String,
    id: String,
    flagged: bool,
    blocked: bool,
) -> El {
    let tip = tr(if flagged { "取消标星" } else { "标星" });
    let glyph = if flagged {
        rune::icon(&crate::view::icons::STAR, 14.0).color(star_color(k))
    } else {
        let ink = crate::theme::control_line(k, k.c.text_muted.alpha(0.55));
        rune::icon(&crate::view::icons::STAR_EDGE, 14.0).color(ink)
    };
    let button = crate::view::icon_key::keeps_typing(el(), crate::view::quota::PHONE)
        .key(key)
        .size(24.0, 24.0)
        .center()
        .radius(crate::theme::radius::XS)
        .hover(crate::theme::hover_fill(k))
        .role("button")
        .label(tip.clone())
        .help(tip)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::XS)
        .child(glyph.a11y_hidden());
    if blocked {
        button.aria_disabled(true).opacity(0.45)
    } else {
        button.on_press(s.action(move |s: &mut State| {
            let ids = vec![id.clone()];
            invoke(s, |scope| MailAction::Mark {
                scope,
                ids,
                seen: None,
                flagged: Some(!flagged),
            });
        }))
    }
}

pub(super) fn quote_mails_to_chat(s: &mut State, island: &str, ids: &[String]) {
    let Some(b) = s.mail.boxes.get(island) else {
        return;
    };
    let mut blocks = Vec::new();
    for id in ids {
        let summary = b
            .page()
            .and_then(|page| page.list.iter().find(|row| &row.id == id))
            .or_else(|| {
                b.pages
                    .iter()
                    .filter(|(key, _)| key.split('\0').next() == Some(b.folder.as_str()))
                    .find_map(|(_, page)| page.list.iter().find(|row| &row.id == id))
            });
        let letter = b.letter.as_ref().filter(|l| &l.id == id);
        let subject = letter
            .and_then(|l| l.subject.as_deref())
            .or_else(|| summary.and_then(|m| m.subject.as_deref()))
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| tr("（无主题）"));
        let who = letter
            .and_then(|l| l.from.as_deref())
            .or_else(|| {
                summary.and_then(|m| {
                    if b.role() == Some("sent") {
                        m.to.as_deref()
                    } else {
                        m.from.as_deref()
                    }
                })
            })
            .map(display_name)
            .unwrap_or_default();
        let date = letter
            .and_then(|l| l.date.as_deref())
            .or_else(|| summary.and_then(|m| m.date.as_deref()));
        let time = when(date, &s.language, true);
        let mut lines = vec![subject];
        let meta = [who.as_str(), time.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\u{2003}");
        if !meta.is_empty() {
            lines.push(meta);
        }
        if let Some(l) = letter {
            let (raw, _) = l.shown_text(!PAGES);
            let snippet: String = raw
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(240)
                .collect();
            if !snippet.is_empty() {
                lines.push(snippet);
            }
        }
        blocks.push(lines.join("\n"));
    }
    if blocks.is_empty() {
        return;
    }
    let name = island_name(s, island);
    crate::view::island_dock::show_workbench(s, island);
    let mut lines = blocks[0].lines();
    let card = crate::view::source_card::summary(
        "mail",
        lines.next().unwrap_or(&name),
        lines.next().unwrap_or(&name),
    );
    crate::view::widget::stage_card(s, &name, &blocks.join("\n\n"), Some(card));
}

pub(super) fn mail_row(s: &View<'_>, k: &Kit, item: &Summary) -> El {
    let b = s.mail.mailbox().unwrap();
    let id = item.id.clone();
    let island = s.mail.current.clone().unwrap();
    let folder = b.folder.clone();
    let open_id = id.clone();
    let menu_target = crate::view::context_menu::Target::Mail {
        island: island.clone(),
        id: id.clone(),
    };
    let reference = MailRef {
        island,
        folder,
        id: id.clone(),
    };
    let unread = item.seen == Some(false);
    let leading = if b.selecting {
        Checkbox::new(b.selected.contains(&id))
            .label(tr("选择邮件"))
            .hide_label()
            .build(k)
    } else {
        // `.mail-dot`: an 8pt slot that lines every name up, holding the unread dot.
        el().w(8.0)
            .center()
            .children(unread.then(|| crate::view::badge::dot(tr("未读"), k)))
    };
    let who = if b.role() == Some("sent") {
        item.to.as_deref()
    } else {
        item.from.as_deref()
    }
    .map(display_name)
    .filter(|who| !who.is_empty())
    .unwrap_or_else(|| "—".into());
    let subject = item
        .subject
        .clone()
        .filter(|subject| !subject.is_empty())
        .unwrap_or_else(|| tr("（无主题）"));
    let label = format!("{who}, {subject}");
    let chip_subject = subject.clone();
    let line = crate::view::list_row::states_with_corner(
        k,
        list_line(
            k,
            44.0,
            Some(leading),
            // A letter keeps its subject under its sender: both are read, and neither fits beside
            // the other in a narrow mailbox.
            col()
                .gap(2.0)
                .child(row_title(who, k, unread))
                .child(row_subtitle(subject, k, unread)),
        )
        .child(small(when(item.date.as_deref(), &s.language, false), k))
        .key(format!("mail-message-{id}"))
        .role("button")
        .label(label)
        .focusable(true)
        .preserve_focus_on_press(crate::view::conversation::typing(
            s,
            crate::view::quota::PHONE,
        ))
        .radius(crate::theme::radius::XS),
        false,
        crate::theme::radius::XS,
    )
    .press_scale(0.985);
    let line = line
        .on_press(s.action(move |s: &mut State| {
            if let Some(b) = s.mail.mailbox_mut().filter(|b| b.selecting) {
                if !b.selected.remove(&open_id) {
                    b.selected.insert(open_id.clone());
                }
            } else {
                if let Some(island) = s.mail.current.clone() {
                    s.edits.insert(
                        format!("{LAST_LETTER_PREFIX}{island}"),
                        rune::TextEdit::new(&open_id),
                    );
                }
                s.mail.read(open_id.clone());
                open_card(s);
            }
        }))
        .on_secondary_press(s.secondary(move |s: &mut State, at, _| {
            crate::view::context_menu::open(s, menu_target.clone(), at)
        }));
    if b.selecting {
        return line;
    }
    let line = line
        .touch_drag_axis(true)
        .on_drag(s.drag(move |s: &mut State, drag, tx| {
            let loc = crate::view::chat_drop::locate(s, drag, tx);
            match drag.phase {
                Phase::Down => {
                    drag.data = 0.0;
                }
                Phase::Move => {
                    if drag.data >= 1.0 || drag.dx.hypot(drag.dy) > 6.0 {
                        if drag.data < 1.0 {
                            drag.data = 1.0;
                            s.mail.dragging = Some(reference.clone());
                        }
                        crate::view::chat_drop::track_cross(s, loc.workbench, drag, |s| {
                            Some(crate::view::chat_drop::Item::Letter(
                                reference.clone(),
                                s.mail.scope()?,
                            ))
                        });
                        s.carry_window = Some(loc.owner);
                        s.mail.drag_chip = Some((loc.chip, chip_subject.clone()));
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                Phase::Up => {
                    s.mail.dragging = None;
                    s.mail.drag_chip = None;
                    s.carry_window = None;
                    if drag.data < 1.0 {
                        return;
                    }
                    let target = (!drag.cancelled()).then_some(loc.workbench).flatten();
                    crate::view::chat_drop::finish(s, target, tx);
                }
            }
        }));
    if b.pop() {
        return line;
    }
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let flagged = item.flagged == Some(true);
    row()
        .w_full()
        .center_y()
        .gap(2.0)
        .child(line.grow(1.0).min_w(0.0))
        .child(star_button(
            s,
            k,
            format!("mail-star-{id}"),
            id,
            flagged,
            blocked,
        ))
}
