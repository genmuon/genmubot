//! web/src/ui/Menu.tsx: a glass list as wide as its longest row (132pt at least), 28pt rows,
//! opened under its anchor (6pt gap) or at the pointer, flipped up when there is more room above.
use std::rc::Rc;

use rune::{Color, El, Icon, col, el, row, text};
use rune_kit::Kit;

use crate::model::State;
use crate::theme::font;

const PAD: f32 = 4.0;
pub(super) const ROW: f32 = 28.0;
/// Menu.css [data-sheet]: a phone's action sheet, its rows a thumb tall.
pub(super) const SHEET_ROW: f32 = 48.0;
const DETAIL_ROW: f32 = 56.0;
/// Menu.tsx LINGER: how long the pointer may rest on another row before a submenu closes.
const LINGER: std::time::Duration = std::time::Duration::from_millis(200);
const GAP: f32 = 1.0;
const SEP: f32 = 7.0;
const MIN_WIDTH: f32 = 132.0;
const EDGE: f32 = 8.0;

type Action<S> = Rc<dyn Fn(&mut S, &mut rune::Tx)>;
type Hook<S> = Rc<dyn Fn(&mut S)>;

enum Entry<S> {
    Item {
        key: String,
        label: String,
        detail: Option<String>,
        icon: Option<&'static Icon>,
        lead: Option<Box<El>>,
        trailing: Option<&'static Icon>,
        danger: bool,
        checked: Option<bool>,
        disabled: bool,
        open: bool,
        opens: Option<Hook<S>>,
        action: Action<S>,
    },
    Sep,
    Raw(Box<El>, f32, f32),
}

pub struct Menu<S: 'static = State> {
    entries: Vec<Entry<S>>,
    cap: f32,
    gap: f32,
    row: f32,
    linger: Option<Hook<S>>,
}

/// Where a menu hangs: under (or over) an element, or at a right-click.
#[derive(Clone, Copy)]
pub enum Anchor {
    Rect([f32; 4]),
    Point([f32; 2]),
}

impl Menu {
    /// `cap` is Menu's `width` prop: the widest it may grow (200 unless the caller says).
    pub fn new(cap: f32) -> Self {
        Self::for_state(cap)
    }
}

