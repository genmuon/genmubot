//! The usage bookmark, its glance and its full pane share the edge's selected computer.
use super::*;
use crate::view::{
    icons,
    island_dock::{self, USAGE, UsageSummary},
    parts,
};

pub(crate) fn open_widget(s: &mut State) {
    s.usage.peek = false;
    if !s.ready {
        return;
    }
    if !storage_shown(s) {
        s.usage.storage = false;
    }
    s.read_usage_panel();
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if s.moves_bots() {
        s.dispatch(Action::ReadPanel("/computers".into()));
        if s.usage_edge_computer.is_some() {
            s.dispatch(Action::ReadPanel(s.edge_limits()));
        }
    }
}

fn source_key(s: &State) -> (String, Option<String>) {
    if s.moves_bots()
        && let Some(id) = &s.usage_edge_computer
        && let Some((_, name)) = s
            .online_desktops()
            .into_iter()
            .find(|(other, _)| other == id)
    {
        return (s.edge_limits(), Some(name));
    }
    (USAGE_LIMITS.to_owned(), None)
}

pub(super) fn source(s: &State) -> (Option<&Value>, Option<String>) {
    let (key, computer) = source_key(s);
    (s.panel_cache.get(&key), computer)
}

fn cached_usage(s: &State) -> UsageSummary {
    let (key, computer) = source_key(s);
    let board = s.panel_cache.get(&key);
    let rev = board.map(|_| s.panel_cache.revision(&key));
    island_dock::cached_usage(
        s,
        &key,
        rev,
        computer.as_deref(),
        genmubot_client_core::i18n::current(),
        || {
            let fallback = |msg: String| UsageSummary {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                min_ring: None,
                rows: computer
                    .iter()
                    .map(|n| (n.clone(), msg.clone(), String::new()))
                    .collect(),
            };
            let Some(board) = board else {
                return fallback(tr("正在读取"));
            };
            if let Some(err) = board["error"]
                .as_str()
                .map(str::trim)
                .filter(|e| !e.is_empty())
            {
                return fallback(err.to_owned());
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let (min_ring, mut rows) = {
                let rings = crate::desktop::edge::visible_rings(board, &s.usage_edge_hidden);
                let min_ring = rings.iter().min_by_key(|r| r.left).cloned();
                let rows: Vec<_> = rings
                    .into_iter()
                    .map(|r| {
                        let p = PROVIDERS
                            .iter()
                            .find(|(id, _)| *id == r.provider)
                            .map_or(r.provider.as_str(), |(_, n)| *n);
                        (p.to_owned(), r.display_label, r.left, r.reset)
                    })
                    .collect();
                (min_ring, rows)
            };
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let mut rows: Vec<_> = groups(Some(board))
                .iter()
                .flat_map(|g| {
                    g.list("rows").iter().filter_map(move |w| {
                        Some((
                            g["name"].as_str()?.to_owned(),
                            w["label"].as_str().unwrap_or_default().to_owned(),
                            w["left"].as_i64()?.clamp(0, 100) as u8,
                            w["reset"].as_str().unwrap_or_default().to_owned(),
                        ))
                    })
                })
                .collect();
            rows.sort_by_key(|r| r.2);
            let rows = rows
                .into_iter()
                .map(|(p, l, left, reset)| {
                    let title = if l.is_empty() || l == p {
                        p
                    } else {
                        format!("{p}\u{2003}{l}")
                    };
                    let detail = match &computer {
                        Some(n) if !reset.is_empty() => format!("{reset}\u{2003}{n}"),
                        Some(n) => n.clone(),
                        None => reset,
                    };
                    (title, detail, t("剩 {0}%", &[&left.to_string()]))
                })
                .collect();
            UsageSummary {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                min_ring,
                rows,
            }
        },
    )
}

pub(in crate::view) fn widget_mark(s: &State, k: &Kit, size: f32) -> El {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Some(ring) = &cached_usage(s).min_ring {
        return crate::desktop::edge::ring_mark(k, ring, size);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = s;
    rune::icon(&icons::CHART_COLUMN, size)
        .color(k.c.icon_base)
        .group_color(k.c.text_accent)
}

pub(in crate::view) fn widget_rows(s: &State) -> Vec<(String, String, String)> {
    cached_usage(s).rows
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn computer_key(s: &State, k: &Kit, name: Option<String>, width: f32) -> Option<El> {
    if !s.moves_bots() || s.online_desktops().is_empty() {
        return None;
    }
    let name = name.unwrap_or_else(|| crate::view::primary_computer(s, "/computers"));
    Some(
        crate::theme::Button::new(name.clone())
            .control_size(ControlSize::Mini)
            .label_with(move |style, ink| {
                row()
                    .center_y()
                    .min_w(0.)
                    .shrink()
                    .gap(4.)
                    .child(island_dock::clipped(name, style, ink).max_lines(1).shrink())
                    .child(
                        rune::icon(&icons::ARROW_RIGHT, 14.)
                            .color(ink)
                            .a11y_hidden(),
                    )
            })
            .on_press(|s| s.turn_edge_computer(1))
            .build_beside_chat(s, k)
            .key("usage-computer-next")
            .max_w(width * 0.60)
            .help(tr("切换")),
    )
}

pub(in crate::view) fn widget(s: &State, k: &Kit, [width, _]: [f32; 2]) -> El {
    let head = island_dock::header("usage-widget-header")
        .children(island_dock::heading_mark(s, k, USAGE))
        .child(match page_tabs(s, k, width) {
            Some(tabs) => row().grow(1.).min_w(0.).center_y().child(tabs),
            None => island_dock::grow_text(tr("用量"), font(k, 15., 600.), k.c.text_base)
                .role("heading")
                .max_lines(1),
        })
        .children(scan_status(s, k, true));
    let header = island_dock::header_actions(
        s,
        k,
        USAGE,
        "usage-widget-header",
        head,
        None,
        "usage-minimize",
    );
    let inner = (width - 24.).max(1.);
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let (board, computer) = {
        let (b, n) = source(s);
        (b, computer_key(s, k, n, inner))
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let (board, computer) = (limits_board(s), None);
    let scroll = col()
        .key("usage-widget-scroll")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(island_dock::TOP_SCROLL)
        .child(
            col()
                .w_full()
                .px(12.)
                .pt(crate::theme::RING)
                .pb(12.)
                .child(report(
                    s,
                    k,
                    inner,
                    board,
                    computer,
                    ranges(s, k, inner).map(|l| l.py(0.)),
                )),
        );
    col()
        .key("usage-widget")
        .h_full()
        .min_h(0.)
        .w_full()
        .child(header)
        .child(parts::bare_scrollbar(k, scroll))
}
