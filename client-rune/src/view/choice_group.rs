//! A choice group: two to five options on a sunken track, the chosen one tinted glass in the
//! theme's colour. Radios (or checkboxes with `multiple`); arrow keys move among them.
use super::*;

type Handler = std::rc::Rc<dyn Fn(&mut State)>;

/// The raised key an answer's number stands on, as tall as the answer's first line.
pub(super) const NUMBER_KEY: f32 = 22.0;
/// An answer on a key of its own (`apart`): its least height, the room at its sides and the gap
/// after its number. A row the caller adds to the list takes the same.
pub(super) const ANSWER_ROW: f32 = 44.0;
pub(super) const ANSWER_SIDE: f32 = 14.0;
pub(super) const ANSWER_GAP: f32 = 10.0;

pub struct Choice {
    key: String,
    label: String,
    /// A small badge after the label (the annual discount).
    tag: Option<El>,
    selected: bool,
    /// This one alone cannot be chosen.
    disabled: bool,
    press: Handler,
}

impl Choice {
    pub fn new(
        key: impl Into<String>,
        label: impl Into<String>,
        selected: bool,
        press: impl Fn(&mut State) + 'static,
    ) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            tag: None,
            selected,
            disabled: false,
            press: std::rc::Rc::new(press),
        }
    }
    pub fn tag(mut self, tag: El) -> Self {
        self.tag = Some(tag);
        self
    }
    pub fn disabled(mut self, off: bool) -> Self {
        self.disabled = off;
        self
    }
}

pub struct ChoiceGroup {
    key: String,
    label: String,
    multiple: bool,
    columns: bool,
    fit_row: bool,
    apart: bool,
    disabled: bool,
    keeps_focus: bool,
    choices: Vec<Choice>,
}

