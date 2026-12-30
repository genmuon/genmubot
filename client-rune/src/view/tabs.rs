//! Tabs: one sunken track holding 24pt capsules, clear until chosen; the chosen one stands
//! raised on the track in the key face, its name in the accent (a segmented control, as the
//! Liquid Glass kit's tabs: one body, the selection a lens on it). Every tab strip in the app is
//! built from these, so a tab looks and answers the keyboard the same way in settings, the
//! market and a mailbox.
use std::rc::Rc;

use crate::model::State;
use crate::theme::FocusHalo as _;
use rune::{El, Icon, Key, Mods, row, text};
use rune_kit::Kit;

use super::tr;

/// A tab's height. With the track's [`INSET`] round it the strip is one 28pt control, as tall
/// as the keys beside it.
pub(in crate::view) const HEIGHT: f32 = 24.0;
/// The track's edge round its tabs.
const INSET: f32 = 2.0;
const GAP: f32 = 2.0;
const TEXT_PAD: f32 = 12.0;

/// Natural width of a strip of text choices, including the track and key insets.
pub fn text_width<'a>(k: &Kit, names: impl Iterator<Item = &'a str>) -> f32 {
    let font = crate::theme::font(k, 12.0, 500.0);
    names.fold(2.0 * INSET - GAP, |width, name| {
        width + GAP + 2.0 * TEXT_PAD + rune::text::measure(name, &[], font, None).0.ceil()
    })
}
/// Shared spring for the track, tabs, glyphs and sliding names — matching the mail reader's foot
/// keys (`mail::foot_row`).
pub(in crate::view) fn motion() -> rune::Spring {
    rune::Spring::from_motion(0.42, 0.0)
}
/// Fixed capsule width for a collapsed glyph tab (`14pt` glyph centred in a `30x24` capsule),
/// matching `mail::foot_row`'s fixed closed button so the glyph never shifts during expansion.
const CLOSED_WIDTH: f32 = 30.0;

/// The space for a row of collapsed tabs before the first layout.
pub(crate) fn closed_strip_width(count: usize) -> f32 {
    2.0 * INSET + count as f32 * CLOSED_WIDTH + count.saturating_sub(1) as f32 * GAP
}

/// Room for a named strip with the selected label and one other label under the pointer.
/// Budget the two longest labels before the first frame so hovering never changes the layout.
pub fn named_width(k: &Kit, names: impl Iterator<Item = impl AsRef<str>>) -> f32 {
    let font = crate::theme::font(k, 12.0, 500.0);
    let (mut first, mut second) = (0.0_f32, 0.0_f32);
    let mut count = 0;
    for name in names {
        let width = 14.0
            + 5.0
            + 2.0 * TEXT_PAD
            + rune::text::measure(name.as_ref(), &[], font, None).0.ceil();
        let extra = width - CLOSED_WIDTH;
        second = second.max(first.min(extra));
        first = first.max(extra);
        count += 1;
    }
    closed_strip_width(count) + first + second
}

/// The strip the tabs stand in, one sunken track under all of them, so a tab not chosen is still
/// part of a control and not a word loose on the background: arrows move between them.
///
/// Clears `s.tab_hover` only when the pointer leaves the entire strip, so crossing the 2pt gap
/// between adjacent `tabs::named` items never snaps the selected tab open for a single frame.
pub fn choices(k: &Kit, key: &str, title: &str) -> El {
    let strip = key.to_owned();
    choices_in(k, key, title).on_hover_change(move |s: &mut State, inside, _| {
        if !inside && s.tab_hover.as_ref().is_some_and(|(at, _)| at == &strip) {
            s.tab_hover = None;
        }
    })
}

/// [`choices`] in a window that draws from another state type (such as the screen edge's usage
/// card).
pub(in crate::view) fn choices_in(k: &Kit, key: &str, title: &str) -> El {
    let track = row()
        .key(key)
        .role("tablist")
        .animated_changes()
        .transition(rune::Transition::none())
        .label(tr(title))
        .focus_group()
        .padding(INSET)
        .gap(GAP)
        .center_y()
        .motion(motion())
        .radius(if crate::theme::is_solid(k) {
            crate::theme::radius::MD
        } else {
            crate::theme::radius::PILL
        });
    if crate::theme::is_clay(k) {
        crate::theme::groove(k, track)
    } else {
        track.fill(crate::theme::well_fill(k))
    }
}

