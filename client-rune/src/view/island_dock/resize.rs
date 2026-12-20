//! Desktop panel pulls, following the stable workbench's edge and corner rules.
use super::*;
use rune::{Cursor, Key};
use serde::{Deserialize, Serialize};

pub(crate) const OWNER_WIDTH: f32 = 276.0;
pub(super) const MIN_WIDTH: f32 = 230.0;
pub(super) const MAX_WIDTH: f32 = 440.0;
pub(super) const CHAT_WIDTH: f32 = 360.0;
const MIN_PANEL_HEIGHT: f32 = 320.0;
const SNAP: f32 = 6.0;
const HALF_GRIP: f32 = 4.0;
/// The panel's own corner, where a drag resizes both ways: 4 in and 4 out like an edge, so it
/// stays off the keys in the panel's corner (Space's path sits right there).
const CORNER: f32 = HALF_GRIP;

/// Left, top and bottom are offsets from the window. Right is the panel's far edge.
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
            .filter(|box_| {
                [box_.left, box_.right, box_.top, box_.bottom]
                    .into_iter()
                    .all(f32::is_finite)
            })
            .map(|mut panel| {
                // The old row reserved 72pt. Keep any extra room chosen by the user.
                if value.get("bottom").is_some() && panel.bottom == 72. {
                    panel.bottom = PANEL_GAP;
                }
                panel
            })
            .unwrap_or_default()
    }

    pub(super) fn fit(self, width: f32, height: f32, min_top: f32, reserve_second: bool) -> Self {
        let extra = if reserve_second {
            MIN_WIDTH + PANEL_GAP
        } else {
            0.0
        };
        // The Rune row contributes its own outer and between-column gaps.
        let right_limit = width - CHAT_WIDTH - 2.0 * PANEL_GAP - extra;
        let right = self.right.clamp(
            PANEL_GAP + MIN_WIDTH,
            right_limit
                .min(self.left + MAX_WIDTH)
                .max(PANEL_GAP + MIN_WIDTH),
        );
        let top = self.top.clamp(
            min_top,
            (height - PANEL_FLOOR - MIN_PANEL_HEIGHT).max(min_top),
        );
        Self {
            right,
            top,
            left: self
                .left
                .clamp(PANEL_GAP.max(right - MAX_WIDTH), right - MIN_WIDTH),
            bottom: self.bottom.clamp(
                PANEL_FLOOR,
                (height - top - MIN_PANEL_HEIGHT).max(PANEL_FLOOR),
            ),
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
        if let Some(panel) = self.panel {
            dock.panel = panel;
        }
        if let Some(second) = self.second {
            dock.layout.second = Some(second);
        }
        dock.layout.heights.extend(self.heights);
    }
}

pub(super) struct Pull {
    start: Target,
    pub preview: Change,
}

#[derive(Clone)]
enum Target {
    Frame {
        start: PanelBox,
        keep_second: bool,
    },
    Cell {
        id: String,
        lane: usize,
        primary: PanelBox,
        width: f32,
        height: f32,
        next: Option<(String, f32)>,
        /// Every pane in the lane at its drawn height: a drag saves them all, so the panes
        /// it doesn't touch stay put whatever heights were saved at another window size.
        column: Vec<(String, f32)>,
        peer_edges: Vec<f32>,
        keep_second: bool,
    },
}

