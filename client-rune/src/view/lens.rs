//! The glass a held tab lifts into, as iOS's tab bar and segmented controls do: pressed, the tab
//! grows a larger drop of clear glass that magnifies what is under it with a rainbow edge and
//! follows the pointer along a strip or down a navigation column.
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

use crate::model::State;
use rune::{Drag, El, Phase, Spring, SpringPair, Transition, el};

/// A tab magnifies from the middle. A wide page row keeps its leading icon
/// and text clear and concentrates the refraction at the rim.
pub(crate) const GLASS: u32 = 20;
pub(crate) const NAV_GLASS: u32 = 21;
const NAV_HEIGHT: f32 = 1.24;

/// The tab under the pointer, held.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Held {
    window: String,
    key: String,
    track: Track,
    /// The held tab or the currently hovered page, in window points.
    rect: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Track {
    /// The tab's middle plus pointer travel in window points.
    Row(f32),
    /// Follow visible pages, bridging the small gaps between rows.
    Column,
    /// Over a heading or outside the column. The press still owns the highlight.
    OffPage,
}

type Choose = Rc<dyn Fn(&mut State)>;

// Keep the last drawn rectangles in window points, the same units as drag travel.
// Renew actions on every build so a removed tab can never receive a drop.
#[derive(Default)]
struct Tabs {
    choices: HashMap<String, (String, Choose)>,
    rects: HashMap<String, [f32; 4]>,
    lifted: Vec<(String, [f32; 4])>,
    column: Option<String>,
}

thread_local! {
    // The workbench, cards and full widgets share State, but have separate coordinate spaces.
    static WINDOWS: RefCell<HashMap<String, Tabs>> = RefCell::default();
    static DRAWING: RefCell<String> = const { RefCell::new(String::new()) };
}

fn drawing<R>(f: impl FnOnce(&mut Tabs) -> R) -> R {
    DRAWING.with_borrow(|key| {
        WINDOWS.with_borrow_mut(|windows| {
            if let Some(tabs) = windows.get_mut(key) {
                f(tabs)
            } else {
                f(windows.entry(key.clone()).or_default())
            }
        })
    })
}

pub(crate) fn begin(s: &State, window: Option<&str>) {
    let window = window.unwrap_or("main");
    DRAWING.with_borrow_mut(|name| window.clone_into(name));
    WINDOWS.with_borrow_mut(|windows| {
        windows.retain(|k, _| {
            k == window
                || k == "main"
                || s.popouts.window(k).is_some()
                || s.island_dock.by_key(k).is_some()
        });
    });
    drawing(|tabs| {
        tabs.lifted.clear();
        tabs.column = None;
        if let Some(held) = &s.lens
            && held.window == window
        {
            match held.track {
                Track::Row(_) => tabs.lifted = tabs.row_of(&held.key, held.rect),
                Track::Column | Track::OffPage => {
                    tabs.column = Some(nav_scope(&held.key).to_owned())
                }
            }
        }
        tabs.rects.retain(|k, _| tabs.choices.contains_key(k));
        tabs.choices.clear();
    });
}

pub(super) fn clear_cache() {
    WINDOWS.with_borrow_mut(HashMap::clear);
    DRAWING.with_borrow_mut(String::clear);
}

/// The tab is in the row under the glass: the glass stands in for its chosen fill, as iOS's does.
pub(crate) fn lifted(key: &str) -> bool {
    drawing(|tabs| tabs.lifted.iter().any(|(k, _)| k == key))
}

pub(super) fn nav_scope(id: &str) -> &str {
    id.split_once('-').map_or(id, |(prefix, _)| prefix)
}

pub(super) fn column_lifted(scope: &str) -> bool {
    drawing(|tabs| tabs.column.as_deref() == Some(scope))
}

type Page = Arc<dyn Fn(&mut State, &mut rune::Tx) + Send + Sync>;

/// Bind a page in a vertical navigator. Only these rows accept a slide, never
/// the disclosure controls or account actions that share the same menu.
pub fn nav_choice(
    row: El,
    choose: impl Fn(&mut State, &mut rune::Tx) + Send + Sync + 'static,
) -> El {
    let Some(key) = row.key_ref().map(Rc::<str>::from) else {
        return row.on_press(choose);
    };
    let page: Page = Arc::new(choose);
    let mouse = key.clone();
    row.data(page.clone())
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            // Mouse releases are handled by the drag, including a return
            // to the starting page. Keep keyboard, accessibility and taps.
            if tx.press_activation().is_none() {
                page(s, tx);
            }
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if !d.touch() {
                drag_page(s, d, tx, &mouse);
            }
        })
        // A vertical swipe before the hold threshold scrolls the menu.
        .touch_drag_axis(true)
        .on_long_press_drag(move |s: &mut State, d: &mut Drag, tx| drag_page(s, d, tx, &key))
}

