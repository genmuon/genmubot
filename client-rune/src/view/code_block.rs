//! CodeBlock.css: a block with a narrow shelf on top for the language and a copy key, code at
//! 12 on 1.6, 8 by 10 inside. Standing alone it is raised; on a card or bubble it sinks.
use std::rc::Rc;
use std::sync::Arc;

use super::*;

type StateAction<S> = Rc<dyn Fn(&mut S)>;

pub(crate) use crate::content_host::CodePreviewKind;

/// Blocks strictly longer than this many lines offer a fold/expand control.
pub(crate) const COLLAPSE_THRESHOLD: usize = 20;
/// Number of leading lines shown while a long code block is collapsed.
pub(crate) const COLLAPSED_LINES: usize = 8;

/// Returns the offline rich preview kind supported for a fenced code block language, if any.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows", test)),
    allow(dead_code)
)]
pub(crate) fn preview_kind(language: &str) -> Option<CodePreviewKind> {
    match language.trim().to_ascii_lowercase().as_str() {
        "html" | "htm" => Some(CodePreviewKind::Html),
        "svg" => Some(CodePreviewKind::Svg),
        "mermaid" | "mmd" => Some(CodePreviewKind::Mermaid),
        "latex" | "tex" | "math" => Some(CodePreviewKind::Latex),
        _ => None,
    }
}

