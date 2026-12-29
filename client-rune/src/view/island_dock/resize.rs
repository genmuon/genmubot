//! Desktop panel pulls, following the workbench's edge and corner rules.
use super::*;
use rune::{Cursor, Key};
use serde::{Deserialize, Serialize};

pub(crate) const OWNER_WIDTH: f32 = 276.0;
pub(super) const MIN_WIDTH: f32 = 230.0;
pub(super) const MAX_WIDTH: f32 = 440.0;
pub(crate) const CHAT_WIDTH: f32 = 360.0;
const MIN_PANEL_HEIGHT: f32 = 320.0;
const SNAP: f32 = 6.0;
const HALF_GRIP: f32 = 4.0;
const CORNER: f32 = HALF_GRIP;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PanelBox {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    #[serde(rename = "bottomGap", alias = "bottom")]
    pub bottom: f32,
}

impl Default for PanelBox {
    fn default() -> Self {
        Self {
            left: PANEL_GAP,
            right: PANEL_GAP + OWNER_WIDTH,
            top: PANEL_GAP,
            bottom: PANEL_FLOOR,
        }
    }
}

impl PanelBox {
    pub(crate) fn restore(value: &Value) -> Self {
        serde_json::from_value::<Self>(value.clone())
            .ok()
            .filter(|b| {
                [b.left, b.right, b.top, b.bottom]
                    .into_iter()
                    .all(f32::is_finite)
            })
            .map(|mut p| {
                if value.get("bottom").is_some() && p.bottom == 72. {
                    p.bottom = PANEL_GAP;
                }
                p
            })
            .unwrap_or_default()
    }

    pub(super) fn fit(self, w: f32, h: f32, min_top: f32, reserve_second: bool) -> Self {
        let extra = if reserve_second {
            MIN_WIDTH + PANEL_GAP
        } else {
            0.0
        };
        let limit = w - CHAT_WIDTH - 2.0 * PANEL_GAP - extra;
        let right = self.right.clamp(
            PANEL_GAP + MIN_WIDTH,
            limit.min(self.left + MAX_WIDTH).max(PANEL_GAP + MIN_WIDTH),
        );
        let top = self
            .top
            .clamp(min_top, (h - PANEL_FLOOR - MIN_PANEL_HEIGHT).max(min_top));
        Self {
            right,
            top,
            left: self
                .left
                .clamp(PANEL_GAP.max(right - MAX_WIDTH), right - MIN_WIDTH),
            bottom: self
                .bottom
                .clamp(PANEL_FLOOR, (h - top - MIN_PANEL_HEIGHT).max(PANEL_FLOOR)),
        }
    }

    pub(super) fn width(self) -> f32 {
        self.right - self.left
    }
}

#[derive(Default, PartialEq)]
pub(super) struct Change {
    pub panel: Option<PanelBox>,
    pub second: Option<f32>,
    pub heights: Vec<(String, f32)>,
}

impl Change {
    fn apply(self, dock: &mut DockState) {
        if let Some(p) = self.panel {
            dock.panel = p;
        }
        if let Some(s) = self.second {
            dock.layout.second = Some(s);
        }
        dock.layout.heights.extend(self.heights);
    }
}

pub(super) struct Pull {
    start: Target,
    pub preview: Change,
}

#[derive(Clone)]
struct CellTarget {
    id: String,
    lane: usize,
    width: f32,
    height: f32,
    next: Option<(String, f32)>,
    column: Vec<(String, f32)>,
    peer_edges: Vec<f32>,
}

#[derive(Clone)]
struct Target {
    primary: PanelBox,
    keep_second: bool,
    cell: Option<CellTarget>,
}