impl<S: 'static> Menu<S> {
    pub fn for_state(cap: f32) -> Self {
        Self {
            entries: Vec::new(),
            cap,
            gap: GAP,
            row: ROW,
            linger: None,
        }
    }

    /// Menu.tsx on a phone, opened at a point: an action sheet along the bottom edge.
    pub fn sheet(mut self, on: bool) -> Self {
        if on {
            self.row = SHEET_ROW;
        }
        self
    }

    pub(super) fn compact(mut self) -> Self {
        self.row = 24.0;
        self.gap = 0.0;
        self
    }

    /// A virtual set of choices uses the same height and gap as individual items.
    pub(super) fn row_metrics(&self) -> (f32, f32) {
        (self.row, self.gap)
    }

    /// The last item is a SubMenu's row: the pointer arriving on it opens the submenu with
    /// `open`, and resting on any other row for 200ms closes it with `close`, so a diagonal
    /// stroke across the rows to the submenu does not lose it (as on a Mac).
    pub fn submenu(
        mut self,
        open: impl Fn(&mut S) + 'static,
        close: impl Fn(&mut S) + 'static,
    ) -> Self {
        let open: Hook<S> = Rc::new(open);
        self.last(|e| {
            if let Entry::Item { opens, .. } = e {
                *opens = Some(open)
            }
        });
        self.linger = Some(Rc::new(close));
        self
    }

    /// Space between entries; a ModelMenu spaces its sections 4pt apart.
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    pub fn item(
        self,
        key: impl Into<String>,
        label: impl Into<String>,
        action: impl Fn(&mut S) + 'static,
    ) -> Self {
        self.item_tx(key, label, move |s, _| action(s))
    }

    pub fn item_tx(
        mut self,
        key: impl Into<String>,
        label: impl Into<String>,
        action: impl Fn(&mut S, &mut rune::Tx) + 'static,
    ) -> Self {
        self.entries.push(Entry::Item {
            key: key.into(),
            label: label.into(),
            detail: None,
            icon: None,
            lead: None,
            trailing: None,
            danger: false,
            checked: None,
            disabled: false,
            open: false,
            opens: None,
            action: Rc::new(action),
        });
        self
    }

    fn last(&mut self, f: impl FnOnce(&mut Entry<S>)) -> &mut Self {
        if let Some(entry) = self.entries.last_mut() {
            f(entry);
        }
        self
    }

    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.last(|e| {
            if let Entry::Item { icon, .. } = e {
                *icon = Some(glyph)
            }
        });
        self
    }

    pub fn detail(mut self, text: impl Into<String>) -> Self {
        self.last(|entry| {
            if let Entry::Item { detail, .. } = entry {
                *detail = Some(text.into());
            }
        });
        self
    }

    /// Something drawn in front of the label in the icon's place (an avatar).
    pub fn lead(mut self, content: El) -> Self {
        self.last(|e| {
            if let Entry::Item { lead, .. } = e {
                *lead = Some(Box::new(content))
            }
        });
        self
    }

    pub fn trailing(mut self, glyph: &'static Icon) -> Self {
        self.last(|e| {
            if let Entry::Item { trailing, .. } = e {
                *trailing = Some(glyph)
            }
        });
        self
    }

    pub fn danger(mut self) -> Self {
        self.last(|e| {
            if let Entry::Item { danger, .. } = e {
                *danger = true
            }
        });
        self
    }

    pub fn checked(mut self, on: bool) -> Self {
        self.last(|e| {
            if let Entry::Item { checked, .. } = e {
                *checked = Some(on)
            }
        });
        self
    }

    pub fn disabled(mut self, off: bool) -> Self {
        self.last(|e| {
            if let Entry::Item { disabled, .. } = e {
                *disabled = off
            }
        });
        self
    }

    /// A SubMenu's row while its submenu is out: it keeps the hover tint.
    pub fn open(mut self, on: bool) -> Self {
        self.last(|e| {
            if let Entry::Item { open, .. } = e {
                *open = on
            }
        });
        self
    }

    pub fn sep(mut self) -> Self {
        self.entries.push(Entry::Sep);
        self
    }

    /// Anything else in the list (a field row, a note), with the size it takes.
    pub fn raw(mut self, content: El, width: f32, height: f32) -> Self {
        self.entries
            .push(Entry::Raw(Box::new(content), width, height));
        self
    }

    /// How far down the menu an item's row starts, for a submenu beside it.
    pub fn row_top(&self, wanted: &str) -> Option<f32> {
        let mut y = PAD;
        for entry in &self.entries {
            let h = match entry {
                Entry::Item { key, .. } if key == wanted => return Some(y),
                Entry::Item { detail, .. } => item_height(self.row, detail),
                Entry::Sep => SEP,
                Entry::Raw(_, _, h) => *h,
            };
            y += h + self.gap;
        }
        None
    }

    pub fn size(&self, k: &Kit) -> [f32; 2] {
        let label = font(k, 13.0, 500.0);
        let small = font(k, 12.0, 400.0);
        let mut widest: f32 = 0.0;
        let mut height = 2.0 * PAD + self.gap * self.entries.len().saturating_sub(1) as f32;
        for entry in &self.entries {
            match entry {
                Entry::Item {
                    label: caption,
                    detail,
                    icon,
                    lead,
                    trailing,
                    checked,
                    ..
                } => {
                    let (w, _) = rune::text::measure(caption, &[], label, None);
                    let w = detail.as_deref().map_or(w, |detail| {
                        w.max(rune::text::measure(detail, &[], small, None).0)
                    });
                    let glyphs = [
                        icon.is_some() || lead.is_some(),
                        trailing.is_some(),
                        *checked == Some(true),
                    ]
                    .into_iter()
                    .filter(|on| *on)
                    .count() as f32;
                    widest = widest.max(w + 16.0 + glyphs * 24.0);
                    height += item_height(self.row, detail);
                }
                Entry::Sep => height += SEP,
                Entry::Raw(_, w, h) => {
                    widest = widest.max(*w);
                    height += h;
                }
            }
        }
        [
            (widest + 2.0 * PAD)
                .max(MIN_WIDTH)
                .min(self.cap.max(MIN_WIDTH)),
            height,
        ]
    }

    pub fn build(self, k: &Kit) -> El {
        // Up and Down move between the items and wrap; the modal layer focuses the first one.
        let mut list = col()
            .key("menu-list")
            .role("menu")
            .focus_group()
            .w_full()
            .padding(PAD)
            .gap(self.gap);
        let row_height = self.row;
        let linger = self.linger.clone();
        for entry in self.entries {
            list = list.child(match entry {
                Entry::Item {
                    key,
                    label,
                    detail,
                    icon,
                    lead,
                    trailing,
                    danger,
                    checked,
                    disabled,
                    open,
                    opens,
                    action,
                } => {
                    let ink = if danger {
                        crate::theme::danger(k)
                    } else {
                        k.c.text_base
                    };
                    let over = if danger || disabled {
                        ink
                    } else {
                        k.c.text_accent
                    };
                    let glyph = |g: &'static Icon| rune::icon(g, 16.0).color(ink).group_color(over);
                    let height = item_height(row_height, &detail);
                    let line = item_line(
                        k,
                        key,
                        label,
                        detail,
                        lead.map(|lead| *lead).or(icon.map(|g| {
                            if disabled {
                                rune::icon(g, 16.0).color(ink)
                            } else {
                                super::icons::hover_glyph(g, 16.0, 1.8, [ink, over], false)
                            }
                        })),
                        trailing.map(glyph),
                        danger,
                        checked,
                        open,
                        !disabled,
                    );
                    let line = line.min_h(height);
                    if disabled {
                        disabled_line(line)
                    } else {
                        let line = match (opens, &linger) {
                            (Some(open), _) => line.on_hover_change(move |s: &mut S, inside, _| {
                                if inside {
                                    open(s)
                                }
                            }),
                            (None, Some(close)) => {
                                let close = close.clone();
                                line.hover_delays(LINGER, std::time::Duration::ZERO)
                                    .on_hover_change(move |s: &mut S, inside, _| {
                                        if inside {
                                            close(s)
                                        }
                                    })
                            }
                            (None, None) => line,
                        };
                        line.on_press(move |s: &mut S, tx: &mut rune::Tx| action(s, tx))
                    }
                }
                Entry::Sep => el()
                    .h(1.0)
                    .mx(8.0)
                    .my(3.0)
                    .fill(crate::theme::separator(k))
                    .role("separator"),
                Entry::Raw(content, _, h) => content.h(h),
            });
        }
        list
    }
}

