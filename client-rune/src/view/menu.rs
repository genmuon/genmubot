//! The website's menu: a glass list as wide as its longest row (132pt at least), 28pt rows,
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
/// A row whose detail stands beside its label, or under it when one line cannot hold both.
const DETAIL_ROW: f32 = 40.0;
const STACKED_ROW: f32 = 56.0;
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
        help: Option<String>,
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

    /// A form selector uses the same height for its trigger and choices.
    pub(crate) fn select_rows(mut self) -> Self {
        self.row = 32.0;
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
            help: None,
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

    pub fn help(mut self, text: impl Into<String>) -> Self {
        self.last(|entry| {
            if let Entry::Item { help, .. } = entry {
                *help = Some(text.into());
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

    /// A widget's actions and window commands are independently optional.
    pub(super) fn group(mut self, next: Self) -> Self {
        if self.entries.is_empty() {
            return next;
        }
        if !next.entries.is_empty() {
            self = self.sep();
            self.cap = self.cap.max(next.cap);
            self.entries.extend(next.entries);
        }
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

    #[cfg(test)]
    pub(super) fn contains(&self, wanted: &str) -> bool {
        self.entries
            .iter()
            .any(|item| matches!(item, Entry::Item { key, .. } if key == wanted))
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
                    // titled_with reserves a whole point for any fractional
                    // shortcut width. Leave the caption its full measured width.
                    let w = detail.as_deref().map_or(w, |detail| {
                        w + 8.0 + rune::text::measure(detail, &[], small, None).0.ceil()
                    });
                    // A mark of the row's own is up to 22 wide, a glyph 16.
                    let w = if lead.is_some() { w + 6.0 } else { w };
                    let glyphs = [
                        icon.is_some() || lead.is_some(),
                        trailing.is_some(),
                        *checked == Some(true),
                    ]
                    .into_iter()
                    .filter(|on| *on)
                    .count() as f32;
                    widest = widest.max(w + 16.0 + glyphs * 24.0);
                    height += item_height(self.row, detail, stacks(k, self.cap, caption, detail));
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
        let cap = self.cap;
        let linger = self.linger.clone();
        for entry in self.entries {
            list = list.child(match entry {
                Entry::Item {
                    key,
                    label,
                    detail,
                    help,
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
                    let glyph_ink = if danger { ink } else { k.c.icon_base };
                    let glyph =
                        |g: &'static Icon| rune::icon(g, 16.0).color(glyph_ink).group_color(over);
                    let stacked = stacks(k, cap, &label, &detail);
                    let height = item_height(row_height, &detail, stacked);
                    let line = item_line(
                        k,
                        key,
                        label,
                        detail,
                        stacked,
                        lead.map(|lead| *lead).or(icon.map(|g| {
                            if disabled {
                                rune::icon(g, 16.0).color(ink)
                            } else {
                                super::icons::hover_glyph(g, 16.0, 1.8, [glyph_ink, over], false)
                            }
                        })),
                        trailing.map(glyph),
                        danger,
                        checked,
                        open,
                        !disabled,
                    );
                    let line = line.min_h(height);
                    let line = match help {
                        Some(help) if !help.is_empty() => line.help(help),
                        _ => line,
                    };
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

fn item_height(row: f32, detail: &Option<String>, stacked: bool) -> f32 {
    match detail {
        Some(_) if stacked => row.max(STACKED_ROW),
        Some(_) => row.max(DETAIL_ROW),
        None => row,
    }
}

/// Whether the widest this menu gets still cannot hold a label and its detail on one line. What
/// a choice allows is then written under it, where two full lines keep all of it readable.
fn stacks(k: &Kit, cap: f32, label: &str, detail: &Option<String>) -> bool {
    detail.as_deref().is_some_and(|detail| {
        let wide = |words: &str, font| rune::text::measure(words, &[], font, None).0;
        // The row's own padding, a leading glyph and the tick of the chosen one.
        let room = cap.max(MIN_WIDTH) - 2.0 * PAD - 16.0 - 48.0;
        wide(label, font(k, 13.0, 500.0)) + 8.0 + wide(detail, font(k, 12.0, 400.0)).ceil() > room
    })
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
        k, key, label, None, false, lead, trailing, danger, checked, open, true,
    )
}

#[allow(clippy::too_many_arguments)]
fn item_line(
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    label: String,
    detail: Option<String>,
    stacked: bool,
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
        .focus_ring(1.5, -1.5, k.c.border_focus)
        .hover(if danger {
            crate::theme::danger_wash(k, 0.12)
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
        let words = text(detail.clone())
            .font(font(k, 12.0, 400.0))
            .color(crate::theme::row_caption(k, checked == Some(true)))
            .max_lines(2)
            .a11y_hidden();
        line.description(detail.clone()).child(if stacked {
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(caption)
                .child(words)
        } else {
            super::titled_with(k, caption, &detail, words)
        })
    } else {
        line.child(caption.grow(1.0).min_w(0.0))
    };
    if let Some(trailing) = trailing {
        line = line.child(trailing);
    }
    if checked == Some(true) {
        line = line.child(rune::icon(&super::icons::CHECK, 16.0).color(k.c.icon_accent));
    }
    line
}

/// --gm-sunken-fill, a pressed row.
pub fn sunken(k: &Kit) -> Color {
    crate::theme::well_fill(k)
}

/// A context menu starts at the pointer, flipping above it when there is more room.
/// Button menus use Rune's live layout instead.
pub(super) fn pointer_frame([x, y]: [f32; 2], [w, h]: [f32; 2], view: [f32; 2]) -> [f32; 4] {
    let w = w.min((view[0] - 2.0 * EDGE).max(0.0));
    let y = y.clamp(EDGE, (view[1] - EDGE).max(EDGE));
    let below = view[1] - EDGE - y;
    let above = y - EDGE;
    let up = h > below && above > below;
    let h = h.min(if up { above } else { below }.max(0.0));
    let x = x.min(view[0] - EDGE - w).max(EDGE);
    [x, if up { y - h } else { y }, w, h]
}

/// Menu.css [data-sheet]: 8pt in from the window's sides and bottom, at most 70% of its height.
pub fn sheet_frame(size: [f32; 2], view: [f32; 2]) -> [f32; 4] {
    let w = (view[0] - 2.0 * EDGE).max(0.0);
    let h = size[1].min(view[1] * 0.7);
    [EDGE, view[1] - EDGE - h, w, h]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_menus_stay_at_the_click_and_fit_the_window() {
        assert_eq!(
            pointer_frame([1270., 100.], [132., 65.], [1280., 860.]),
            [1140., 100., 132., 65.]
        );
        assert_eq!(
            pointer_frame([8., 708.], [132., 80.], [1280., 720.]),
            [8., 628., 132., 80.]
        );
        assert_eq!(
            pointer_frame([170., 120.], [320., 300.], [180., 200.]),
            [8., 8., 164., 112.]
        );
    }

    #[test]
    fn menu_focus_stays_inside_the_enabled_row() {
        let mut rt = rune::Runtime::new(
            (),
            |_, _| {
                Menu::<()>::for_state(180.)
                    .item("off", "Cut", |_| panic!("disabled"))
                    .disabled(true)
                    .item("on", "Paste", |_| {})
                    .build(&crate::theme::kit(false))
            },
            (180., 80.),
            rune::Env::new(false, 1.0),
        );
        rt.set_full_keyboard_access(true);
        rt.frame(0.);
        rt.key(rune::KeyEvent {
            key: rune::Key::Tab,
            mods: rune::Mods::default(),
        });
        rt.frame(0.);
        let focused = rt.elements().into_iter().find(|e| e.focused).unwrap();
        assert_eq!(focused.key.as_deref(), Some("on"));
        let [_, y, w, h] = focused.rect;
        let ring = rt
            .instances
            .iter()
            .filter(|i| {
                let [_, top, width, height] = i.rect;
                width >= w - 0.5 && (top + height * 0.5 - y - h * 0.5).abs() < 0.5
            })
            .max_by(|a, b| a.rect[2].total_cmp(&b.rect[2]))
            .expect("keyboard focus ring");
        assert!(ring.rect[2] <= w + 0.5 && ring.rect[3] <= h + 0.5);
    }

    #[test]
    fn a_shortcut_does_not_take_space_from_the_command() {
        let mut rt = rune::Runtime::new(
            (),
            |_, _| {
                let k = crate::theme::kit(false);
                let menu = Menu::<()>::for_state(292.)
                    .item("queue", "排队发送", |_| {})
                    .icon(&super::super::icons::CHECK)
                    .detail("Alt+Enter");
                let [w, h] = menu.size(&k);
                col().child(col().size(w, h).child(menu.build(&k)))
            },
            (320.0, 120.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.);
        let item = rt
            .elements()
            .into_iter()
            .find(|el| el.text.as_deref() == Some("排队发送"))
            .unwrap();
        let need = rune::text::measure(
            "排队发送",
            &[],
            font(&crate::theme::kit(false), 13., 500.),
            None,
        )
        .0;
        assert!(item.rect[2] + 0.01 >= need, "{:?} needs {need}", item.rect);
    }

    #[test]
    fn a_detail_too_long_for_its_label_line_stands_under_it_in_full_width() {
        let k = Kit::neutral(false);
        const LONG: &str =
            "Writes run without asking. Required approvals still apply to deletions.";
        fn menu(detail: &str) -> Menu<()> {
            Menu::for_state(360.0)
                .item("one", "Never ask", |_| {})
                .detail(detail)
        }
        assert_eq!(menu("Short").size(&k)[1], 2.0 * PAD + DETAIL_ROW);
        assert_eq!(menu(LONG).size(&k)[1], 2.0 * PAD + STACKED_ROW);
        let mut rt = rune::Runtime::new(
            (),
            |_, _| menu(LONG).build(&Kit::neutral(false)),
            (360.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let rect = |words: &str| {
            let all = rt.elements();
            let found = all.iter().find(|e| e.text.as_deref() == Some(words));
            found.expect("the words are drawn").rect
        };
        let ([_, title_y, _, title_h], [_, y, w, _]) = (rect("Never ask"), rect(LONG));
        assert!(y >= title_y + title_h, "the detail stands under its label");
        assert!(w > 300.0, "the detail has the row's width: {w}");
    }
}
