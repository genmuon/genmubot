//! A checkbox: a raised 28pt frame, the tick cell on the left split off by a hairline,
//! the words on the right. The whole frame takes the press. Without its words it is the tick
//! cell alone, flat: a raised plate round a lone 14pt box reads as a bump.
use super::*;

type Handler = std::rc::Rc<dyn Fn(&mut State)>;

/// The tick drawn inside the 14pt box: part of the control, not an icon beside words.
const TICK: f32 = 10.0;

pub struct Checkbox {
    checked: bool,
    mixed: bool,
    label: String,
    description: Option<String>,
    show_label: bool,
    disabled: bool,
    toggle: Option<Handler>,
}

/// The 14pt tick box on its own, for a row that draws its own words.
pub fn mark(k: &Kit, checked: bool) -> El {
    face(k, checked, false)
}

/// The box ticked, dashed for some of a set, or empty.
fn face(k: &Kit, checked: bool, mixed: bool) -> El {
    let accent = k.c.bg_accent;
    let mark = el()
        .key("control")
        .size(14.0, 14.0)
        .radius(crate::theme::radius::XS)
        .center();
    if checked || mixed {
        let glyph = if checked {
            k.glyph.check
        } else {
            &super::icons::MINUS
        };
        crate::theme::accent_edge(k, mark.fill(accent)).child(
            rune::icon(glyph, TICK)
                .color(k.c.submit_fg)
                .animated_changes()
                .transition(crate::view::motion::mark_enter()),
        )
    } else {
        let ring = if k.is_increased_contrast() { 1.0 } else { 0.7 };
        mark.fill(accent.alpha(0.1)).box_shadow(rune::Shadow {
            spread: 1.0,
            color: k.c.text_accent.alpha(ring),
            inset: true,
            ..Default::default()
        })
    }
}

impl Checkbox {
    pub fn new(checked: bool) -> Self {
        Self {
            checked,
            mixed: false,
            label: String::new(),
            description: None,
            show_label: true,
            disabled: false,
            toggle: None,
        }
    }
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }
    /// Only the tick cell; the row beside it already names the thing. `label` still names it.
    pub fn hide_label(mut self) -> Self {
        self.show_label = false;
        self
    }
    /// Some of what it stands for is ticked: a dash, and "mixed" to a reader. `checked` wins.
    pub fn mixed(mut self, some: bool) -> Self {
        self.mixed = some;
        self
    }
    pub fn description(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }
    pub fn disabled(mut self, off: bool) -> Self {
        self.disabled = off;
        self
    }
    pub fn on_toggle(mut self, f: impl Fn(&mut State) + 'static) -> Self {
        self.toggle = Some(std::rc::Rc::new(f));
        self
    }
    pub fn build(self, k: &Kit) -> El {
        let mark = face(k, self.checked, self.mixed);
        let corner = if self.show_label {
            crate::theme::radius::MD
        } else {
            crate::theme::radius::XS
        };
        let frame = if self.show_label {
            crate::theme::raise_on(k, row(), crate::theme::face_fill(k))
        } else {
            row()
        };
        let frame = if self.mixed && !self.checked {
            frame.checked_mixed()
        } else {
            frame.checked(self.checked)
        };
        let mut root = frame
            .role("checkbox")
            .label(self.label.clone())
            .focusable(!self.disabled)
            .disabled(self.disabled)
            .min_h(28.0)
            .radius(corner)
            .focus_halo(k, corner)
            .child(
                el().w(28.0)
                    .self_stretch()
                    .center()
                    .child(mark)
                    .a11y_hidden(),
            );
        if let Some(d) = &self.description {
            root = root.description(d.clone());
        }
        if self.show_label {
            let title = text(self.label)
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_base)
                .wrap_anywhere();
            let words = match self.description {
                Some(d) => super::titled_or_under(
                    title,
                    text(d)
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_muted)
                        .wrap_anywhere(),
                ),
                None => row()
                    .min_w(0.0)
                    .shrink()
                    .center_y()
                    .child(title.min_w(0.0).shrink()),
            }
            .px(10.0)
            .py(4.0);
            root = root
                .child(el().w(1.0).self_stretch().fill(crate::theme::separator(k)))
                .child(words.a11y_hidden());
        }
        if self.disabled {
            return root.opacity(0.45);
        }
        root = root.hover(crate::theme::hover_fill(k));
        match self.toggle {
            Some(f) => root.on_press(move |s: &mut State| f(s)),
            None => root,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_stands_beside_its_label_while_the_line_has_room() {
        let shown = |wide: f32| {
            let mut rt = rune::Runtime::new(
                State::default(),
                |_: &State, _| {
                    Checkbox::new(true)
                        .label("Weekly plan")
                        .description("Codex, today 18:00")
                        .build(&crate::theme::kit(false))
                        .w_full()
                },
                (wide, 200.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let all = rt.elements();
            ["Weekly plan", "Codex, today 18:00"].map(|words| {
                let found = all.iter().find(|e| e.text.as_deref() == Some(words));
                found.unwrap_or_else(|| panic!("{words}: {all:?}")).rect
            })
        };
        let [label, words] = shown(400.0);
        assert_eq!((label[1], label[3]), (words[1], words[3]));
        assert!(words[0] + words[2] > 380.0, "{words:?}");
        let [label, words] = shown(180.0);
        assert!(words[1] >= label[1] + label[3]);
    }
}
