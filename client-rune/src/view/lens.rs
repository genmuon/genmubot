//! The glass a held tab lifts into, as iOS's tab bar and segmented controls do: pressed, the tab
//! grows a larger drop of clear glass that magnifies what is under it with a rainbow edge and
//! follows the pointer along its row; let go over another tab, that one is chosen.
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use crate::model::State;
use rune::{Drag, El, Phase, Spring, Transition, el};

/// The glass's surface id: `liquid` draws it clear, magnifying and splitting colour. One pointer
/// holds one tab, so one id does.
pub(crate) const GLASS: u32 = 20;

/// The tab under the pointer, held.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Held {
    key: String,
    /// Where the glass's middle follows, in window points: the tab's middle plus the pointer's travel.
    x: f32,
    /// The held tab, in window points.
    rect: [f32; 4],
}

type Choose = Rc<dyn Fn(&mut State)>;

thread_local! {
    // Known limit: what the last view drew, kept beside the state. Rune can't press another element,
    // so a drop over a tab calls the choose its view gave; a press-by-key in Rune would replace it.
    static TABS: RefCell<HashMap<String, Choose>> = RefCell::default();
    static RECTS: RefCell<HashMap<String, [f32; 4]>> = RefCell::default();
    /// The row under the glass this view, as `begin` found it.
    static LIFTED: RefCell<Vec<String>> = RefCell::default();
}

/// Before a view: the tabs it draws register again, so a tab gone from the screen is never chosen.
pub(crate) fn begin(s: &State) {
    let lifted = s
        .lens
        .as_ref()
        .filter(|_| crate::theme::uses_glass(s))
        .map(|held| {
            row_of(&held.key, held.rect)
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        })
        .unwrap_or_default();
    LIFTED.with(|row| *row.borrow_mut() = lifted);
    TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        RECTS.with(|rects| rects.borrow_mut().retain(|k, _| tabs.contains_key(k)));
        tabs.clear();
    });
}

pub(super) fn clear_cache() {
    LIFTED.with(|row| row.borrow_mut().clear());
    TABS.with(|tabs| tabs.borrow_mut().clear());
    RECTS.with(|rects| rects.borrow_mut().clear());
}

/// The tab is in the row under the glass: the glass stands in for its chosen fill, as iOS's does.
pub(crate) fn lifted(key: &str) -> bool {
    LIFTED.with(|row| row.borrow().iter().any(|k| k == key))
}

/// `tab` lifts into the glass while held; `choose` is what pressing it does. A press that stays
/// on the tab is still its own press.
pub(crate) fn hold(tab: El, key: &str, choose: Choose) -> El {
    TABS.with(|tabs| tabs.borrow_mut().insert(key.to_owned(), choose));
    let (laid, held) = (key.to_owned(), key.to_owned());
    tab.on_layout_tx(move |_: &mut State, rect, tx| {
        RECTS.with(|rects| rects.borrow_mut().insert(laid.clone(), rect));
        tx.live_only();
    })
    .on_drag(move |s: &mut State, d: &mut Drag, tx| {
        let Some(rect) = RECTS.with(|rects| rects.borrow().get(&held).copied()) else {
            return;
        };
        let x = rect[0] + rect[2] * 0.5 + d.dx;
        match d.phase {
            Phase::Down | Phase::Move => {
                s.lens = Some(Held {
                    key: held.clone(),
                    x,
                    rect,
                });
                tx.animated();
            }
            Phase::Up => {
                s.lens = None;
                if d.cancelled() {
                    return;
                }
                // Let go on the tab it was held on, its own press chooses it; off it (past the
                // row's end, say) there is no press, so the drop chooses even that tab.
                let on = (0.0..=d.w).contains(&d.x) && (0.0..=d.h).contains(&d.y);
                if let Some((key, choose)) = landed(&held, rect, x)
                    && (key != held || !on)
                {
                    choose(s);
                }
            }
        }
    })
}

/// The tabs in the held one's row that stand beside it (2pt apart in a strip, none on the phone's
/// bar), left to right.
fn row_of(key: &str, rect: [f32; 4]) -> Vec<(String, [f32; 4])> {
    let middle = |r: &[f32; 4]| r[1] + r[3] * 0.5;
    let mut same: Vec<(String, [f32; 4])> = TABS.with(|tabs| {
        RECTS.with(|rects| {
            let rects = rects.borrow();
            tabs.borrow()
                .keys()
                .filter_map(|k| rects.get(k).map(|r| (k.clone(), *r)))
                .filter(|(_, r)| (middle(r) - middle(&rect)).abs() < 2.0)
                .collect()
        })
    });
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
    same[first..=last].to_vec()
}