pub(super) fn disabled_line(line: El) -> El {
    line.disabled(true)
        .hover(Color::TRANSPARENT)
        .press(Color::TRANSPARENT)
        .opacity(0.45)
}

fn item_height(row: f32, detail: &Option<String>) -> f32 {
    if detail.is_some() {
        row.max(DETAIL_ROW)
    } else {
        row
    }
}

/// One MenuItem row, for rows a caller lays out itself (a row with a key beside it).
#[allow(clippy::too_many_arguments)]
pub fn line(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    label: String,
    lead: Option<El>,
    trailing: Option<El>,
    danger: bool,
    checked: Option<bool>,
    open: bool,
) -> El {
    item_line(
        k, key, label, None, lead, trailing, danger, checked, open, true,
    )
}

#[allow(clippy::too_many_arguments)]
fn item_line(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    label: String,
    detail: Option<String>,
    lead: Option<El>,
    trailing: Option<El>,
    danger: bool,
    checked: Option<bool>,
    open: bool,
    hover_group: bool,
) -> El {
    let ink = if danger {
        crate::theme::danger(k)
    } else {
        k.c.text_base
    };
    let mut line = row()
        .key(key)
        .role(if checked.is_some() {
            "menuitemradio"
        } else {
            "menuitem"
        })
        .label(label.clone())
        .focusable(true)
        .w_full()
        .min_h(ROW)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .hover(if danger {
            crate::theme::danger(k).alpha(0.12)
        } else {
            crate::theme::hover_fill(k)
        })
        .press(sunken(k));
    if hover_group {
        line = line.hover_group();
    }
    // The chosen choice is chosen as anywhere else; an open SubMenu row stays as the pointer
    // left it.
    if checked == Some(true) {
        line = crate::theme::chosen(k, line);
    } else if open {
        line = line.fill(crate::theme::hover_fill(k));
    }
    if let Some(on) = checked {
        line = line.checked(on);
    }
    if let Some(lead) = lead {
        line = line.child(lead);
    }
    let caption = text(label).font(font(k, 13.0, 500.0)).color(ink).truncate();
    line = if let Some(detail) = detail {
        line.description(detail.clone()).child(
            col().grow(1.0).min_w(0.0).gap(2.0).child(caption).child(
                text(detail)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .max_lines(2)
                    .a11y_hidden(),
            ),
        )
    } else {
        line.child(caption.grow(1.0).min_w(0.0))
    };
    if let Some(trailing) = trailing {
        line = line.child(trailing);
    }
    if checked == Some(true) {
        line = line.child(rune::icon(&super::icons::CHECK, 16.0).color(k.c.icon_accent));
    }
    crate::theme::focus_ring(k, line, crate::theme::radius::MD)
}