impl Target {
    fn change(&self, grip: Grip, space: Space, dx: f32, dy: f32) -> Change {
        let mut change = Change::default();
        let Some(cell) = &self.cell else {
            let p = space.fit(grip.pulled(self.primary, dx, dy), self.keep_second);
            change.panel = (p != self.primary).then_some(p);
            return change;
        };
        if grip.1 != 0 && dx.abs() >= 1.0 {
            if cell.lane == 0 {
                let p = space.fit(
                    Grip(grip.0, grip.1, 0).pulled(self.primary, dx, 0.0),
                    self.keep_second,
                );
                change.panel = (p != self.primary).then_some(p);
            } else {
                let proposed = cell.width + dx;
                let aligned = if (proposed - self.primary.width()).abs() <= SNAP {
                    self.primary.width()
                } else {
                    proposed
                };
                change.second = Some(space.fit_second(aligned.round()));
            }
        }
        if grip.2 != 0
            && dy.abs() >= 1.0
            && let Some((other, below)) = &cell.next
        {
            let (pair, req) = (cell.height + below, cell.height + dy);
            let wanted = cell
                .peer_edges
                .iter()
                .copied()
                .find(|e| (*e - req).abs() <= SNAP)
                .unwrap_or(req)
                .clamp(MIN_HEIGHT, (pair - MIN_HEIGHT).max(MIN_HEIGHT))
                .round();
            change.heights = cell
                .column
                .iter()
                .map(|(pane, drawn)| {
                    let h = if pane == &cell.id {
                        wanted
                    } else if pane == other {
                        (pair - wanted).max(MIN_HEIGHT)
                    } else {
                        *drawn
                    };
                    (pane.clone(), h.round())
                })
                .collect();
        }
        change
    }
}

