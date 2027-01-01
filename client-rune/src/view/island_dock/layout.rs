//! The dock's opening, capacity and independent minimization rules.
use super::resize::{CHAT_WIDTH, MAX_WIDTH, MIN_WIDTH, PanelBox};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(crate) const BOT: &str = "bots";
pub(crate) const PANEL_GAP: f32 = 10.0;
pub(crate) const PANEL_FLOOR: f32 = PANEL_GAP;
pub(crate) const TAB_FLOOR: f32 = 72.0;
pub(super) const MIN_HEIGHT: f32 = 120.0;

#[derive(Clone, Copy)]
pub(super) struct Space {
    pub width: f32,
    pub height: f32,
    min_top: f32,
    pub panel: PanelBox,
    pub primary: f32,
    pub secondary: f32,
    pub beside: usize,
    pub narrow: bool,
    pub rail: f32,
    rows: usize,
}

impl Space {
    pub fn new(w: f32, h: f32, top: f32, narrow: bool) -> Self {
        Self::measured(w, h, top, narrow, PanelBox::default(), None)
    }

    pub fn measured(
        width: f32,
        height: f32,
        min_top: f32,
        narrow: bool,
        preferred: PanelBox,
        second: Option<f32>,
    ) -> Self {
        let panel = preferred.fit(width, height, min_top, false);
        let primary = panel.width();
        let room = width - CHAT_WIDTH - panel.right - 3.0 * PANEL_GAP;
        let avail_h = (height - panel.top - if narrow { TAB_FLOOR } else { PANEL_FLOOR }
            + PANEL_GAP)
            .max(0.0);
        let beside = if !narrow && room >= MIN_WIDTH {
            (avail_h / (2.0 * MIN_HEIGHT + PANEL_GAP)).floor().max(1.0) as usize
        } else {
            0
        };
        Self {
            width,
            height,
            min_top,
            panel,
            primary,
            secondary: second
                .unwrap_or(primary)
                .min(room)
                .clamp(MIN_WIDTH, MAX_WIDTH),
            beside,
            narrow,
            rail: if narrow { super::STEP } else { super::RAIL },
            rows: (avail_h / (MIN_HEIGHT + PANEL_GAP)).floor().max(1.0) as usize,
        }
    }

    pub fn fit(self, preferred: PanelBox, reserve_second: bool) -> PanelBox {
        preferred.fit(self.width, self.height, self.min_top, reserve_second)
    }

    pub fn fit_second(self, width: f32) -> f32 {
        width
            .min(self.width - CHAT_WIDTH - self.panel.right - 3.0 * PANEL_GAP)
            .clamp(MIN_WIDTH, MAX_WIDTH)
    }
}

impl Default for Space {
    fn default() -> Self {
        Self::new(1180.0, 800.0, 10.0, false)
    }
}

pub(crate) struct Layout {
    pub(crate) columns: Vec<Vec<String>>,
    pub(crate) second: Option<f32>,
    pub(crate) heights: HashMap<String, f32>,
    page: Option<String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            columns: vec![vec![BOT.into()]],
            second: None,
            heights: HashMap::new(),
            page: None,
        }
    }
}

impl Layout {
    pub fn restore(value: &Value) -> Self {
        let Ok(columns) = serde_json::from_value::<Vec<Vec<String>>>(value.clone()) else {
            return Self::default();
        };
        let mut seen = HashSet::new();
        let ok = columns.len() <= 2
            && columns.iter().all(|c| !c.is_empty())
            && columns.iter().flatten().all(|id| {
                !id.is_empty()
                    && id.len() <= 200
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    && seen.insert(id)
            })
            && seen.len() <= 25;
        if ok {
            Self {
                columns,
                ..Self::default()
            }
        } else {
            Self::default()
        }
    }