/// --gm-sunken-fill, a pressed row.
pub fn sunken(k: &Kit) -> Color {
    if k.dark {
        Color::BLACK.alpha(0.3)
    } else {
        crate::theme::base_ink(false).alpha(0.07)
    }
}

/// Menu.tsx place(): under an element with a 6pt gap (over it when there is more room above),
/// or with its corner at the pointer; kept 8pt inside the view. `end` lines up right edges, as a
/// start-aligned one under an element also does when it would run off the right side.
pub fn place(anchor: Anchor, size: [f32; 2], view: [f32; 2], end: bool) -> [f32; 2] {
    let ([left, right, top, bottom], gap) = match anchor {
        Anchor::Rect([x, y, w, h]) => ([x, x + w, y, y + h], 6.0),
        Anchor::Point([x, y]) => ([x, x, y, y], 0.0),
    };
    let below = view[1] - bottom - gap - EDGE;
    let above = top - gap - EDGE;
    let up = size[1] > below && above > below;
    // Under an element, start-aligned flips to end-aligned when it would run off the right side.
    let flip = matches!(anchor, Anchor::Rect(_)) && left + size[0] > view[0] - EDGE;
    let x = if end || flip { right - size[0] } else { left };
    let x = x.min(view[0] - size[0] - EDGE).max(EDGE);
    let y = if up {
        top - gap - size[1]
    } else {
        bottom + gap
    };
    [x, y.max(EDGE)]
}

/// Menu.tsx --menu-room: the tallest the menu may be on the side `place` puts it, so a long one
/// scrolls inside instead of running off the window.
pub fn room(anchor: Anchor, size: [f32; 2], view: [f32; 2]) -> f32 {
    let ([top, bottom], gap) = match anchor {
        Anchor::Rect([_, y, _, h]) => ([y, y + h], 6.0),
        Anchor::Point([_, y]) => ([y, y], 0.0),
    };
    let below = view[1] - bottom - gap - EDGE;
    let above = top - gap - EDGE;
    let room = if size[1] > below && above > below {
        above
    } else {
        below
    };
    size[1].min(room.max(ROW + 2.0 * PAD))
}

/// Menu.css [data-sheet]: 8pt in from the window's sides and bottom, at most 70% of its height.
pub fn sheet_frame(size: [f32; 2], view: [f32; 2]) -> [f32; 4] {
    let w = (view[0] - 2.0 * EDGE).max(0.0);
    let h = size[1].min(view[1] * 0.7);
    [EDGE, view[1] - EDGE - h, w, h]
}

/// A submenu beside its row, its first item level with it; on the left when the right is full.
pub fn place_beside(row: [f32; 4], size: [f32; 2], view: [f32; 2]) -> [f32; 2] {
    let right = row[0] + row[2] + 2.0;
    let x = if right + size[0] + EDGE <= view[0] {
        right
    } else {
        row[0] - 2.0 - size[0]
    };
    let y = (row[1] - PAD).min(view[1] - size[1] - EDGE);
    [x.max(EDGE), y.max(EDGE)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_hangs_under_its_anchor_and_flips_when_the_room_is_above() {
        assert_eq!(
            place(
                Anchor::Rect([222.0, 16.0, 28.0, 28.0]),
                [132.0, 65.0],
                [1280.0, 860.0],
                false
            ),
            [222.0, 50.0]
        );
        // The composer's menu: little room below, so it sits over the composer.
        assert_eq!(
            place(
                Anchor::Rect([378.0, 763.0, 810.0, 83.0]),
                [132.0, 36.0],
                [1280.0, 860.0],
                false
            ),
            [378.0, 721.0]
        );
        assert_eq!(
            place(
                Anchor::Point([1270.0, 100.0]),
                [132.0, 65.0],
                [1280.0, 860.0],
                false
            ),
            [1140.0, 100.0]
        );
        // A chip near the right side: no room to the right, so right edges meet.
        assert_eq!(
            place(
                Anchor::Rect([1010.0, 744.0, 132.0, 34.0]),
                [296.0, 40.0],
                [1280.0, 860.0],
                false
            ),
            [846.0, 784.0]
        );
        assert_eq!(
            place_beside([150.0, 255.0, 124.0, 28.0], [220.0, 100.0], [1280.0, 860.0]),
            [276.0, 251.0]
        );
    }
}