/// The tab the glass was let go over: the one it is on, else the nearest.
fn landed(key: &str, rect: [f32; 4], x: f32) -> Option<(String, Choose)> {
    let off = |r: &[f32; 4]| (r[0] - x).max(x - r[0] - r[2]).max(0.0);
    let (key, _) = row_of(key, rect)
        .into_iter()
        .min_by(|a, b| off(&a.1).total_cmp(&off(&b.1)))?;
    let choose = TABS.with(|tabs| tabs.borrow().get(&key).cloned())?;
    Some((key, choose))
}

/// The glass over the held tab, for the canvas at `origin` drawn at `zoom`. It goes last, so it
/// bends the tabs under it.
pub(crate) fn glass(s: &State, origin: [f32; 2], zoom: f32) -> Option<El> {
    if !crate::theme::uses_glass(s) {
        return None;
    }
    let held = s.lens.as_ref()?;
    let row = row_of(&held.key, held.rect);
    let [_, y, w, h] = held.rect;
    let (width, height) = (w + h * 0.4, h * 1.3);
    // It may lean a little past the row's ends, never off along the page.
    let reach = h * 0.15;
    let start = row.first().map_or(held.rect[0], |(_, r)| r[0]) - reach + width * 0.5;
    let end = row.last().map_or(held.rect[0] + w, |(_, r)| r[0] + r[2]) + reach - width * 0.5;
    let middle = if start <= end {
        held.x.clamp(start, end)
    } else {
        (start + end) * 0.5
    };
    let left = middle - width * 0.5;
    let top = y + h * 0.5 - height * 0.5;
    let glass = el()
        .key("tab-lens")
        .absolute((left - origin[0]) / zoom, (top - origin[1]) / zoom)
        .size(width / zoom, height / zoom)
        .radius(crate::theme::radius::PILL);
    Some(
        crate::liquid::slot(glass, GLASS, crate::liquid::Weight::Pill, 0.0)
            // A drop of liquid: it trails the pointer and overshoots a little.
            .motion(Spring::from_motion(0.28, 0.25))
            .transition(Transition::scale(0.7).combined(Transition::opacity()))
            .a11y_hidden(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(key: &str, rect: [f32; 4], chosen: &'static str) {
        let choose: Choose = Rc::new(move |s: &mut State| s.theme_mode = chosen.into());
        TABS.with(|tabs| tabs.borrow_mut().insert(key.into(), choose));
        RECTS.with(|rects| rects.borrow_mut().insert(key.into(), rect));
    }

    #[test]
    fn a_drop_chooses_the_tab_it_lands_on_within_its_own_row() {
        begin(&State::default());
        tab("a", [0.0, 0.0, 50.0, 26.0], "a");
        tab("b", [52.0, 0.0, 60.0, 26.0], "b");
        tab("c", [114.0, 0.0, 40.0, 26.0], "c");
        // The same height but far off, and another row: not this strip's.
        tab("far", [400.0, 0.0, 40.0, 26.0], "far");
        tab("below", [52.0, 40.0, 60.0, 26.0], "below");
        let row: Vec<String> = row_of("a", [0.0, 0.0, 50.0, 26.0])
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(row, ["a", "b", "c"]);
        let mut s = State::default();
        let (key, choose) = landed("a", [0.0, 0.0, 50.0, 26.0], 80.0).unwrap();
        assert_eq!(key, "b");
        choose(&mut s);
        assert_eq!(s.theme_mode, "b");
        // Past the row's end it is the last tab, never the one far off.
        assert_eq!(landed("a", [0.0, 0.0, 50.0, 26.0], 300.0).unwrap().0, "c");
        // A tab the last view didn't draw is never chosen.
        begin(&s);
        assert!(landed("a", [0.0, 0.0, 50.0, 26.0], 80.0).is_none());
        // A second frame without those tabs also prunes their rects.
        begin(&s);
        RECTS.with(|rects| assert!(rects.borrow().is_empty()));
    }
}