    pub(crate) fn restore_sizes(&mut self, width: &Value, heights: &Value) {
        self.second = width
            .as_f64()
            .map(|w| w as f32)
            .filter(|w| (MIN_WIDTH..=MAX_WIDTH).contains(w));
        self.heights = self
            .columns
            .iter()
            .flatten()
            .filter_map(|id| {
                let h = heights[id].as_f64()? as f32;
                (h.is_finite() && h >= MIN_HEIGHT).then(|| (id.clone(), h))
            })
            .collect();
    }

    pub(super) fn shown(
        &self,
        space: Space,
        available: impl Fn(&str) -> bool,
        priority: impl Fn(&str) -> u32,
    ) -> Vec<Vec<&str>> {
        let mut open = self
            .columns
            .iter()
            .flatten()
            .map(String::as_str)
            .filter(|id| available(id));
        if space.narrow {
            return self
                .page
                .as_deref()
                .filter(|id| *id == BOT || available(id))
                .or_else(|| open.rfind(|id| priority(id) > 0))
                .filter(|id| available(id))
                .map(|id| vec![vec![id]])
                .unwrap_or_default();
        }
        if space.beside == 0 {
            return open
                .max_by_key(|id| priority(id))
                .map(|id| vec![vec![id]])
                .unwrap_or_default();
        }
        self.columns
            .iter()
            .filter_map(|col| {
                let mut ids: Vec<_> = col
                    .iter()
                    .map(String::as_str)
                    .filter(|id| available(id))
                    .collect();
                while ids.len() > space.rows {
                    let (at, _) = ids.iter().enumerate().min_by_key(|(_, id)| priority(id))?;
                    ids.remove(at);
                }
                (!ids.is_empty()).then_some(ids)
            })
            .collect()
    }

    pub(super) fn show(&mut self, id: &str, space: Space) {
        self.page = Some(id.into());
        if space.narrow || self.columns.iter().flatten().any(|o| o == id) {
            return;
        }
        let fits = space.beside.max(1);
        if self.columns.is_empty() {
            self.heights.clear();
            self.columns = vec![vec![id.into()]];
        } else if id == BOT {
            let mut beside = self.columns.concat();
            let extra = beside.len().saturating_sub(fits);
            if self.columns.len() > 1 || extra > 0 {
                self.heights.clear();
            }
            beside.drain(..extra);
            self.columns = vec![vec![id.into()], beside];
        } else {
            if self.columns.len() == 1 {
                self.columns.push(Vec::new());
            }
            let second = &mut self.columns[1];
            for old in second.iter() {
                self.heights.remove(old);
            }
            second.push(id.into());
            let extra = second.len().saturating_sub(fits);
            second.drain(..extra);
        }
    }

    pub(super) fn remove(&mut self, id: &str) {
        self.page.take_if(|p| *p == id);
        self.retain(|o| o != id);
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        for col in &mut self.columns {
            col.retain(|id| keep(id));
        }
        self.columns.retain(|col| !col.is_empty());
        self.heights
            .retain(|id, _| self.columns.iter().flatten().any(|o| o == id));
    }