impl Target {
    fn change(&self, grip: Grip, space: Space, dx: f32, dy: f32) -> Change {
        let mut change = Change::default();
        match self {
            Self::Frame { start, keep_second } => {
                let panel = space.fit(grip.pulled(*start, dx, dy), *keep_second);
                change.panel = (panel != *start).then_some(panel);
            }
            Self::Cell {
                id,
                lane,
                primary,
                width,
                height,
                next,
                column,
                peer_edges,
                keep_second,
            } => {
                if grip.x != 0 && dx.abs() >= 1.0 {
                    if *lane == 0 {
                        let edge = Grip { y: 0, ..grip };
                        let panel = space.fit(edge.pulled(*primary, dx, 0.0), *keep_second);
                        change.panel = (panel != *primary).then_some(panel);
                    } else {
                        let proposed = width + dx;
                        let aligned = if (proposed - primary.width()).abs() <= SNAP {
                            primary.width()
                        } else {
                            proposed
                        };
                        change.second = Some(space.fit_second(aligned.round()));
                    }
                }
                // Only the line between two panes moves: a column always reaches the floor.
                if grip.y != 0
                    && dy.abs() >= 1.0
                    && let Some((other, below)) = next
                {
                    let pair = height + below;
                    let requested = height + dy;
                    let wanted = peer_edges
                        .iter()
                        .copied()
                        .find(|edge| (*edge - requested).abs() <= SNAP)
                        .unwrap_or(requested)
                        .clamp(MIN_HEIGHT, (pair - MIN_HEIGHT).max(MIN_HEIGHT))
                        .round();
                    change.heights = column
                        .iter()
                        .map(|(pane, drawn)| {
                            let height = if pane == id {
                                wanted
                            } else if pane == other {
                                (pair - wanted).max(MIN_HEIGHT)
                            } else {
                                *drawn
                            };
                            (pane.clone(), height.round())
                        })
                        .collect();
                }
            }
        }
        change
    }
}

#[derive(Clone, Copy)]
struct Grip {
    name: &'static str,
    x: i8,
    y: i8,
}

const GRIPS: [Grip; 8] = [
    Grip {
        name: "top",
        x: 0,
        y: -1,
    },
    Grip {
        name: "right",
        x: 1,
        y: 0,
    },
    Grip {
        name: "bottom",
        x: 0,
        y: 1,
    },
    Grip {
        name: "left",
        x: -1,
        y: 0,
    },
    Grip {
        name: "top-left",
        x: -1,
        y: -1,
    },
    Grip {
        name: "top-right",
        x: 1,
        y: -1,
    },
    Grip {
        name: "bottom-left",
        x: -1,
        y: 1,
    },
    Grip {
        name: "bottom-right",
        x: 1,
        y: 1,
    },
];

impl Grip {
    fn pulled(self, mut box_: PanelBox, dx: f32, dy: f32) -> PanelBox {
        match self.x {
            -1 => box_.left += dx,
            1 => box_.right += dx,
            _ => {}
        }
        match self.y {
            -1 => box_.top += dy,
            1 => box_.bottom -= dy,
            _ => {}
        }
        if (box_.width() - OWNER_WIDTH).abs() <= SNAP {
            if self.x == -1 {
                box_.left = box_.right - OWNER_WIDTH;
            } else if self.x == 1 {
                box_.right = box_.left + OWNER_WIDTH;
            }
        }
        box_
    }

