//! The usage bookmark, its glance and its full pane share the edge's selected computer.
use super::*;
use crate::view::{
    icon_button, icons,
    island_dock::{self, USAGE},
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

/// Never put the primary's quota beneath a remote computer's name while the request is in flight.
pub(super) fn source(s: &State) -> (Option<&Value>, Option<String>) {
    if s.moves_bots()
        && let Some(id) = &s.usage_edge_computer
        && let Some((_, name)) = s
            .online_desktops()
            .into_iter()
            .find(|(other, _)| other == id)
    {
        return (s.panel_cache.get(&s.edge_limits()), Some(name));
    }
    (limits_board(s), None)
}

pub(in crate::view) fn widget_mark(s: &State, k: &Kit, size: f32) -> El {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let (Some(board), _) = source(s)
        && let Some(ring) = crate::desktop::edge::visible_rings(board, &s.usage_edge_hidden)
            .into_iter()
            .min_by_key(|ring| ring.left)
    {
        return crate::desktop::edge::ring_mark(k, &ring, size);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = s;
    rune::icon(&icons::CHART_COLUMN, size)
        .color(k.c.text_base)
        .group_color(k.c.text_accent)
}

pub(in crate::view) fn widget_rows(s: &State) -> Vec<(String, String, String)> {
    let (board, computer) = source(s);
    let Some(board) = board else {
        return computer
            .into_iter()
            .map(|name| (name, tr("正在读取"), String::new()))
            .collect();
    };
    if let Some(err) = board["error"]
        .as_str()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        return computer
            .into_iter()
            .map(|name| (name, err.to_owned(), String::new()))
            .collect();
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let mut rows: Vec<_> = crate::desktop::edge::visible_rings(board, &s.usage_edge_hidden)
        .into_iter()
        .map(|ring| {
            let provider = PROVIDERS
                .iter()
                .find(|(id, _)| *id == ring.provider)
                .map_or(ring.provider.as_str(), |(_, name)| *name);
            (
                provider.to_owned(),
                ring.display_label,
                ring.left,
                ring.reset,
            )
        })
        .collect();
    // Linux and mobile clients have no native overlay or per-ring filters.
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut rows: Vec<_> = groups(Some(board))
        .iter()
        .flat_map(|group| {
            group.list("rows").iter().filter_map(move |window| {
                Some((
                    group["name"].as_str()?.to_owned(),
                    window["label"].as_str().unwrap_or_default().to_owned(),
                    window["left"].as_i64()?.clamp(0, 100) as u8,
                    window["reset"].as_str().unwrap_or_default().to_owned(),
                ))
            })
        })
        .collect();
    rows.sort_by_key(|row| row.2);
    rows.into_iter()
        .map(|(provider, label, left, reset)| {
            let title = if label.is_empty() || label == provider {
                provider
            } else {
                format!("{provider} · {label}")
            };
            let detail = match &computer {
                Some(name) if !reset.is_empty() => format!("{reset} · {name}"),
                Some(name) => name.clone(),
                None => reset,
            };
            (title, detail, t("剩 {0}%", &[&left.to_string()]))
        })
        .collect()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn computer_key(s: &State, k: &Kit, name: Option<String>, width: f32) -> Option<El> {
    if !s.moves_bots() || s.online_desktops().is_empty() {
        return None;
    }
    let name = name.unwrap_or_else(|| tr("主服务器"));
    Some(
        crate::theme::Button::new(name.clone())
            .control_size(ControlSize::Mini)
            .label_with(move |style, ink| {
                row()
                    .center_y()
                    .min_w(0.)
                    .shrink()
                    .gap(4.)
                    .child(
                        text(name)
                            .font(style)
                            .color(ink)
                            .max_lines(1)
                            .shrink()
                            .truncate(),
                    )
                    .child(
                        rune::icon(&icons::ARROW_RIGHT, 14.)
                            .color(ink)
                            .a11y_hidden(),
                    )
            })
            .on_press(|s| s.turn_edge_computer(1))
            .build(k)
            .key("usage-computer-next")
            .max_w(width * 0.60)
            .help(tr("切换")),
    )
}

pub(in crate::view) fn widget(s: &State, k: &Kit, [width, _]: [f32; 2]) -> El {
    let storage = storage_shown(s) && s.usage.storage;
    let header = island_dock::header("usage-widget-header")
        .children(island_dock::heading_mark(s, k, USAGE))
        .child(
            text(tr(if storage { "存储" } else { "用量" }))
                .role("heading")
                .font(font(k, 15., 600.))
                .color(k.c.text_base)
                .max_lines(1)
                .grow(1.)
                .min_w(0.)
                .truncate(),
        )
        .children(scan_status(s, k, true))
        .children(storage_shown(s).then(|| {
            let (key, label, icon) = if storage {
                ("usage-page-usage", "用量", &icons::CHART_COLUMN)
            } else {
                ("usage-page-storage", "存储", &icons::PIE_CHART)
            };
            icon_button(
                key,
                tr(label),
                icon,
                island_dock::key_size(s, USAGE),
                k,
                move |s| s.show_usage_storage(!storage),
            )
        }));
    let header = island_dock::header_actions(s, k, USAGE, header, "usage-minimize", |_| {});
    let inner = (width - 24.).max(1.);
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let (board, computer) = {
        let (board, name) = source(s);
        (board, computer_key(s, k, name, inner))
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let (board, computer) = (limits_board(s), None);
    let controls = ranges(s, k, inner).map(|line| line.py(0.));
    let scroll = col()
        .key("usage-widget-scroll")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .px(12.)
                .pt(crate::theme::RING)
                .pb(12.)
                .child(report(s, k, inner, board, computer, controls)),
        );
    col()
        .key("usage-widget")
        .h_full()
        .min_h(0.)
        .w_full()
        .child(header)
        // The body already reserves 12pt on both sides. Extra scrollbar padding would
        // silently take another 8pt from the plot after its labels and tip were positioned.
        .child(parts::bare_scrollbar(k, scroll))
}