fn drag_page(s: &mut State, d: &mut Drag, tx: &mut rune::Tx, key: &Rc<str>) {
    // A deferred pick has its own Tx. Keep the originating window here.
    let window = tx.window_key().unwrap_or("main").to_owned();
    let up = d.phase == Phase::Up;
    if up {
        s.lens.take_if(|l| l.window == window && l.key == **key);
        if d.cancelled() {
            return;
        }
    }
    // Pick in the presented frame. A scrolled-out row can have the
    // same window coordinates as a fixed header or another pane.
    let held = key.clone();
    let [x, y] = d.window_point();
    tx.element_at_with(
        x,
        y,
        rune::Pick::new().interactive(true),
        move |s: &mut State, hit, tx| {
            let target = hit
                .as_ref()
                .filter(|h| h.key().map(nav_scope) == Some(nav_scope(&held)))
                .and_then(|h| Some((h.rect(), h.data::<Page>()?)));
            if up {
                if let Some((_, pick)) = target {
                    pick(s, tx);
                }
                return;
            }
            // Missing a row is not a release. Keep the last glass over a
            // narrow seam, and hide only the glass over a larger interruption.
            let active = s
                .lens
                .as_mut()
                .filter(|l| l.window == window && l.key == *held);
            let Some((rect, _)) = target else {
                if let Some(lens) = active
                    && lens.track == Track::Column
                {
                    let [left, top, w, h] = lens.rect;
                    let over_rim = (left..=left + w).contains(&x)
                        && (y - top - h * 0.5).abs() <= h * NAV_HEIGHT * 0.5;
                    if !over_rim {
                        lens.track = Track::OffPage;
                        tx.animated();
                        return;
                    }
                }
                tx.live_only();
                return;
            };
            if active.is_some_and(|l| l.track == Track::Column && l.rect == rect) {
                tx.live_only();
                return;
            }
            s.lens = Some(Held {
                window,
                key: held.to_string(),
                track: Track::Column,
                rect,
            });
            tx.animated();
        },
    );
}

/// `tab` lifts into the glass while held; `choose` is what pressing it does. A press that stays
/// on the tab is still its own press.
pub(crate) fn hold(tab: El, strip: &str, key: &str, choose: Choose) -> El {
    drawing(|tabs| {
        tabs.choices
            .insert(key.to_owned(), (strip.to_owned(), choose))
    });
    let (laid, held) = (key.to_owned(), key.to_owned());
    tab.on_drawn_layout_tx(move |_: &mut State, rect, tx| {
        WINDOWS.with_borrow_mut(|windows| {
            if let Some(tabs) = windows.get_mut(tx.window_key().unwrap_or("main")) {
                tabs.rects.insert(laid.clone(), rect);
            }
        });
        tx.live_only();
    })
    .on_drag(move |s: &mut State, d: &mut Drag, tx| {
        let window = tx.window_key().unwrap_or("main");
        match d.phase {
            Phase::Down => {
                let Some(rect) =
                    WINDOWS.with_borrow(|windows| windows.get(window)?.rects.get(&held).copied())
                else {
                    return;
                };
                s.lens = Some(Held {
                    window: window.to_owned(),
                    key: held.clone(),
                    track: Track::Row(rect[0] + rect[2] * 0.5),
                    rect,
                });
                tx.animated();
            }
            Phase::Move => {
                if let Some(lens) = &mut s.lens
                    && lens.window == window
                    && lens.key == held
                {
                    // Use Rune's direct drag updates so the lens never trails the drop target.
                    lens.track = Track::Row(lens.rect[0] + lens.rect[2] * 0.5 + d.dx);
                }
            }
            Phase::Up => {
                let Some(lens) = s
                    .lens
                    .take_if(|lens| lens.window == window && lens.key == held)
                else {
                    return;
                };
                if d.cancelled() {
                    return;
                }
                // Let go on the tab it was held on, its own press chooses it; off it (past the
                // row's end, say) there is no press, so the drop chooses even that tab.
                let on = (0.0..=d.w).contains(&d.x) && (0.0..=d.h).contains(&d.y);
                let x = lens.rect[0] + lens.rect[2] * 0.5 + d.dx;
                if let Some((key, choose)) =
                    WINDOWS.with_borrow(|windows| windows.get(window)?.landed(&held, lens.rect, x))
                    && (key != held || !on)
                {
                    choose(s);
                }
            }
        }
    })
}