fn fnv1a_hash(source: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in source.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Deterministic compact key for a previewable code block.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn preview_key(source: &str) -> String {
    format!("preview:{:016x}", fnv1a_hash(source))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn preview_title(kind: CodePreviewKind) -> String {
    tr(match kind {
        CodePreviewKind::Html => "HTML 预览",
        CodePreviewKind::Svg => "SVG 预览",
        CodePreviewKind::Mermaid => "Mermaid 图表预览",
        CodePreviewKind::Latex => "LaTeX 公式预览",
    })
}

fn collapsed_preview(source: &str) -> String {
    source
        .lines()
        .take(COLLAPSED_LINES)
        .collect::<Vec<_>>()
        .join("\n")
}

// Markdown keeps this immutable template with its parsed segments. Each row can
// apply the current controls without copying or rescanning a folded source.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CodeBlock {
    id: String,
    pub(super) language: String,
    source: Arc<str>,
    hash: u64,
    lines: usize,
    copied: bool,
    sunken: bool,
    wrap: bool,
    collapsible: bool,
    collapsed: bool,
}

impl CodeBlock {
    /// Keyed `code-{id}`, its copy key `code-copy-{id}`.
    pub(crate) fn new(id: impl Into<String>, source: impl Into<Arc<str>>) -> Self {
        let source = source.into();
        Self {
            id: id.into(),
            language: String::new(),
            hash: fnv1a_hash(&source),
            lines: source.lines().count(),
            source,
            copied: false,
            sunken: false,
            wrap: false,
            collapsible: false,
            collapsed: false,
        }
    }
    pub(super) fn source(&self) -> &str {
        &self.source
    }

    pub(super) fn copy_key(&self) -> String {
        format!("code:{:016x}:{}", self.hash, self.source.len())
    }

    fn fold_key(&self) -> String {
        format!("fold:{:016x}", self.hash)
    }

    pub(super) fn markdown(&self, s: &State, k: &Kit) -> El {
        let held = self.source.clone();
        let collapsible = self.lines > COLLAPSE_THRESHOLD;
        let default_collapsed = collapsible && !s.developer;
        let collapsed = default_collapsed != s.collapsed_code.contains(&self.fold_key());
        self.clone()
            .copied(s.copied(&self.copy_key()))
            .wrap(s.code_wrap)
            .collapsible(collapsible, collapsed)
            .sunken()
            .build(k)
            .on_secondary_press(move |s: &mut State, at, tx| {
                let target = match super::context_menu::selection(tx) {
                    Some(text) => super::context_menu::Target::Text(text),
                    None => super::context_menu::Target::Code(held.to_string()),
                };
                super::context_menu::open(s, target, at)
            })
    }

    pub(crate) fn language(mut self, language: impl Into<String>) -> Self {
        self.language = language.into();
        self
    }
    pub(crate) fn copied(mut self, done: bool) -> Self {
        self.copied = done;
        self
    }
    /// On a card or a bubble: a well, not a second bump.
    pub(crate) fn sunken(mut self) -> Self {
        self.sunken = true;
        self
    }
    /// Soft-wrap long lines inside the block instead of scrolling horizontally.
    pub(crate) fn wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }
    /// Enables folding for long blocks (> [`COLLAPSE_THRESHOLD`] lines) and sets its current state.
    pub(crate) fn collapsible(mut self, collapsible: bool, collapsed: bool) -> Self {
        self.collapsible = collapsible;
        self.collapsed = collapsible && collapsed;
        self
    }
    /// Convenience setter to mark a long block collapsed or expanded.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        if collapsed {
            self.collapsible = true;
        }
        self
    }
    pub(crate) fn build(self, k: &Kit) -> El {
        let fold_id = self.fold_key();
        let copy_id = self.copy_key();
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let preview_action = preview_kind(&self.language).map(|kind| {
            let source = self.source.clone();
            let action: StateAction<State> = Rc::new(move |s: &mut State| {
                super::content::open(
                    s,
                    crate::content_host::Request::CodePreview {
                        kind,
                        source: source.to_string(),
                        title: preview_title(kind),
                    },
                );
            });
            action
        });
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let preview_action: Option<StateAction<State>> = None;
        self.build_impl(
            k,
            move |s: &mut State, code, tx| {
                s.mark_copied(&copy_id);
                tx.copy(code.to_owned());
                tx.wake_after(std::time::Duration::from_secs(2));
            },
            Some(Rc::new(|s: &mut State| {
                s.code_wrap = !s.code_wrap;
            })),
            Some(Rc::new(move |s: &mut State| {
                s.toggle_collapsed_code(fold_id.clone());
            })),
            preview_action,
        )
    }
    pub(crate) fn build_in<S: 'static>(
        self,
        k: &Kit,
        on_copy: impl Fn(&mut S, &str, &mut rune::Tx) + 'static,
    ) -> El {
        self.build_impl(k, on_copy, None, None, None)
    }
    fn build_impl<S: 'static>(
        self,
        k: &Kit,
        on_copy: impl Fn(&mut S, &str, &mut rune::Tx) + 'static,
        on_wrap: Option<StateAction<S>>,
        on_fold: Option<StateAction<S>>,
        on_preview: Option<StateAction<S>>,
    ) -> El {
        let clay = crate::theme::is_clay(k);
        let well = if clay {
            crate::theme::well_fill(k)
        } else {
            k.c.text_base.alpha(0.05)
        };
        let mono = mono(k);
        let ink = if clay { k.c.text_accent } else { k.c.text_weak };
        let copied = self.source.clone();
        let done = self.copied;
        let line_count = self.lines;
        let can_fold = self.collapsible && line_count > COLLAPSE_THRESHOLD;
        let is_collapsed = can_fold && self.collapsed;
        let lines_text = line_count.to_string();

        let fold_button = on_fold
            .as_ref()
            .filter(|_| can_fold && !is_collapsed)
            .map(|toggle| {
                let toggle = Rc::clone(toggle);
                bar_pill(
                    format!("code-fold-{}", self.id),
                    tr("收起"),
                    false,
                    clay,
                    ink,
                    k,
                )
                .on_press(move |s: &mut S| toggle(s))
            });

        let wrap_button = on_wrap.map(|toggle| {
            let label = tr(if self.wrap { "取消换行" } else { "换行" });
            bar_pill(
                format!("code-wrap-{}", self.id),
                label,
                self.wrap,
                clay,
                ink,
                k,
            )
            .on_press(move |s: &mut S| toggle(s))
        });

        let preview_button = on_preview.map(|open| {
            let label = tr("预览");
            bar_pill(
                format!("code-preview-{}", self.id),
                label,
                false,
                clay,
                ink,
                k,
            )
            .on_press(move |s: &mut S| open(s))
        });

        let bar = row()
            .min_h(24.0)
            .py(2.0)
            .pl(10.0)
            .pr(2.0)
            .gap(4.0)
            .center_y()
            .flex_wrap()
            .fill(well)
            .child(
                text(self.language)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .max_lines(1)
                    .truncate()
                    .grow(1.0),
            )
            .children(preview_button)
            .children(fold_button)
            .children(wrap_button)
            .child(
                row()
                    .key(format!("code-copy-{}", self.id))
                    .role("button")
                    .label(tr(if done { "已复制" } else { "复制代码" }))
                    .focusable(true)
                    .focus_halo(k, crate::theme::radius::PILL)
                    .min_h(20.0)
                    .px(6.0)
                    .py(1.0)
                    .gap(4.0)
                    .center_y()
                    .radius(crate::theme::radius::PILL)
                    // Clay: a ghost key in the clay ink, 700.
                    .fill(if clay {
                        Color::TRANSPARENT
                    } else {
                        k.c.text_base.alpha(0.07)
                    })
                    .hover(crate::theme::ghost_hover(k))
                    .press(k.c.pressed)
                    .child(
                        rune::icon(
                            if done {
                                &super::icons::CHECK
                            } else {
                                &super::icons::COPY
                            },
                            16.0,
                        )
                        .color(ink),
                    )
                    .child(
                        text(tr(if done { "已复制" } else { "复制" }))
                            .font(font(k, 12.0, if clay { 700.0 } else { 600.0 }))
                            .color(ink),
                    )
                    .on_press(move |s: &mut S, tx: &mut rune::Tx| on_copy(s, &copied, tx)),
            );

        let displayed = if is_collapsed {
            collapsed_preview(&self.source)
        } else {
            self.source.to_string()
        };
        let body = if self.wrap {
            let code = text(displayed)
                .font(mono)
                .color(k.c.text_base)
                .min_w(0.0)
                .grow(1.0)
                .wrap_anywhere()
                .selectable(true);
            row().w_full().min_w(0.0).px(10.0).py(8.0).child(code)
        } else {
            let code = text(displayed)
                .font(mono)
                .color(k.c.text_base)
                .selectable(true);
            row().min_w(0.0).scroll_x().px(10.0).py(8.0).child(code)
        };

        let footer = on_fold.filter(|_| is_collapsed).map(|toggle| {
            let label = genmubot_client_core::i18n::t("展开全部 {0} 行", &[&lines_text]);
            col()
                .w_full()
                .child(el().h(1.0).w_full().fill(crate::theme::separator(k)))
                .child(
                    row()
                        .key(format!("code-expand-{}", self.id))
                        .role("button")
                        .label(&label)
                        .focusable(true)
                        .focus_halo(k, crate::theme::radius::SM)
                        .w_full()
                        .min_h(24.0)
                        .px(10.0)
                        .py(3.0)
                        .center()
                        .fill(well)
                        .hover(crate::theme::ghost_hover(k))
                        .press(k.c.pressed)
                        .child(text(label).font(font(k, 12.0, 500.0)).color(ink))
                        .on_press(move |s: &mut S| toggle(s)),
                )
        });

        let shell = if self.sunken {
            col()
                .fill(well)
                // CodeBlock.css: no stroke, a faint inset lip, and the bar a shade deeper.
                .box_shadow(crate::theme::well_shade(k))
        } else {
            crate::theme::raise_on(k, col(), crate::theme::face_fill(k))
        };
        shell
            .key(format!("code-{}", self.id))
            .min_w(0.0)
            .radius(crate::theme::radius::MD)
            .clip_rounded(crate::theme::radius::MD)
            .child(if self.sunken {
                bar
            } else {
                bar.fill(crate::theme::well_fill(k))
            })
            // CodeBlock.css: the bar's 1px separator underneath (24pt in all).
            .child(el().h(1.0).w_full().fill(crate::theme::separator(k)))
            .child(body)
            .children(footer)
    }
}