#[derive(Clone, Copy)]
struct Grip(&'static str, i8, i8);

const GRIPS: [Grip; 8] = [
    Grip("top", 0, -1),
    Grip("right", 1, 0),
    Grip("bottom", 0, 1),
    Grip("left", -1, 0),
    Grip("top-left", -1, -1),
    Grip("top-right", 1, -1),
    Grip("bottom-left", -1, 1),
    Grip("bottom-right", 1, 1),
];

impl Grip {
    fn pulled(self, mut b: PanelBox, dx: f32, dy: f32) -> PanelBox {
        match self.1 {
            -1 => b.left += dx,
            1 => b.right += dx,
            _ => {}
        }
        match self.2 {
            -1 => b.top += dy,
            1 => b.bottom -= dy,
            _ => {}
        }
        if (b.width() - OWNER_WIDTH).abs() <= SNAP {
            match self.1 {
                -1 => b.left = b.right - OWNER_WIDTH,
                1 => b.right = b.left + OWNER_WIDTH,
                _ => {}
            }
        }
        b
    }

    fn axis(start: f32, end: f32, side: i8, corner: bool) -> (f32, f32) {
        match (side, corner) {
            (0, _) => (start + CORNER, (end - start - 2.0 * CORNER).max(0.0)),
            (-1, true) => (start - HALF_GRIP, CORNER + HALF_GRIP),
            (_, true) => (end - CORNER, CORNER + HALF_GRIP),
            (-1, false) => (start - HALF_GRIP, 2.0 * HALF_GRIP),
            (_, false) => (end - HALF_GRIP, 2.0 * HALF_GRIP),
        }
    }

    fn draw(
        self,
        k: &Kit,
        space: Space,
        b: PanelBox,
        target: Target,
        (key, label): (String, &str),
        zoom: f32,
    ) -> El {
        let corner = self.1 != 0 && self.2 != 0;
        let (x, w) = Self::axis(b.left, b.right, self.1, corner);
        let (y, h) = Self::axis(b.top, space.height - b.bottom, self.2, corner);
        let initial = target.clone();
        let handle = abs_el(key, [x, y, w, h])
            .cursor(if corner {
                Cursor::Move
            } else if self.1 != 0 {
                Cursor::ResizeColumn
            } else {
                Cursor::ResizeRow
            })
            .local_only(true)
            .on_drag(move |s: &mut State, drag, tx| {
                let (dock, (dx, dy)) = (&mut s.island_dock, (drag.dx / zoom, drag.dy / zoom));
                match drag.phase {
                    Phase::Down => {
                        dock.pulling = Some(Pull {
                            start: initial.clone(),
                            preview: Change::default(),
                        })
                    }
                    Phase::Move => {
                        if let Some(pull) = &mut dock.pulling {
                            let next = pull.start.change(self, space, dx, dy);
                            if next == pull.preview {
                                tx.live_only();
                                return;
                            }
                            pull.preview = next;
                        }
                    }
                    Phase::Up => {
                        if let Some(pull) = dock.pulling.take()
                            && !drag.cancelled()
                        {
                            pull.start.change(self, space, dx, dy).apply(dock);
                        }
                    }
                }
                tx.instant();
            });
        if corner {
            return handle.a11y_hidden();
        }
        let (edge_val, edge) = match (self.1, self.2) {
            (-1, _) => (b.left, "左"),
            (1, _) => (b.right, "右"),
            (_, -1) => (b.top, "上"),
            _ => (b.bottom, "下"),
        };
        let (across, (bw, bh)) = if self.1 != 0 {
            (space.width, (4.0, 40.0))
        } else {
            (space.height, (40.0, 4.0))
        };
        handle
            .hover_group()
            .range_value(f64::from(edge_val), 0.0, f64::from(across.max(edge_val)))
            .child(
                crate::view::parts::resize_bar(k, self.1 != 0, false)
                    .absolute(((w - bw) / 2.0).max(0.0), ((h - bh) / 2.0).max(0.0)),
            )
            .role("separator")
            .label(t("调整{0}{1}边", &[label, &tr(edge)]))
            .focusable(true)
            .focus_halo(k, radius::XS)
            .on_key(move |s: &mut State, ev, tx| {
                let step = if ev.mods.shift { 40.0 } else { 10.0 };
                let (dx, dy) = match ev.key {
                    Key::Left if self.1 != 0 => (-step, 0.0),
                    Key::Right if self.1 != 0 => (step, 0.0),
                    Key::Up if self.2 != 0 => (0.0, -step),
                    Key::Down if self.2 != 0 => (0.0, step),
                    _ => return false,
                };
                target.change(self, space, dx, dy).apply(&mut s.island_dock);
                tx.instant();
                true
            })
    }
}

pub(super) fn grips(
    s: &State,
    k: &Kit,
    space: Space,
    box_: PanelBox,
    lanes: &[Vec<Pane<'_>>],
) -> Vec<El> {
    let (zoom, joined, keep_second) = (
        theme::zoom(s),
        lanes.iter().map(Vec::len).sum::<usize>() > 1,
        lanes.len() > 1,
    );
    let frame = Target {
        primary: space.panel,
        keep_second,
        cell: None,
    };
    let sidebar_label = tr("侧边栏");
    let mut handles: Vec<_> = GRIPS
        .into_iter()
        .filter(|g| !crate::view::quota::PHONE || g.2 >= 0)
        .filter(|g| !joined || (g.1 <= 0 && g.2 <= 0))
        .map(|g| {
            g.draw(
                k,
                space,
                box_,
                frame.clone(),
                (format!("dock-resize-{}", g.0), &sidebar_label),
                zoom,
            )
        })
        .collect();
    if !joined {
        return handles;
    }
    for (lane, panes) in lanes.iter().enumerate() {
        for (at, pane) in panes.iter().enumerate() {
            let target = Target {
                primary: space.panel,
                keep_second,
                cell: Some(CellTarget {
                    id: pane.id.to_owned(),
                    lane,
                    width: pane.box_.width(),
                    height: pane.height(space),
                    next: panes
                        .get(at + 1)
                        .map(|n| (n.id.to_owned(), n.height(space))),
                    peer_edges: lanes
                        .get(1 - lane)
                        .into_iter()
                        .flatten()
                        .map(|o| space.height - o.box_.bottom - pane.box_.top)
                        .collect(),
                    column: panes
                        .iter()
                        .map(|p| (p.id.to_owned(), p.height(space)))
                        .collect(),
                }),
            };
            let name = pane_bookmark(s, pane.id)
                .map(|i| i.name)
                .unwrap_or_else(|| tr("挂件"));
            let last = at + 1 == panes.len();
            for g in [GRIPS[1], GRIPS[2], GRIPS[7]] {
                if !last || g.2 == 0 {
                    handles.push(g.draw(
                        k,
                        space,
                        pane.box_,
                        target.clone(),
                        (format!("dock-cell-{}-{}", pane.id, g.0), &name),
                        zoom,
                    ));
                }
            }
        }
    }
    handles
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_divider_drag_moves_only_its_two_panes() {
        // Saved at 200 each, drawn at 300 each in a taller window.
        let column: Vec<(String, f32)> = ["a", "b", "c"]
            .into_iter()
            .map(|id| (id.to_owned(), 300.0))
            .collect();
        let target = Target {
            primary: PanelBox::default(),
            keep_second: true,
            cell: Some(CellTarget {
                id: "a".into(),
                lane: 1,
                width: 320.0,
                height: 300.0,
                next: Some(("b".into(), 300.0)),
                column,
                peer_edges: vec![330.0],
            }),
        };
        let aligned = target.change(GRIPS[7], Space::default(), -40.0, 26.0);
        assert_eq!(aligned.second, Some(OWNER_WIDTH));
        assert_eq!(aligned.heights[0].1, 330.0);
        assert_eq!(aligned.heights[1].1, 270.0);
        let change = target.change(GRIPS[2], Space::default(), 0.0, -10.0);
        assert_eq!(
            change.heights,
            [
                ("a".into(), 290.0),
                ("b".into(), 310.0),
                ("c".into(), 300.0)
            ]
        );
        let saved: HashMap<_, _> = change.heights.into_iter().collect();
        let ids = ["a", "b", "c"];
        assert_eq!(
            super::super::layout::row_heights(&ids, 920.0, |id| saved.get(id).copied()),
            [290.0, 310.0, 300.0]
        );
    }

    #[test]
    fn a_saved_panel_reclaims_only_the_former_bar_reservation() {
        for bottom in [72., 73., 105., 173.] {
            let saved = json!({"left": 13., "right": 307., "top": 18., "bottom": bottom});
            let panel = PanelBox::restore(&saved);
            assert_eq!(panel.bottom, if bottom == 72. { PANEL_GAP } else { bottom });
            assert_eq!((panel.left, panel.right, panel.top), (13., 307., 18.));
        }
        // A deliberate drag to a 72pt gap in the new layout must round-trip too.
        for bottom in [PANEL_GAP, 40., 72., 105.] {
            let panel = PanelBox {
                bottom,
                ..PanelBox::default()
            };
            assert_eq!(PanelBox::restore(&json!(panel)), panel);
        }
    }

    #[test]
    fn panel_box_fits_the_titlebar_floor_width_and_available_chat() {
        let default = PanelBox::default();
        assert_eq!(default.fit(1180.0, 800.0, 10.0, false), default);
        let loose = PanelBox {
            left: -50.0,
            right: 1000.0,
            top: -100.0,
            bottom: 600.0,
        };
        let box_ = loose.fit(1000.0, 800.0, 36.0, false);
        assert_eq!(
            box_,
            PanelBox {
                left: 10.0,
                right: 390.0,
                top: 36.0,
                bottom: 444.0
            }
        );
        assert_eq!(loose.fit(800.0, 800.0, 10.0, false).right, 390.0);
        let requested = PanelBox {
            left: 10.0,
            ..loose
        };
        assert_eq!(requested.fit(800.0, 800.0, 10.0, false).right, 420.0);
        assert_eq!(requested.fit(1000.0, 800.0, 10.0, true).right, 380.0);
    }

    #[test]
    fn every_corner_pulls_two_edges_and_both_sides_snap_to_owner_width() {
        let box_ = PanelBox {
            left: 20.0,
            right: 310.0,
            top: 25.0,
            bottom: 90.0,
        };
        for (name, expected) in [
            (
                "top-left",
                PanelBox {
                    left: 50.0,
                    top: 45.0,
                    ..box_
                },
            ),
            (
                "top-right",
                PanelBox {
                    right: 340.0,
                    top: 45.0,
                    ..box_
                },
            ),
            (
                "bottom-left",
                PanelBox {
                    left: 50.0,
                    bottom: 70.0,
                    ..box_
                },
            ),
            (
                "bottom-right",
                PanelBox {
                    right: 340.0,
                    bottom: 70.0,
                    ..box_
                },
            ),
        ] {
            let grip = GRIPS.iter().find(|grip| grip.0 == name).unwrap();
            assert_eq!(grip.pulled(box_, 30.0, 20.0), expected);
        }
        assert_eq!(GRIPS[1].pulled(box_, -10.0, 0.0).right, 296.0);
        assert_eq!(GRIPS[3].pulled(box_, 10.0, 0.0).left, 34.0);
        assert_eq!(PanelBox::restore(&json!(box_)), box_);
        assert_eq!(PanelBox::restore(&json!({"right":0})), PanelBox::default());
    }

    #[test]
    fn a_corner_reaches_no_further_into_the_panel_than_an_edge() {
        assert_eq!(Grip::axis(100.0, 300.0, -1, true), (96.0, 8.0));
        assert_eq!(Grip::axis(100.0, 300.0, 1, true), (296.0, 8.0));
        assert_eq!(Grip::axis(100.0, 300.0, -1, false), (96.0, 8.0));
        // The edge runs on from where the corner ends.
        assert_eq!(Grip::axis(100.0, 300.0, 0, false), (104.0, 192.0));
    }
}