impl Tabs {
    /// The tabs in the held one's row that stand beside it (2pt apart in a strip, none on the phone's
    /// bar), left to right.
    fn row_of(&self, key: &str, rect: [f32; 4]) -> Vec<(String, [f32; 4])> {
        let Some((strip, _)) = self.choices.get(key) else {
            return Vec::new();
        };
        let middle = |r: &[f32; 4]| r[1] + r[3] * 0.5;
        let mut same: Vec<(String, [f32; 4])> = self
            .choices
            .iter()
            .filter(|(_, (group, _))| group == strip)
            .filter_map(|(k, _)| self.rects.get(k).map(|r| (k.clone(), *r)))
            .filter(|(_, r)| (middle(r) - middle(&rect)).abs() < 2.0)
            .collect();
        same.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        let Some(at) = same.iter().position(|(k, _)| k == key) else {
            return vec![(key.to_owned(), rect)];
        };
        let near = |a: &[f32; 4], b: &[f32; 4]| b[0] - (a[0] + a[2]) <= 12.0;
        let (mut first, mut last) = (at, at);
        while first > 0 && near(&same[first - 1].1, &same[first].1) {
            first -= 1;
        }
        while last + 1 < same.len() && near(&same[last].1, &same[last + 1].1) {
            last += 1;
        }
        same.truncate(last + 1);
        same.drain(..first);
        same
    }

    /// A named tab can be twice as wide as its neighbouring glyph. Blend their widths
    /// between centres so the glass fits both and stays on the strip at either end.
    fn footprint(&self, held: &Held, pointer: f32) -> Option<(f32, f32)> {
        if self.lifted.is_empty() || !self.choices.contains_key(&held.key) {
            return None;
        }
        let center = |r: [f32; 4]| r[0] + r[2] * 0.5;
        let i = self.lifted.partition_point(|(_, r)| center(*r) < pointer);
        let left = self.lifted[i.saturating_sub(1)].1;
        let right = self.lifted[i.min(self.lifted.len() - 1)].1;
        let x = pointer.clamp(center(left), center(right));
        let t = (x - center(left)) / (center(right) - center(left)).max(1.);
        Some((x, left[2] + (right[2] - left[2]) * t))
    }

    /// The tab the glass was let go over: the one it is on, else the nearest.
    fn landed(&self, key: &str, rect: [f32; 4], x: f32) -> Option<(String, Choose)> {
        let off = |r: &[f32; 4]| (r[0] - x).max(x - r[0] - r[2]).max(0.0);
        let (key, _) = self
            .row_of(key, rect)
            .into_iter()
            .min_by(|a, b| off(&a.1).total_cmp(&off(&b.1)))?;
        let (_, choose) = self.choices.get(&key)?;
        Some((key, choose.clone()))
    }
}