/// The chosen tab's face: the key face made opaque, raised off the track.
pub(super) fn chosen(k: &Kit, tab: El) -> El {
    let face = crate::theme::face_fill(k).alpha(1.0);
    crate::theme::raise(k, tab.fill(face).hover(face))
}

/// One tab, its name written out.
pub fn choice(
    k: &Kit,
    key: &str,
    name: &str,
    selected: bool,
    disabled: bool,
    choose: impl Fn(&mut State) + 'static,
) -> El {
    // Existing callers use a strip prefix and a single choice suffix.
    let strip = key.rsplit_once('-').map_or(key, |(prefix, _)| prefix);
    choice_on(k, strip, key, name, selected, disabled, choose)
}

/// A text tab whose face travels between the choices in this strip.
pub fn choice_on(
    k: &Kit,
    strip: &str,
    key: &str,
    name: &str,
    selected: bool,
    disabled: bool,
    choose: impl Fn(&mut State) + 'static,
) -> El {
    held(strip, key, disabled, choose, |choose| {
        tab(k, strip, key, name, None, true, selected, disabled, choose)
    })
}

/// A desktop tab lifts into glass while held (`lens`). Not on a phone: there a strip
/// stands in pages that scroll, and a finger starting on it is scrolling.
pub(super) fn held(
    strip: &str,
    key: &str,
    disabled: bool,
    choose: impl Fn(&mut State) + 'static,
    tab: impl FnOnce(Box<dyn Fn(&mut State)>) -> El,
) -> El {
    let choose: Rc<dyn Fn(&mut State)> = Rc::new(choose);
    let press = choose.clone();
    let tab = tab(Box::new(move |s| press(s)));
    if disabled || cfg!(any(target_os = "android", target_os = "ios")) {
        tab
    } else {
        super::lens::hold(tab, strip, key, choose)
    }
}

/// [`choice`] in a window that draws from state `S`, such as the screen edge's usage card.
pub(in crate::view) fn choice_in<S: 'static>(
    k: &Kit,
    strip: &str,
    key: &str,
    name: &str,
    selected: bool,
    disabled: bool,
    choose: impl Fn(&mut S) + 'static,
) -> El {
    tab(k, strip, key, name, None, true, selected, disabled, choose)
}

/// One tab of a title row in the strip `strip`: the chosen tab stays open with its name (unless
/// `iconic` collapses it for narrow panes), and any other tab under the pointer opens out beside
/// it while the rest stay glyphs. Keeping the chosen tab open ensures the strip only grows on
/// hover instead of shrinking out from under the pointer and oscillating.
#[allow(clippy::too_many_arguments)]
pub fn named(
    s: &State,
    k: &Kit,
    strip: &str,
    key: &str,
    name: &str,
    glyph: &'static Icon,
    iconic: bool,
    selected: bool,
    disabled: bool,
    choose: impl Fn(&mut State) + 'static,
) -> El {
    let hovered = s
        .tab_hover
        .as_ref()
        .is_some_and(|(at, pointed)| at == strip && pointed == key);
    let open = !iconic && (selected || hovered);
    let tab = held(strip, key, disabled, choose, |choose| {
        tab(
            k,
            strip,
            key,
            name,
            Some(glyph),
            open,
            selected,
            disabled,
            choose,
        )
    });
    let tab = super::icon_key::say_name(tab, name.to_owned());
    let tab = super::conversation::goes_on_typing(s, tab);
    if iconic {
        // Lift in place, leaving the label in the tooltip and the neighbours stationary.
        return if disabled {
            tab
        } else {
            tab.hover_scale(1.05).hover_motion(motion(), motion())
        };
    }
    // Leaving an individual tab does NOT clear `tab_hover`: `choices` clears it when the pointer
    // leaves the whole strip, so crossing the 2pt gap between adjacent tabs glides seamlessly
    // without snapping the hovered tab closed in between.
    let here = (strip.to_owned(), key.to_owned());
    tab.on_hover_change(move |s: &mut State, inside, _| {
        if inside {
            s.tab_hover = Some(here.clone());
        }
    })
}