impl ChoiceGroup {
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            multiple: false,
            columns: false,
            fit_row: false,
            apart: false,
            disabled: false,
            keeps_focus: false,
            choices: Vec::new(),
        }
    }
    pub fn multiple(mut self, on: bool) -> Self {
        self.multiple = on;
        self
    }
    /// The options side by side in equal shares of the width, a capsule track (engines).
    pub fn columns(mut self) -> Self {
        self.columns = true;
        self.fit_row = false;
        self
    }
    /// Side-by-side capsule track where each option takes its label's natural width so longer
    /// translations never clip or spill past the track, scrolling sideways on narrow viewports.
    pub fn fit_row(mut self) -> Self {
        self.fit_row = true;
        self.columns = false;
        self
    }
    pub fn disabled(mut self, off: bool) -> Self {
        self.disabled = off;
        self
    }
    /// Whether a press leaves the focus where it is, in a message being typed.
    pub fn keeps_focus(mut self, on: bool) -> Self {
        self.keeps_focus = on;
        self
    }
    pub fn choice(mut self, choice: Choice) -> Self {
        self.choices.push(choice);
        self
    }
    /// Each choice on a key of its own, numbered: answers to a question are sentences to weigh
    /// and to refer to, not the settings of one control.
    pub fn apart(mut self) -> Self {
        self.apart = true;
        self
    }
    pub fn build(self, k: &Kit) -> El {
        let columns = self.columns;
        let fit_row = self.fit_row;
        let capsule = columns || fit_row;
        let apart = self.apart && !capsule;
        let option_corner = if apart {
            crate::theme::radius::MD
        } else if capsule {
            crate::theme::radius::PILL
        } else {
            crate::theme::radius::SM
        };
        let track = if fit_row {
            row().shrink().min_w(0.0).scroll_x()
        } else if columns {
            col().equal_columns(self.choices.len().max(1)).w_full()
        } else {
            col().w_full()
        };
        let mut track = track
            .key(self.key.as_str())
            .role(if self.multiple { "group" } else { "radiogroup" })
            .label(self.label)
            .focus_group()
            .gap(if apart {
                8.0
            } else if capsule {
                2.0
            } else {
                0.5
            });
        if !apart {
            track = track
                .padding(2.0)
                .radius(if capsule {
                    crate::theme::radius::PILL
                } else {
                    crate::theme::radius::MD
                })
                .fill(crate::theme::well_fill(k))
                .box_shadow(crate::theme::well_shade(k));
        }
        // A Bot that numbered its answers itself is not numbered again.
        let numbered = apart
            && self.choices.len() > 1
            && !self.choices.iter().enumerate().all(|(i, choice)| {
                let rest = choice.label.strip_prefix(&(i + 1).to_string());
                rest.is_some_and(|rest| rest.starts_with(['.', ')', ':', '、', '）', '．', '：']))
            });
        for (index, choice) in self.choices.into_iter().enumerate() {
            if !capsule && !apart && index > 0 {
                track = track.child(crate::theme::hairline(k).a11y_hidden());
            }
            let selected = choice.selected;
            let disabled = self.disabled || choice.disabled;
            let label_text = text(choice.label.clone())
                // An answer is read as the reply around it is, on a line as tall as its number.
                .font(if apart {
                    font(k, 15.0, 400.0).lh(crate::theme::line(k, NUMBER_KEY))
                } else {
                    font(k, 13.0, 500.0)
                })
                .color(if selected {
                    k.c.text_accent
                } else {
                    k.c.text_base
                })
                .a11y_hidden();
            let label_text = if fit_row {
                label_text.max_lines(1)
            } else if capsule {
                label_text.wrap_anywhere().min_w(0.0)
            } else {
                label_text.wrap_anywhere().shrink()
            };
            let label_text = if numbered {
                // The number's key is the tick box of a multiple choice as well. Chosen, its face
                // takes the theme's colour and the figure the ink that reads on it.
                let number = text((index + 1).to_string())
                    .font(crate::theme::tnum(font(k, 13.0, 600.0)))
                    .color(if selected {
                        k.c.submit_fg
                    } else {
                        k.c.text_base
                    });
                let number = crate::theme::mark_tile_lit(k, NUMBER_KEY, number, selected);
                row()
                    .gap(ANSWER_GAP)
                    .items_start()
                    .min_w(0.0)
                    .shrink()
                    .child(number)
                    .child(label_text)
            } else {
                label_text
            };
            let mut option = col()
                .key(&choice.key)
                .role(if self.multiple { "checkbox" } else { "radio" })
                .label(choice.label)
                .checked(selected)
                .focusable(!disabled)
                .preserve_focus_on_press(self.keeps_focus)
                .focus_selected(selected)
                .disabled(disabled)
                .min_w(if fit_row { 44.0 } else { 0.0 })
                .min_h(if apart { ANSWER_ROW } else { 32.0 })
                .px(if fit_row {
                    7.0
                } else if columns {
                    4.0
                } else if apart {
                    ANSWER_SIDE
                } else {
                    10.0
                })
                .py(if apart { 11.0 } else { 4.0 })
                .justify_center()
                .focus_halo(k, option_corner)
                .child({
                    // An empty checkbox makes multiple selection discoverable before the first tap;
                    // pin it to the first line so wrapped multi-line options stay aligned. Numbered
                    // answers are ticked on their numbers instead.
                    let with_mark = self.multiple && !capsule && !numbered;
                    let line = row().gap(if with_mark { 8.0 } else { 6.0 });
                    let line = if with_mark {
                        line.items_start()
                    } else {
                        line.center_y()
                    };
                    line.children(with_mark.then(|| {
                        super::checkbox::mark(k, selected)
                            .mt(crate::theme::line(k, 2.0))
                            .a11y_hidden()
                    }))
                    .child(label_text)
                    .children(choice.tag)
                });
            if capsule {
                option = option.items_center();
            } else if apart {
                option = option
                    .radius(option_corner)
                    .fill(crate::theme::inset_fill(k));
            }
            let can_lift = capsule && !self.multiple && !disabled;
            let lifted = can_lift && super::lens::lifted(&choice.key);
            if selected && self.multiple {
                option = crate::theme::chosen(k, option);
            } else if selected && !lifted {
                option = option.paint_order(-1).child(super::motion::selection(
                    crate::theme::chosen(k, el()),
                    &self.key,
                    option_corner,
                ));
            } else if !selected && !disabled && !lifted {
                option = option
                    .hover(crate::theme::hover_fill(k))
                    .press(k.c.text_base.alpha(0.05));
            }
            option = if disabled {
                option.opacity(0.45).on_press(|_: &mut State| {})
            } else if can_lift {
                super::tabs::held(
                    &self.key,
                    &choice.key,
                    false,
                    move |s| (choice.press)(s),
                    |choose| option.on_press(move |s: &mut State| choose(s)),
                )
            } else {
                let press = choice.press;
                option.on_press(move |s: &mut State| press(s))
            };
            track = track.child(option);
        }
        track
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn group(multiple: bool) -> El {
        ChoiceGroup::new("group", "group")
            .multiple(multiple)
            .choice(Choice::new("group-a", "A", true, |_| {}))
            .choice(Choice::new("group-b", "B", false, |_| {}))
            .build(&crate::theme::kit(false))
    }

    #[test]
    fn choice_shape_matches_its_track_in_both_directions() {
        use crate::theme::radius::{MD, PILL, SM};
        for (group, outer, inner) in [
            (ChoiceGroup::new("list", "list"), MD, SM),
            (ChoiceGroup::new("row", "row").fit_row(), PILL, PILL),
            (ChoiceGroup::new("grid", "grid").columns(), PILL, PILL),
        ] {
            let track = group
                .choice(Choice::new("a", "A", true, |_| {}))
                .build(&crate::theme::kit(false));
            assert_eq!(track.vis.radii(), [outer; 4]);
            let item = &track.children[0];
            assert_eq!(item.vis.radii(), [inner; 4]);
            assert_eq!(item.children.last().unwrap().vis.radii(), [inner; 4]);
        }
    }

    #[test]
    fn only_stacked_choices_get_a_line_between_options() {
        let mut rt = Runtime::new(
            State::default(),
            |s, cx| {
                super::super::lens::begin(s, cx.window_key());
                let choices = |key: &str| {
                    ChoiceGroup::new(key, key)
                        .choice(Choice::new(format!("{key}-a"), "A", true, |_| {}))
                        .choice(Choice::new(format!("{key}-b"), "B", false, |_| {}))
                };
                let kit = crate::theme::kit(false);
                col()
                    .w_full()
                    .child(choices("list").build(&kit))
                    .child(choices("columns").columns().build(&kit))
                    .child(choices("inline").fit_row().build(&kit))
                    .child(choices("multiple").multiple(true).fit_row().build(&kit))
                    .child(choices("off").disabled(true).columns().build(&kit))
                    .children(super::super::lens::glass(s, &kit, [0.; 2], 1.))
            },
            (300.0, 320.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let lines: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.rect[3] == 1.0 && e.rect[2] > 100.0 && e.fill.a > 0.0)
            .collect();
        assert_eq!(lines.len(), 1);
        let [_, y, _, h] = rt.presented("list-a").unwrap().0;
        let [_, next, _, _] = rt.presented("list-b").unwrap().0;
        assert!(lines[0].rect[1] >= y + h && lines[0].rect[1] < next);
        for (name, lifts) in [
            ("list", false),
            ("multiple", false),
            ("off", false),
            ("columns", true),
            ("inline", true),
        ] {
            rt.settle_all();
            rt.frame(0.);
            let (x, y) = rt.find(&format!("{name}-a")).unwrap();
            rt.pointer_down(x, y);
            rt.frame(0.);
            assert_eq!(rt.find("tab-lens").is_some(), lifts, "{name}");
            rt.pointer_up(x, y);
            rt.frame(0.);
        }
    }

    #[test]
    fn separate_choices_are_numbered_unless_the_bot_did_it() {
        let shown = |labels: [&'static str; 2]| {
            let mut rt = Runtime::new(
                labels,
                |[a, b]: &[&str; 2], _| {
                    ChoiceGroup::new("group", "group")
                        .apart()
                        .choice(Choice::new("a", *a, false, |_| {}))
                        .choice(Choice::new("b", *b, false, |_| {}))
                        .build(&crate::theme::kit(false))
                },
                (300.0, 200.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let all = rt.elements().into_iter();
            all.filter_map(|e| e.text).collect::<Vec<_>>()
        };
        assert_eq!(shown(["Wait", "80 a day"]), ["1", "Wait", "2", "80 a day"]);
        assert_eq!(shown(["1. Wait", "2. Go"]), ["1. Wait", "2. Go"]);
    }

    #[test]
    fn a_checkbox_group_ticks_its_chosen_options_and_a_radio_group_does_not() {
        // Elements under each option, and the ticks among them.
        let count = |view: fn(&State, &mut rune::Cx<State>) -> El| {
            let mut rt = Runtime::new(State::default(), view, (300.0, 200.0), Env::new(false, 1.0));
            rt.frame(0.0);
            let elements = rt.elements();
            let under = |key: &str| {
                let key = format!("/{key}/");
                let all: Vec<_> = elements.iter().filter(|e| e.path.contains(&key)).collect();
                let ticks = all.iter().filter(|e| e.role == "icon").count();
                let faces = all
                    .iter()
                    .filter(|e| e.key.as_deref() == Some("selection-group"))
                    .count();
                let mark = all
                    .iter()
                    .find(|e| e.key.as_deref() == Some("control"))
                    .map(|e| (e.rect[0], e.rect[2]));
                (mark, ticks, faces)
            };
            (under("group-a"), under("group-b"))
        };
        let (chosen, other) = count(|_, _| group(true));
        // Same layout either way: the unchosen option keeps the tick's slot.
        assert_eq!(chosen.0, other.0);
        assert!(chosen.0.is_some());
        assert_eq!((chosen.1, other.1), (1, 0));
        assert_eq!((chosen.2, other.2), (0, 0));
        let (chosen, other) = count(|_, _| group(false));
        // The moving background belongs only to the selected radio.
        assert_eq!((chosen.0, other.0), (None, None));
        assert_eq!((chosen.1, other.1), (0, 0));
        assert_eq!((chosen.2, other.2), (1, 0));
    }

    #[test]
    fn apart_multiple_choices_are_ticked_on_their_numbers() {
        const LONG: &str =
            "Automatische Synchronisierung fuer alle freigegebenen Teamkalender aktivieren";
        let kit = crate::theme::kit(false);
        let mut rt = Runtime::new(
            State::default(),
            |_, _| {
                ChoiceGroup::new("multi-apart", "multi-apart")
                    .apart()
                    .multiple(true)
                    .choice(Choice::new("opt-1", "Kurz", true, |_| {}))
                    .choice(Choice::new("opt-2", LONG, false, |_| {}))
                    .build(&crate::theme::kit(false))
            },
            (220.0, 240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        let texts: Vec<_> = elements.iter().filter_map(|e| e.text.as_deref()).collect();
        assert_eq!(texts, ["1", "Kurz", "2", LONG]);
        // No tick box beside the number: the number is it.
        assert!(elements.iter().all(|e| e.key.as_deref() != Some("control")));

        let number = |opt: &str, figure: &str| {
            let opt_rect = rt.presented(opt).unwrap().0;
            let prefix = format!("/{opt}/");
            let e = elements
                .iter()
                .find(|e| e.path.contains(&prefix) && e.text.as_deref() == Some(figure))
                .expect("number");
            (e.rect[1] - opt_rect[1], opt_rect[3], e.text_color)
        };
        let (off_short, h_short, chosen) = number("opt-1", "1");
        let (off_long, h_long, plain) = number("opt-2", "2");
        // Chosen, the figure is in the ink that reads on the theme's colour.
        assert_eq!(chosen, Some(kit.c.submit_fg));
        assert_eq!(plain, Some(kit.c.text_base));
        assert!(
            h_long > h_short + 12.0,
            "second option should wrap: {h_short} vs {h_long}"
        );
        assert!(
            (off_short - off_long).abs() <= 1.0,
            "the number stays on the first line: {off_short} vs {off_long}"
        );
    }
}