/// The glass over the held tab, for the canvas at `origin` drawn at `zoom`. It goes last, so it
/// bends the tabs under it.
pub(crate) fn glass(s: &State, k: &rune_kit::Kit, origin: [f32; 2], zoom: f32) -> Option<El> {
    let held = s.lens.as_ref()?;
    let [x, y, w, h] = held.rect;
    let (middle, width, height, scale) = match held.track {
        Track::Row(pointer) => {
            let (middle, width) = drawing(|tabs| tabs.footprint(held, pointer))?;
            (middle, width + h * 0.4, h * 1.3, 1.0 / 1.3)
        }
        Track::Column => {
            if !column_lifted(nav_scope(&held.key)) {
                return None;
            }
            // Leave room for the rim inside the column's 8pt padding.
            (x + w * 0.5, w + h * 0.25, h * NAV_HEIGHT, 0.94)
        }
        Track::OffPage => return None,
    };
    let left = middle - width * 0.5;
    let top = y + h * 0.5 - height * 0.5;
    let column = held.track == Track::Column;
    let glass = el()
        .key("tab-lens")
        .absolute((left - origin[0]) / zoom, (top - origin[1]) / zoom)
        .size(width / zoom, height / zoom)
        .radius(if column {
            crate::theme::radius::LG
        } else if crate::theme::is_solid(k) {
            crate::theme::radius::MD
        } else {
            crate::theme::radius::PILL
        });
    let glass = if crate::theme::uses_glass(s) {
        let id = if column { NAV_GLASS } else { GLASS };
        crate::liquid::slot(glass, id, crate::liquid::Weight::Pill, 0.0)
    } else {
        crate::theme::raised_on(
            k,
            glass.border(
                0.7,
                crate::theme::accent_line(k, k.c.text_accent.alpha(0.28)),
            ),
            crate::theme::face_fill(k).alpha(0.15),
        )
    };
    // Rune's scale preset also fades. A fading layer samples the page behind
    // the sheet instead of the labels, so lift at full opacity from the start.
    let spring = Spring::from_motion(0.28, 0.25);
    let mut lift = Transition::scale(scale)
        .allow_small_scale()
        .fade_last(0.01)
        // The chosen face returns on release. A shrinking exit lens would
        // refract the new face and its label a second time.
        .springs(SpringPair::new(spring, Spring::NONE));
    lift.insertion.opacity = 1.0;
    let travel = if column {
        Spring::from_motion(0.16, 0.08)
    } else {
        spring
    };
    Some(glass.inert().motion(travel).transition(lift).a11y_hidden())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_opens_once_by_keyboard_tap_click_hold_or_drag_back() {
        use rune::{Env, Key, KeyEvent, Runtime, TouchPhase};
        let mut rt = Runtime::new(
            State::default(),
            |_, _| {
                let row = el()
                    .key("pages-one")
                    .label("First page")
                    .role("button")
                    .focusable(true)
                    .size(120., 32.);
                nav_choice(row, |s, _| s.theme_mode.push('!'))
            },
            (160., 90.),
            Env::new(false, 1.),
        );
        rt.set_full_keyboard_access(true);
        rt.window_focus(true);
        rt.frame(0.);
        let count = |rt: &Runtime<State>| rt.state.theme_mode.matches('!').count();
        for key in [Key::Tab, Key::Text(" ".into())] {
            rt.key(KeyEvent {
                key,
                mods: Default::default(),
            });
            rt.frame(0.);
        }
        assert_eq!(count(&rt), 1);
        rt.touch(1, TouchPhase::Started, 20., 16., 0.);
        rt.touch(1, TouchPhase::Ended, 20., 16., 0.08);
        rt.frame(0.);
        assert_eq!(count(&rt), 2);
        rt.pointer_down(20., 16.);
        rt.pointer_up(20., 16.);
        rt.frame(0.);
        assert_eq!(count(&rt), 3);
        rt.pointer_down(20., 16.);
        rt.frame(0.);
        rt.frame(0.55);
        assert_eq!(count(&rt), 3);
        assert!(rt.state.lens.is_some());
        rt.pointer_up(20., 16.);
        rt.frame(0.);
        assert_eq!(count(&rt), 4);
        rt.pointer_down(20., 16.);
        rt.pointer_move(20., 60.);
        rt.pointer_move(20., 16.);
        rt.pointer_up(20., 16.);
        rt.frame(0.);
        assert_eq!(count(&rt), 5);
        assert!(rt.state.lens.is_none());
    }

    fn tab(key: &str, rect: [f32; 4], chosen: &'static str) {
        let choose: Choose = Rc::new(move |s: &mut State| s.theme_mode = chosen.into());
        drawing(|tabs| {
            tabs.choices.insert(key.into(), ("strip".into(), choose));
            tabs.rects.insert(key.into(), rect);
        });
    }

    #[test]
    fn a_drop_chooses_the_tab_it_lands_on_within_its_own_row() {
        begin(&State::default(), None);
        tab("a", [0.0, 0.0, 50.0, 26.0], "a");
        tab("b", [52.0, 0.0, 60.0, 26.0], "b");
        tab("c", [114.0, 0.0, 40.0, 26.0], "c");
        // The same height but far off, and another row: not this strip's.
        tab("far", [400.0, 0.0, 40.0, 26.0], "far");
        tab("below", [52.0, 40.0, 60.0, 26.0], "below");
        let row: Vec<String> = drawing(|tabs| tabs.row_of("a", [0.0, 0.0, 50.0, 26.0]))
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(row, ["a", "b", "c"]);
        let mut s = State::default();
        let landed = |x| drawing(|tabs| tabs.landed("a", [0.0, 0.0, 50.0, 26.0], x));
        let (key, choose) = landed(80.0).unwrap();
        assert_eq!(key, "b");
        choose(&mut s);
        assert_eq!(s.theme_mode, "b");
        // Past the row's end it is the last tab, never the one far off.
        assert_eq!(landed(300.0).unwrap().0, "c");
        // A tab the last view didn't draw is never chosen.
        begin(&s, None);
        assert!(landed(80.0).is_none());
        // A second frame without those tabs also prunes their rects.
        begin(&s, None);
        drawing(|tabs| assert!(tabs.rects.is_empty()));
    }
}