/// Scope switches keep both targets in place. Expose the full title even when only the glyph fits.
#[allow(clippy::too_many_arguments)]
pub(super) fn scope(
    k: &Kit,
    strip: &str,
    key: &str,
    (short, full): (&str, &str),
    glyph: &'static Icon,
    iconic: bool,
    selected: bool,
    disabled: bool,
    choose: impl Fn(&mut State) + 'static,
) -> El {
    let name = tr(full);
    let button = held(strip, key, disabled, choose, |choose| {
        tab(
            k,
            strip,
            key,
            &tr(short),
            Some(glyph),
            !iconic,
            selected,
            disabled,
            choose,
        )
    });
    super::icon_key::say_name(button.label(name.clone()).help(name.clone()), name)
}

/// Tabs compact, for a narrow pane: every tab's glyph, and only the chosen one's name beside it.
pub(in crate::view) fn compact(
    k: &Kit,
    strip: &str,
    key: &str,
    (name, glyph): (&str, &'static Icon),
    selected: bool,
    disabled: bool,
    choose: impl Fn(&mut State) + 'static,
) -> El {
    let button = held(strip, key, disabled, choose, |choose| {
        tab(
            k,
            strip,
            key,
            name,
            Some(glyph),
            selected,
            selected,
            disabled,
            choose,
        )
    });
    if selected {
        button
    } else {
        super::icon_key::say_name(button, name.to_owned())
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn tab<S: 'static>(
    k: &Kit,
    strip: &str,
    key: &str,
    name: &str,
    glyph: Option<&'static Icon>,
    written: bool,
    selected: bool,
    disabled: bool,
    choose: impl Fn(&mut S) + 'static,
) -> El {
    // A glyph tab opens and closes as the mail reader's foot keys do: one keyed label row holds
    // a spring-animated glyph box and a single-line text node that slides out and fades in inside
    // the pill's rounded clip, and folds to 0pt width as it closes.
    let motion = motion();
    let ink = if selected {
        k.c.text_accent
    } else {
        k.c.text_weak
    };
    let label_color = if selected {
        k.c.text_accent
    } else {
        k.c.text_base
    };
    let content = if let Some(glyph) = glyph {
        // Stable keyed 14x14 glyph container so the icon glides on `MOTION` and never unmounts or
        // teleports when `selected` flips between bold and outline hover glyphs.
        let glyph_el = rune::el()
            .key(format!("{key}-glyph"))
            .size(14.0, 14.0)
            .center()
            .motion(motion)
            .a11y_hidden()
            .child(
                super::icons::hover_glyph(
                    glyph,
                    14.0,
                    2.0,
                    [if selected { ink } else { k.c.icon_base }, k.c.text_accent],
                    selected,
                )
                .transition(rune::Transition::none()),
            );
        let words = text(name.to_owned())
            .key(format!("{key}-words"))
            .font(crate::theme::font(k, 12.0, 500.0))
            .color(ink)
            // Hover lifts the label to full ink.
            .group_color(label_color)
            // Single unwrapped line with trailing edge fade only when genuinely constrained:
            // never draws "…" mid-spring while still shrinking inside narrow strips.
            .truncate_fade()
            .motion(motion)
            .opacity(if written { 1.0 } else { 0.0 })
            .opacity_motion(if written {
                rune::Spring::from_motion(0.3, 0.0)
            } else {
                rune::Spring::NONE
            });
        let words = if written {
            words.pl(5.0)
        } else {
            words.w(0.0).a11y_hidden()
        };
        row()
            .key(format!("{key}-label"))
            .center_y()
            .motion(motion)
            .child(glyph_el)
            .child(words)
    } else {
        text(name.to_owned())
            .key(format!("{key}-words"))
            .font(crate::theme::font(k, 12.0, 500.0))
            .color(ink)
            .group_color(label_color)
            .truncate()
            .motion(motion)
    };
    let choose = Rc::new(choose);
    let press = choose.clone();
    let corner = if crate::theme::is_solid(k) {
        crate::theme::radius::SM
    } else {
        crate::theme::radius::PILL
    };
    let mut tab = row()
        .key(key)
        .role("tab")
        .label(name.to_owned())
        .focusable(!disabled)
        .focus_selected(selected)
        .checked(selected)
        .disabled(disabled)
        .h(HEIGHT)
        .center()
        .motion(motion)
        .transition(rune::Transition::none())
        .radius(corner)
        .focus_halo(k, corner)
        .hover_group()
        .on_key(move |s: &mut S, event, tx| {
            if disabled || event.key != Key::Enter || event.mods != Mods::default() {
                return false;
            }
            if !tx.key_repeat() {
                choose(s);
            }
            true
        });
    tab = if written {
        tab.px(TEXT_PAD)
    } else {
        // A glyph alone says its name on hover.
        tab.px(0.0).w(CLOSED_WIDTH).help(name.to_owned())
    };
    tab = tab.child(content);
    let lifted = super::lens::lifted(key);
    if selected && !lifted {
        tab = tab.paint_order(-1).child(super::motion::selection(
            chosen(k, rune::el()),
            strip,
            corner,
        ));
    } else if !selected && !lifted {
        tab = tab
            .fill(rune::Color::TRANSPARENT)
            .hover(crate::theme::hover_fill(k));
    } else {
        tab = tab.fill(rune::Color::TRANSPARENT);
    }
    if disabled {
        tab.opacity(0.45).on_press(|_: &mut S| {})
    } else {
        tab.on_press(move |s: &mut S| press(s))
            .press_scale(0.96)
            .press_motion(
                crate::view::motion::PRESS,
                crate::view::motion::CONTROL_SPRING,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime, col};

    #[test]
    fn one_text_strip_moves_inside_an_instant_page_while_its_neighbour_stays_put() {
        fn view(s: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::kit(false);
            let strip = |id: &str, second: bool| {
                choices(&k, id, "Filter")
                    .self_start()
                    .child(choice_on(
                        &k,
                        id,
                        &format!("{id}-a"),
                        "A",
                        !second,
                        false,
                        |s| s.developer = false,
                    ))
                    .child(choice_on(
                        &k,
                        id,
                        &format!("{id}-b"),
                        "More",
                        second,
                        false,
                        |s| s.developer = true,
                    ))
            };
            col()
                .instant_changes()
                .w_full()
                .h_full()
                .child(strip("top", s.developer))
                .child(strip("bottom", false))
        }
        for reduced in [false, true] {
            let mut rt = Runtime::new(State::default(), view, (320.0, 120.0), Env::new(false, 1.0));
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let rest = rt.presented("selection-bottom").unwrap();
            let start = rt.presented("top-a").unwrap().0;
            let end = rt.presented("top-b").unwrap().0;
            let (x, y) = rt.find("top-b").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.frame(0.05);
            assert!(rt.state.developer);
            assert_eq!(rest, rt.presented("selection-bottom").unwrap());
            let moving = rt.presented("selection-top").unwrap().0;
            if reduced {
                assert_eq!(moving, end);
            } else {
                assert!(
                    start[0] < moving[0] && moving[0] < end[0],
                    "{start:?} {moving:?} {end:?}"
                );
            }
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.presented("selection-top").unwrap().0, end);
        }
    }

    #[test]
    fn tabs_choices_in_centered_row_stays_vertically_centered() {
        fn view(_: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::kit(false);
            col().w_full().h_full().child(
                row().key("bar").w_full().h(44.0).center_y().child(
                    choices(&k, "strip", "筛选")
                        .child(choice(&k, "tab-a", "全部", true, false, |_| {}))
                        .child(choice(&k, "tab-b", "密钥", false, false, |_| {})),
                ),
            )
        }
        let mut rt = Runtime::new(State::default(), view, (640.0, 120.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        let bar = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("bar"))
            .expect("header row rendered");
        let strip = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("strip"))
            .expect("tab strip rendered");
        let bar_mid_y = bar.rect[1] + bar.rect[3] / 2.0;
        let strip_mid_y = strip.rect[1] + strip.rect[3] / 2.0;
        assert!(
            (bar.rect[3] - 44.0).abs() < 0.5 && (strip_mid_y - bar_mid_y).abs() < 0.5,
            "tabs::choices inside 44pt row().center_y() must stay vertically centered, bar={:?} strip={:?}",
            bar.rect,
            strip.rect
        );
    }

    #[test]
    fn tabs_choices_with_self_start_in_column_stays_at_content_width() {
        fn view(_: &State, _: &mut Cx<State>) -> El {
            let k = crate::theme::kit(false);
            col().w_full().child(
                choices(&k, "strip", "筛选")
                    .self_start()
                    .child(choice(&k, "tab-a", "全部", true, false, |_| {}))
                    .child(choice(&k, "tab-b", "密钥", false, false, |_| {})),
            )
        }
        let mut rt = Runtime::new(State::default(), view, (640.0, 120.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let strip = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("strip"))
            .expect("tab strip rendered");
        assert!(
            strip.rect[2] < 240.0,
            "tabs::choices with .self_start() must not stretch to 640pt column width, got {:?}",
            strip.rect
        );
    }

    fn named_strip_view(s: &State, _: &mut Cx<State>) -> El {
        let k = crate::theme::kit(false);
        let active = s
            .edits
            .get("test-tab")
            .map(|e| e.text.as_str())
            .unwrap_or("a");
        col().w_full().h_full().padding(20.0).child(
            choices(&k, "test-strip", "筛选")
                .self_start()
                .child(named(
                    s,
                    &k,
                    "test-strip",
                    "tab-a",
                    "全部",
                    &super::super::icons::INBOX,
                    false,
                    active == "a",
                    false,
                    |s| {
                        s.edits.insert("test-tab".into(), rune::TextEdit::new("a"));
                    },
                ))
                .child(named(
                    s,
                    &k,
                    "test-strip",
                    "tab-b",
                    "未读邮件列表",
                    &super::super::icons::STAR,
                    false,
                    active == "b",
                    false,
                    |s| {
                        s.edits.insert("test-tab".into(), rune::TextEdit::new("b"));
                    },
                ))
                .child(named(
                    s,
                    &k,
                    "test-strip",
                    "tab-c",
                    "已归档",
                    &super::super::icons::CHECK,
                    false,
                    active == "c",
                    false,
                    |s| {
                        s.edits.insert("test-tab".into(), rune::TextEdit::new("c"));
                    },
                )),
        )
    }

    #[test]
    fn compact_tab_says_its_name_without_selecting() {
        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                choices(&k, "folders", "文件夹").child(compact(
                    &k,
                    "folders",
                    "inbox",
                    ("收件箱", &super::super::icons::INBOX),
                    s.developer,
                    false,
                    |s| s.developer = true,
                ))
            },
            (320.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("inbox").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.0);
        let name = rt.state.key_name.as_ref().map(|n| n.0.as_str());
        assert_eq!(name, Some("收件箱"));
        assert!(!rt.state.developer);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.developer);
    }

    #[test]
    fn compact_icon_tabs_keep_their_width_on_hover() {
        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .child(choices(&k, "compact", "Scope").self_start().child(named(
                        s,
                        &k,
                        "compact",
                        "compact-tab",
                        "A long tab title",
                        &super::super::icons::INBOX,
                        true,
                        false,
                        false,
                        |_| {},
                    )))
            },
            (320., 120.),
            Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let bounds = rt.presented("compact").unwrap().0;
        let (x, y) = rt.find("compact-tab").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.);
        rt.frame(0.08);
        assert!(rt.presented_pose("compact-tab").unwrap().moving());
        rt.settle_all();
        rt.frame(0.);
        assert_eq!(rt.presented("compact").unwrap().0, bounds);
        let [left, top, width, height] = rt.presented("compact-tab").unwrap().0;
        assert!((left + width / 2. - x).abs() < 0.5);
        assert!((top + height / 2. - y).abs() < 0.5);
        assert!(width <= CLOSED_WIDTH + GAP);
    }

    #[test]
    fn named_width_fits_the_selected_tab_and_the_longest_hover_label() {
        let mut state = State::default();
        state
            .edits
            .insert("test-tab".into(), rune::TextEdit::new("c"));
        state.tab_hover = Some(("test-strip".into(), "tab-b".into()));
        let mut rt = Runtime::new(
            state,
            named_strip_view,
            (640.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let actual = rt.presented("test-strip").unwrap().0[2];
        let k = crate::theme::kit(false);
        let expected = named_width(&k, ["全部", "未读邮件列表", "已归档"].into_iter());
        assert!((actual - expected).abs() <= 2.0, "{actual} vs {expected}");
    }

    #[test]
    fn tabs_named_springs_track_tabs_glyph_and_words_smoothly_on_hover() {
        let mut rt = Runtime::new(
            State::default(),
            named_strip_view,
            (640.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let rect = |rt: &Runtime<State>, key: &str| rt.presented(key).unwrap().0;
        let a_start = rect(&rt, "tab-a");
        let b_start = rect(&rt, "tab-b");
        let b_glyph_start = rect(&rt, "tab-b-glyph");
        let strip_start = rect(&rt, "test-strip");
        assert!(
            (b_start[2] - CLOSED_WIDTH).abs() < 0.5,
            "collapsed glyph tab must match CLOSED_WIDTH, got {:?}",
            b_start
        );
        assert!(a_start[2] > b_start[2]);

        let (bx, by) = rt.find("tab-b").unwrap();
        rt.pointer_move(bx, by);
        rt.frame(0.0);
        rt.frame(0.08);

        for key in ["test-strip", "tab-b", "tab-b-glyph", "tab-b-words"] {
            let pose = rt
                .presented_pose(key)
                .unwrap_or_else(|| panic!("missing presented pose for {key}"));
            assert!(
                pose.moving(),
                "{key} must animate mid-spring (0.08s) instead of snapping"
            );
        }

        let a_mid = rect(&rt, "tab-a");
        let b_mid = rect(&rt, "tab-b");
        let b_glyph_mid = rect(&rt, "tab-b-glyph");
        let strip_mid = rect(&rt, "test-strip");

        rt.settle_all();
        rt.frame(0.0);
        let a_end = rect(&rt, "tab-a");
        let b_end = rect(&rt, "tab-b");
        let b_glyph_end = rect(&rt, "tab-b-glyph");
        let strip_end = rect(&rt, "test-strip");

        assert!(
            b_mid[2] > b_start[2] + 1.0 && b_mid[2] < b_end[2] - 1.0,
            "hovered tab must expand smoothly: start={} mid={} end={}",
            b_start[2],
            b_mid[2],
            b_end[2]
        );
        assert!(
            (a_mid[2] - a_start[2]).abs() < 0.5 && (a_end[2] - a_start[2]).abs() < 0.5,
            "selected tab must stay open while hovering another tab: start={} mid={} end={}",
            a_start[2],
            a_mid[2],
            a_end[2]
        );
        assert!(
            strip_mid[2] > strip_start[2] + 1.0 && strip_mid[2] < strip_end[2] - 1.0,
            "sunken track must spring smoothly in lockstep with tabs: start={} mid={} end={}",
            strip_start[2],
            strip_mid[2],
            strip_end[2]
        );
        assert!(
            (b_glyph_mid[0] - b_glyph_start[0]).abs() > 0.5
                && (b_glyph_mid[0] - b_glyph_end[0]).abs() > 0.5,
            "glyph must glide mid-spring instead of teleporting: start={} mid={} end={}",
            b_glyph_start[0],
            b_glyph_mid[0],
            b_glyph_end[0]
        );
    }

    #[test]
    fn tabs_named_hovering_shorter_tab_next_to_wider_selected_tab_never_flickers() {
        let mut s = State::default();
        // Select the widest middle tab, then hover the shorter rightmost tab,
        // matching the GitHub PR bar when Files is selected and Checks is hovered.
        s.edits.insert("test-tab".into(), rune::TextEdit::new("b"));
        let mut rt = Runtime::new(s, named_strip_view, (640.0, 120.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let b_before = rt.presented("tab-b").unwrap().0;
        let c_before = rt.presented("tab-c").unwrap().0;
        let strip_before = rt.presented("test-strip").unwrap().0;
        assert!(
            b_before[2] > c_before[2] + 30.0,
            "selected tab-b must be wider than collapsed tab-c"
        );

        // Place stationary pointer on the right half of tab-c: if tab-b collapsed, the strip
        // would shrink past this x coordinate and oscillate tab_hover between Some and None.
        let px = c_before[0] + c_before[2] * 0.75;
        let py = c_before[1] + c_before[3] * 0.5;
        rt.pointer_move(px, py);
        for _ in 0..24 {
            rt.frame(0.016);
            assert_eq!(
                rt.state.tab_hover,
                Some(("test-strip".into(), "tab-c".into())),
                "stationary pointer over shorter tab must never drop tab_hover or flicker"
            );
        }
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            rt.state.tab_hover,
            Some(("test-strip".into(), "tab-c".into()))
        );
        let strip_after = rt.presented("test-strip").unwrap().0;
        assert!(
            strip_after[2] > strip_before[2] + 10.0,
            "strip must grow monotonically instead of shrinking under the pointer"
        );

        // Clicking at the exact same stationary pointer coordinate must select tab-c.
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(0.0);
        assert_eq!(
            rt.state.edits.get("test-tab").map(|e| e.text.as_str()),
            Some("c"),
            "hovered tab must stay under the cursor so clicking selects it"
        );
    }

    #[test]
    fn tabs_named_gap_crossing_keeps_hover_continuous_until_leaving_strip() {
        let mut rt = Runtime::new(
            State::default(),
            named_strip_view,
            (640.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let (bx, by) = rt.find("tab-b").unwrap();
        rt.pointer_move(bx, by);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(
            rt.state.tab_hover,
            Some(("test-strip".into(), "tab-b".into()))
        );

        let b_rect = rt.presented("tab-b").unwrap().0;
        let c_rect = rt.presented("tab-c").unwrap().0;
        let gap_x = (b_rect[0] + b_rect[2] + c_rect[0]) * 0.5;
        let gap_y = b_rect[1] + b_rect[3] * 0.5;
        rt.pointer_move(gap_x, gap_y);
        rt.frame(0.0);
        assert_eq!(
            rt.state.tab_hover,
            Some(("test-strip".into(), "tab-b".into())),
            "crossing the 2pt gap between adjacent tabs must not reset tab_hover to None"
        );

        let (cx, cy) = rt.find("tab-c").unwrap();
        rt.pointer_move(cx, cy);
        rt.frame(0.0);
        assert_eq!(
            rt.state.tab_hover,
            Some(("test-strip".into(), "tab-c".into()))
        );

        rt.pointer_move(0.0, 0.0);
        rt.frame(0.0);
        assert_eq!(rt.state.tab_hover, None);
    }

    #[test]
    fn tabs_named_click_keeps_glyph_and_animates_smoothly() {
        let mut rt = Runtime::new(
            State::default(),
            named_strip_view,
            (640.0, 120.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let (bx, by) = rt.find("tab-b").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        rt.frame(0.08);
        assert!(
            rt.presented_pose("tab-b").unwrap().moving(),
            "clicking a tab must animate its expansion smoothly"
        );
        assert!(
            rt.presented_pose("tab-b-glyph").unwrap().moving(),
            "clicking a tab must keep its keyed glyph smoothly gliding"
        );
        rt.settle_all();
        rt.frame(0.0);
        rt.pointer_move(0.0, 0.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("tab-b").unwrap().0[2] > CLOSED_WIDTH + 10.0);
        assert!((rt.presented("tab-a").unwrap().0[2] - CLOSED_WIDTH).abs() < 0.5);
    }
}