fn bar_pill(key: String, label: String, active: bool, clay: bool, ink: Color, k: &Kit) -> El {
    let text_color = if active { k.c.text_accent } else { ink };
    let fill = if active {
        if clay {
            Color::TRANSPARENT
        } else {
            crate::theme::accent_wash(k, crate::theme::raised_fill(k))
        }
    } else if clay {
        Color::TRANSPARENT
    } else {
        k.c.text_base.alpha(0.07)
    };
    row()
        .key(key)
        .role("button")
        .label(&label)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .min_h(20.0)
        .px(6.0)
        .py(1.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .fill(fill)
        .hover(crate::theme::ghost_hover(k))
        .press(k.c.pressed)
        .child(
            text(label)
                .font(font(k, 12.0, if clay { 700.0 } else { 600.0 }))
                .color(text_color),
        )
}

/// Code is 12 on 1.6 wherever it sits.
pub(crate) fn mono(k: &Kit) -> rune::TextStyle {
    font(k, 12.0, 400.0).mono().lh(line(k, 12.0 * 1.6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn sample_lines(n: usize) -> String {
        (1..=n)
            .map(|i| format!("let line_{i} = \"value_{i}\";"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("expected key {key} to exist"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn code_block_wrap_toggle_flips_state_and_updates_label() {
        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                let source = "let very_long_line = 1234567890;".repeat(6);
                CodeBlock::new("0", source)
                    .language("rust")
                    .wrap(s.code_wrap)
                    .build(&k)
            },
            (480.0, 260.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(!rt.state.code_wrap);
        assert!(rt.find("code-wrap-0").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("换行"))
        );

        click(&mut rt, "code-wrap-0");
        assert!(rt.state.code_wrap);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("取消换行"))
        );

        click(&mut rt, "code-wrap-0");
        assert!(!rt.state.code_wrap);
    }

    #[test]
    fn long_code_block_collapses_expands_and_copies_full_source() {
        let expected_source = sample_lines(25);
        let key = format!("fold:{:016x}", fnv1a_hash(&expected_source));
        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                let source = sample_lines(25);
                let code = CodeBlock::new("0", source.clone());
                let fold_id = code.fold_key();
                let copied = s.copied(&code.copy_key());
                code.language("rust")
                    .copied(copied)
                    .wrap(s.code_wrap)
                    .collapsible(
                        source.lines().count() > COLLAPSE_THRESHOLD,
                        s.collapsed_code.contains(&fold_id),
                    )
                    .build(&k)
            },
            (520.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("code-fold-0").is_some());
        assert!(rt.find("code-expand-0").is_none());
        assert!(
            rt.elements()
                .iter()
                .filter_map(|e| e.text.as_deref())
                .any(|t| t.contains("line_25"))
        );

        // Collapse via top bar button; collapsed state shows only the footer expand bar.
        click(&mut rt, "code-fold-0");
        assert!(rt.state.collapsed_code.contains(&key));
        assert!(rt.find("code-fold-0").is_none());
        assert!(rt.find("code-expand-0").is_some());
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t.contains("line_8")));
        assert!(!texts.iter().any(|t| t.contains("line_9")));
        assert!(!texts.iter().any(|t| t.contains("line_25")));
        assert!(texts.iter().any(|t| t == "展开全部 25 行"));

        // Copying while collapsed still marks the full source copied.
        click(&mut rt, "code-copy-0");
        assert!(rt.state.copied(&format!(
            "code:{:016x}:{}",
            fnv1a_hash(&expected_source),
            expected_source.len()
        )));

        // Expand via the clickable footer.
        click(&mut rt, "code-expand-0");
        assert!(!rt.state.collapsed_code.contains(&key));
        assert!(rt.find("code-expand-0").is_none());
        assert!(
            rt.elements()
                .iter()
                .filter_map(|e| e.text.as_deref())
                .any(|t| t.contains("line_25"))
        );
    }

    #[test]
    fn short_code_block_never_shows_fold_controls() {
        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                CodeBlock::new("0", sample_lines(COLLAPSE_THRESHOLD))
                    .wrap(s.code_wrap)
                    .collapsible(true, false)
                    .build(&k)
            },
            (520.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("code-copy-0").is_some());
        assert!(rt.find("code-wrap-0").is_some());
        assert!(rt.find("code-fold-0").is_none());
        assert!(rt.find("code-expand-0").is_none());
    }

    #[test]
    fn build_in_stays_compatible_for_non_state_callers() {
        let mut rt = Runtime::new(
            (),
            |_, _| {
                let k = crate::theme::kit(false);
                CodeBlock::new("1", sample_lines(25))
                    .language("rs")
                    .collapsed(true)
                    .sunken()
                    .build_in(&k, |_: &mut (), _, _| {})
            },
            (480.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("code-copy-1").is_some());
        assert!(rt.find("code-wrap-1").is_none());
        assert!(rt.find("code-fold-1").is_none());
        assert!(rt.find("code-expand-1").is_none());
        assert!(
            !rt.elements()
                .iter()
                .filter_map(|e| e.text.as_deref())
                .any(|t| t.contains("line_25"))
        );
    }

    #[test]
    fn collapsed_code_is_bounded_and_clears_on_chat_reset() {
        let mut s = State::default();
        for i in 0..300 {
            s.toggle_collapsed_code(CodeBlock::new("0", format!("snippet-{i}")).fold_key());
        }
        assert_eq!(s.collapsed_code.len(), State::MAX_COLLAPSED_CODE);

        // Toggling an existing collapsed block removes it.
        let existing = s.collapsed_code.iter().next().cloned().unwrap();
        s.toggle_collapsed_code(existing.clone());
        assert!(!s.collapsed_code.contains(&existing));
        assert_eq!(s.collapsed_code.len(), State::MAX_COLLAPSED_CODE - 1);

        // Switching chats / resetting chat read clears collapsed blocks.
        s.reset_chat_read();
        assert!(s.collapsed_code.is_empty());
    }

    #[test]
    fn preview_kind_matches_supported_languages_case_insensitively() {
        for (lang, expected) in [
            ("html", Some(CodePreviewKind::Html)),
            ("HTM", Some(CodePreviewKind::Html)),
            (" Html ", Some(CodePreviewKind::Html)),
            ("svg", Some(CodePreviewKind::Svg)),
            ("SVG", Some(CodePreviewKind::Svg)),
            ("mermaid", Some(CodePreviewKind::Mermaid)),
            ("MMD", Some(CodePreviewKind::Mermaid)),
            ("latex", Some(CodePreviewKind::Latex)),
            ("TeX", Some(CodePreviewKind::Latex)),
            ("math", Some(CodePreviewKind::Latex)),
            ("rust", None),
            ("python", None),
            ("json", None),
            ("", None),
        ] {
            assert_eq!(preview_kind(lang), expected, "language: {lang}");
        }
        assert!(preview_key("<h1>hi</h1>").starts_with("preview:"));
        assert_eq!(preview_key("abc"), preview_key("abc"));
        assert_ne!(preview_key("abc"), preview_key("def"));
    }

    #[test]
    fn preview_pill_opens_code_preview_for_supported_languages_only() {
        let mut rt = Runtime::new(
            State::default(),
            |_, _| {
                let k = crate::theme::kit(false);
                col()
                    .gap(8.0)
                    .child(
                        CodeBlock::new("m0", "flowchart TD\nA --> B")
                            .language("mermaid")
                            .build(&k),
                    )
                    .child(
                        CodeBlock::new("r0", "fn main() {}")
                            .language("rust")
                            .build(&k),
                    )
            },
            (520.0, 360.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("code-preview-r0").is_none());

        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            assert!(rt.find("code-preview-m0").is_some());
            click(&mut rt, "code-preview-m0");
            assert_eq!(rt.state.panel.as_deref(), Some("content"));
            assert_eq!(
                rt.state.content,
                Some(crate::content_host::Request::CodePreview {
                    kind: CodePreviewKind::Mermaid,
                    source: "flowchart TD\nA --> B".into(),
                    title: tr("Mermaid 图表预览"),
                })
            );
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            assert!(rt.find("code-preview-m0").is_none());
        }
    }
}