    fn corner(self) -> bool {
        self.x != 0 && self.y != 0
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

    #[allow(clippy::too_many_arguments)]
    fn draw(
        self,
        k: &Kit,
        space: Space,
        box_: PanelBox,
        target: Target,
        key: String,
        label: &str,
        zoom: f32,
    ) -> El {
        let corner = self.corner();
        let (x, width) = Self::axis(box_.left, box_.right, self.x, corner);
        let (y, height) = Self::axis(box_.top, space.height - box_.bottom, self.y, corner);
        let initial = target.clone();
        let mut handle = el()
            .key(key)
            .absolute(x, y)
            .size(width, height)
            .cursor(if corner {
                Cursor::Move
            } else if self.x != 0 {
                Cursor::ResizeColumn
            } else {
                Cursor::ResizeRow
            })
            .local_only(true)
            .on_drag(move |s: &mut State, drag, tx| {
                let dock = &mut s.island_dock;
                let (dx, dy) = (drag.dx / zoom, drag.dy / zoom);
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
        if !corner {
            // ResizeHandle: the 4 × 40 bar centred on the edge, lit under the pointer or focus.
            let edge_value = match (self.x, self.y) {
                (-1, _) => box_.left,
                (1, _) => box_.right,
                (_, -1) => box_.top,
                _ => box_.bottom,
            };
            let across = if self.x != 0 {
                space.width
            } else {
                space.height
            };
            let bar = crate::view::parts::resize_bar(k, self.x != 0, false);
            let (bar_w, bar_h) = if self.x != 0 {
                (4.0, 40.0)
            } else {
                (40.0, 4.0)
            };
            handle = handle
                .hover_group()
                .range_value(
                    f64::from(edge_value),
                    0.0,
                    f64::from(across.max(edge_value)),
                )
                .child(bar.absolute(
                    ((width - bar_w) / 2.0).max(0.0),
                    ((height - bar_h) / 2.0).max(0.0),
                ));
            let edge = tr(match (self.x, self.y) {
                (-1, _) => "左",
                (1, _) => "右",
                (_, -1) => "上",
                _ => "下",
            });
            let label = genmubot_client_core::i18n::t("调整{0}{1}边", &[label, &edge]);
            handle = handle
                .role("separator")
                .label(label)
                .focusable(true)
                .focus_halo(k, crate::theme::radius::XS)
                .on_key(move |s: &mut State, event, tx| {
                    let step = if event.mods.shift { 40.0 } else { 10.0 };
                    let (dx, dy) = match event.key {
                        Key::Left if self.x != 0 => (-step, 0.0),
                        Key::Right if self.x != 0 => (step, 0.0),
                        Key::Up if self.y != 0 => (0.0, -step),
                        Key::Down if self.y != 0 => (0.0, step),
                        _ => return false,
                    };
                    target.change(self, space, dx, dy).apply(&mut s.island_dock);
                    tx.instant();
                    true
                });
        } else {
            // A corner pulls its two edges at once, with the pointer only. The edges have the
            // names and take the arrow keys, so assistive technology skips the nameless corner.
            handle = handle.a11y_hidden();
        }
        handle
    }
}

pub(super) fn grips(
    s: &State,
    k: &Kit,
    space: Space,
    box_: PanelBox,
    lanes: &[Vec<Pane<'_>>],
) -> Vec<El> {
    let zoom = crate::theme::zoom(s);
    let joined = lanes.iter().map(Vec::len).sum::<usize>() > 1;
    let keep_second = lanes.len() > 1;
    let frame = Target::Frame {
        start: space.panel,
        keep_second,
    };
    let mut handles: Vec<_> = GRIPS
        .into_iter()
        .filter(|grip| !joined || grip.x <= 0 && grip.y <= 0)
        .map(|grip| {
            grip.draw(
                k,
                space,
                box_,
                frame.clone(),
                format!("dock-resize-{}", grip.name),
                &tr("侧边栏"),
                zoom,
            )
        })
        .collect();
    if !joined {
        return handles;
    }
    let bookmarks = items(s);
    for (lane, panes) in lanes.iter().enumerate() {
        for (at, pane) in panes.iter().enumerate() {
            let target = Target::Cell {
                id: pane.id.to_owned(),
                lane,
                primary: space.panel,
                width: pane.box_.width(),
                height: pane.height(space),
                next: panes
                    .get(at + 1)
                    .map(|next| (next.id.to_owned(), next.height(space))),
                peer_edges: lanes
                    .get(1 - lane)
                    .into_iter()
                    .flatten()
                    .map(|other| space.height - other.box_.bottom - pane.box_.top)
                    .collect(),
                column: panes
                    .iter()
                    .map(|pane| (pane.id.to_owned(), pane.height(space)))
                    .collect(),
                keep_second,
            };
            let name = bookmarks
                .iter()
                .find(|item| item.id == pane.id)
                .map(|item| item.name.clone())
                .unwrap_or_else(|| tr("挂件"));
            let last = at + 1 == panes.len();
            for grip in [GRIPS[1], GRIPS[2], GRIPS[7]] {
                if last && grip.y != 0 {
                    continue;
                }
                handles.push(grip.draw(
                    k,
                    space,
                    pane.box_,
                    target.clone(),
                    format!("dock-cell-{}-{}", pane.id, grip.name),
                    &name,
                    zoom,
                ));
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
        let target = Target::Cell {
            id: "a".into(),
            lane: 1,
            primary: PanelBox::default(),
            width: 320.0,
            height: 300.0,
            next: Some(("b".into(), 300.0)),
            column,
            peer_edges: vec![330.0],
            keep_second: true,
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
            let grip = GRIPS.iter().find(|grip| grip.name == name).unwrap();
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