    pub(super) fn place(&mut self, from: &str, to: &str, side: Placement, space: Space) -> bool {
        if from == to || space.narrow {
            return false;
        }
        let mut cols: Vec<Vec<String>> = self
            .columns
            .iter()
            .map(|c| {
                c.iter()
                    .filter(|id| id.as_str() != from)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .filter(|c| !c.is_empty())
            .collect();
        let Some(lane) = cols.iter().position(|c| c.iter().any(|id| id == to)) else {
            return false;
        };
        match side {
            Placement::Left | Placement::Right if cols.len() == 1 && space.beside > 0 => {
                cols.insert(usize::from(side == Placement::Right), vec![from.into()]);
            }
            Placement::Top | Placement::Bottom if cols[lane].len() < space.rows => {
                let at = cols[lane].iter().position(|id| id == to).unwrap();
                cols[lane].insert(at + usize::from(side == Placement::Bottom), from.into());
            }
            _ => return false,
        }
        if cols == self.columns {
            return false;
        }
        self.heights.retain(|id, _| {
            id != from
                && cols.iter().any(|c| {
                    c.contains(id)
                        && self
                            .columns
                            .iter()
                            .any(|o| o.len() == c.len() && o.iter().all(|x| c.contains(x)))
                })
        });
        if side == Placement::Bottom
            && self.columns.iter().flatten().count() == 1
            && space.panel.bottom > PANEL_FLOOR
        {
            self.heights.insert(
                to.into(),
                (space.height - space.panel.top - space.panel.bottom).max(MIN_HEIGHT),
            );
        }
        self.columns = cols;
        self.page = Some(from.into());
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Placement {
    Top,
    Bottom,
    Left,
    Right,
}

pub(super) fn row_heights(
    ids: &[&str],
    room: f32,
    preferred: impl Fn(&str) -> Option<f32>,
) -> Vec<f32> {
    let n = ids.len();
    let avail = (room - n.saturating_sub(1) as f32 * PANEL_GAP - n as f32 * MIN_HEIGHT).max(0.0);
    let extra: Vec<_> = ids
        .iter()
        .map(|id| preferred(id).map(|h| (h - MIN_HEIGHT).max(0.0)))
        .collect();
    let fixed: f32 = extra.iter().flatten().sum();
    let extra = if fixed > 0.0 { extra } else { vec![None; n] };
    let auto = extra.iter().filter(|s| s.is_none()).count();
    let share = (avail - fixed).max(0.0) / auto.max(1) as f32;
    let scale = if fixed > avail || (auto == 0 && fixed > 0.0) {
        avail / fixed
    } else {
        1.0
    };
    extra
        .into_iter()
        .map(|h| MIN_HEIGHT + h.map_or(share, |h| h * scale))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn opening_keeps_first_and_evicts_oldest_only_from_the_second_column() {
        let space = Space::new(1180.0, 650.0, 10.0, false);
        assert_eq!(space.beside, 2);
        let mut layout = Layout::default();
        layout.show("one", space);
        layout.show("two", space);
        layout.show("three", space);
        assert_eq!(layout.columns, vec![vec![BOT], vec!["two", "three"]]);
        layout.remove("two");
        assert_eq!(layout.columns, vec![vec![BOT], vec!["three"]]);
        layout.remove(BOT);
        assert_eq!(layout.columns, vec![vec!["three"]]);
    }

    #[test]
    fn the_bot_list_returns_to_the_left_with_the_open_panes_beside_it() {
        let space = Space::new(1180.0, 650.0, 10.0, false);
        assert_eq!(space.beside, 2);
        let mut layout = Layout::default();
        layout.show("one", space);
        layout.show("two", space);
        let sizes = HashMap::from([("one".into(), 180.0), ("two".into(), 240.0)]);
        layout.heights = sizes.clone();
        let open = layout.columns.clone();
        layout.remove(BOT);
        layout.show(BOT, space);
        assert_eq!(layout.columns, open);
        assert_eq!(layout.heights, sizes);
        // A widget opened meanwhile started a second column: the two now share one.
        layout.remove(BOT);
        layout.show("three", space);
        assert_eq!(layout.columns, vec![vec!["one", "two"], vec!["three"]]);
        layout.show(BOT, space);
        assert_eq!(layout.columns, vec![vec![BOT], vec!["two", "three"]]);
        assert!(layout.heights.is_empty());
    }

    #[test]
    fn a_resize_projects_without_forgetting_the_open_bundle() {
        let mut layout = Layout::default();
        let desktop = Space::default();
        let compact = Space::new(600.0, 760.0, 10.0, true);
        layout.show("one", desktop);
        layout.show("two", desktop);
        let open = layout.columns.clone();
        assert_eq!(layout.shown(compact, |_| true, |_| 0), vec![vec!["two"]]);
        assert_eq!(layout.shown(desktop, |_| true, |_| 0).len(), 2);
        layout.show("one", compact);
        assert_eq!(layout.shown(compact, |_| true, |_| 0), vec![vec!["one"]]);
        layout.show("three", compact);
        assert_eq!(layout.shown(compact, |_| true, |_| 0), vec![vec!["three"]]);
        assert_eq!(layout.columns, open);
        // A page whose pane is gone falls back to one that was opened here, if any is left.
        let left = |id: &str| id != "three";
        assert_eq!(layout.shown(compact, left, |_| 1), vec![vec!["two"]]);
        assert!(layout.shown(compact, left, |_| 0).is_empty());
        // Nor does one stay the page that was put away while the window was wide.
        layout.show("two", desktop);
        layout.remove("two");
        assert_eq!(layout.shown(compact, |_| true, |_| 1), vec![vec!["one"]]);
    }

    #[test]
    fn persisted_columns_require_current_shape_and_unique_ids() {
        assert_eq!(Layout::restore(&json!([["one"], ["two"]])).columns.len(), 2);
        assert_eq!(
            Layout::restore(&json!([["one"], ["one"]])).columns,
            Layout::default().columns
        );
        assert!(Layout::restore(&json!([])).columns.is_empty());
    }

    #[test]
    fn placed_cells_keep_order_and_only_unchanged_columns_keep_their_sizes() {
        let space = Space::default();
        let mut layout = Layout::default();
        assert!(layout.place("one", BOT, Placement::Top, space));
        assert!(layout.place("two", BOT, Placement::Right, space));
        assert_eq!(layout.columns, vec![vec!["one", BOT], vec!["two"]]);
        // The pane dropped last is the one a narrow window keeps.
        let compact = Space::new(600.0, 760.0, 10.0, true);
        assert_eq!(layout.shown(compact, |_| true, |_| 0), vec![vec!["two"]]);
        layout.restore_sizes(&json!(334.0), &json!({"one":180,"two":240,"stale":400}));
        assert_eq!(layout.second, Some(334.0));
        assert!(!layout.heights.contains_key("stale"));
        assert!(layout.place("one", BOT, Placement::Bottom, space));
        assert_eq!(layout.columns, vec![vec![BOT, "one"], vec!["two"]]);
        assert_eq!(layout.heights, HashMap::from([("two".into(), 240.0)]));
        assert!(layout.place("two", "one", Placement::Left, space));
        assert_eq!(layout.columns, vec![vec!["two"], vec![BOT, "one"]]);
        assert!(layout.heights.is_empty());
        assert!(!layout.place("two", "gone", Placement::Top, space));
    }

    #[test]
    fn fixed_and_unsized_cells_share_room_without_crossing_the_minimum() {
        let ids = ["one", "two"];
        assert_eq!(row_heights(&ids, 610.0, |_| None), [300.0, 300.0]);
        assert_eq!(
            row_heights(&ids, 610.0, |id| (id == "one").then_some(220.0)),
            [220.0, 380.0]
        );
        let short = row_heights(&ids, 250.0, |_| Some(400.0));
        assert_eq!(short, [120.0, 120.0]);
        // Sized cells alone fill their column, as the window grows.
        assert_eq!(row_heights(&ids, 610.0, |_| Some(150.0)), [300.0, 300.0]);
        assert_eq!(
            row_heights(&ids, 850.0, |id| Some(if id == "one" {
                320.0
            } else {
                220.0
            })),
            [520.0, 320.0]
        );
        assert_eq!(row_heights(&["one"], 900.0, |_| Some(400.0)), [900.0]);
        // A drag that couldn't move left every size at the minimum: they still grow.
        assert_eq!(
            row_heights(&["a", "b", "c"], 920.0, |_| Some(MIN_HEIGHT)),
            [300.0, 300.0, 300.0]
        );
    }
}
