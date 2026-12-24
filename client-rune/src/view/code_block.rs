//! CodeBlock.css: a block with a narrow shelf on top for the language and a copy key, code at
//! 12 on 1.6, 8 by 10 inside. Standing alone it is raised; on a card or bubble it sinks.
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rune::ColorSpan;
use rune_kit::syntax::{Highlighter, SyntaxTheme};

use super::*;

type StateAction<S> = Rc<dyn Fn(&mut S)>;

/// Larger sources stay plain: they are coloured on the UI thread.
const MAX_HIGHLIGHT_BYTES: usize = 64 * 1024;
const SYNTAX_THEME_CACHE_CAP: usize = 8;
const DIFF_SPAN_CACHE_CAP: usize = 64;
const DIFF_SPAN_CACHE_MAX_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SyntaxThemeKey {
    dark: bool,
    bg_base: [u32; 4],
    bg_deep: [u32; 4],
    layer_01: [u32; 4],
    text_base: [u32; 4],
    text_muted: [u32; 4],
    text_faint: [u32; 4],
    text_contrast: [u32; 4],
    added: [u32; 4],
    removed: [u32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DiffSpanKey {
    source_hash: u64,
    source_len: usize,
    muted: [u32; 4],
    added: [u32; 4],
    removed: [u32; 4],
}

#[inline]
fn color_bits(c: Color) -> [u32; 4] {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

type DiffSpanEntry = (Arc<str>, Rc<[ColorSpan]>);

thread_local! {
    static SYNTAX_THEME_CACHE: RefCell<Vec<(SyntaxThemeKey, SyntaxTheme)>> =
        const { RefCell::new(Vec::new()) };
    static DIFF_SPAN_CACHE: RefCell<BoundedCache<DiffSpanKey, DiffSpanEntry>> =
        RefCell::new(BoundedCache::new(DIFF_SPAN_CACHE_CAP, DIFF_SPAN_CACHE_MAX_BYTES));
}

/// Drops the code kept for drawing. rune-kit's own span caches can only be trimmed.
pub(super) fn clear_cache() {
    DIFF_SPAN_CACHE.with(|cache| cache.borrow_mut().clear());
    rune_kit::syntax::trim_unused();
}

fn cached_syntax_theme(k: &Kit) -> SyntaxTheme {
    let key = SyntaxThemeKey {
        dark: k.dark,
        bg_base: color_bits(k.c.bg_base),
        bg_deep: color_bits(k.c.bg_deep),
        layer_01: color_bits(k.c.layer_01),
        text_base: color_bits(k.c.text_base),
        text_muted: color_bits(k.c.text_muted),
        text_faint: color_bits(k.c.text_faint),
        text_contrast: color_bits(k.c.text_contrast),
        added: color_bits(k.role_color(rune_kit::TextRole::Added)),
        removed: color_bits(k.role_color(rune_kit::TextRole::Removed)),
    };
    SYNTAX_THEME_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((_, theme)) = cache.iter().find(|(cached, _)| *cached == key) {
            return *theme;
        }
        let theme = SyntaxTheme::from_kit(k);
        if cache.len() >= SYNTAX_THEME_CACHE_CAP {
            cache.remove(0);
        }
        cache.push((key, theme));
        theme
    })
}

fn lang_token(raw: &str) -> &str {
    let token = raw
        .trim()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '{' | ':'))
        .next()
        .unwrap_or("");
    if token.eq_ignore_ascii_case("python3") {
        "python"
    } else if token.eq_ignore_ascii_case("sqlite")
        || token.eq_ignore_ascii_case("postgres")
        || token.eq_ignore_ascii_case("postgresql")
        || token.eq_ignore_ascii_case("mysql")
    {
        "sql"
    } else {
        token
    }
}

/// Highlights unified diff lines while keeping file headers muted and hunk edits colored.
fn highlight_diff(source: &str, muted: Color, added: Color, removed: Color) -> Vec<ColorSpan> {
    let (mut out, mut at, mut in_hunk) = (Vec::new(), 0usize, false);
    for line in source.split_inclusive('\n') {
        let end = at + line.trim_end().len();
        let ink = if line.starts_with("diff --git ")
            || line.starts_with("diff ")
            || line.starts_with("Index: ")
        {
            in_hunk = false;
            Some(muted)
        } else if line.starts_with("@@ ") {
            in_hunk = true;
            Some(muted)
        } else if !in_hunk
            && (line.starts_with("--- ")
                || line.starts_with("+++ ")
                || line.starts_with("---\t")
                || line.starts_with("+++\t")
                || line.starts_with("index "))
        {
            Some(muted)
        } else if line.starts_with('+') {
            Some(added)
        } else if line.starts_with('-') {
            Some(removed)
        } else {
            None
        };
        if let Some(ink) = ink
            && at < end
            && let (Ok(start), Ok(stop)) = (u32::try_from(at), u32::try_from(end))
        {
            out.push(ColorSpan::new(start, stop, ink));
        }
        at += line.len();
    }
    out
}

fn highlight_diff_cached(source: &str, k: &Kit, streaming: bool) -> Rc<[ColorSpan]> {
    let muted = k.c.text_muted;
    let added = k.c.success.fg;
    let removed = crate::theme::danger(k);
    if streaming {
        return highlight_diff(source, muted, added, removed).into();
    }
    let (source_hash, source_len) = str_cache_key(source);
    let key = DiffSpanKey {
        source_hash,
        source_len,
        muted: color_bits(muted),
        added: color_bits(added),
        removed: color_bits(removed),
    };
    DIFF_SPAN_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((cached, spans)) = cache.get(&key)
            && cached.as_ref() == source
        {
            return Rc::clone(spans);
        }
        let spans: Rc<[ColorSpan]> = highlight_diff(source, muted, added, removed).into();
        let bytes = source.len() + spans.len() * std::mem::size_of::<ColorSpan>();
        cache.insert(key, (Arc::from(source), Rc::clone(&spans)), bytes);
        spans
    })
}

fn highlight_color_spans(
    language: &str,
    source: &str,
    k: &Kit,
    streaming: bool,
) -> Rc<[ColorSpan]> {
    if source.is_empty() || source.len() > MAX_HIGHLIGHT_BYTES {
        return Rc::from([]);
    }
    let lang = lang_token(language);
    if lang.is_empty() {
        return Rc::from([]);
    }
    if lang.eq_ignore_ascii_case("diff") || lang.eq_ignore_ascii_case("patch") {
        return highlight_diff_cached(source, k, streaming);
    }
    // Labels like `prompt` or `email` hold prose, whose words must not be coloured as code.
    if rune_highlights::Lang::from_name(lang).is_none_or(|l| l == rune_highlights::Lang::PLAIN) {
        return Rc::from([]);
    }
    let theme = cached_syntax_theme(k);
    let hi = Highlighter::builtin();
    if streaming {
        hi.color_spans_streaming(Some(lang), source, &theme, 0)
            .unwrap_or_else(|| Rc::from([]))
    } else {
        hi.shared_color_spans(Some(lang), source, &theme, 0)
            .unwrap_or_else(|| Rc::from([]))
    }
}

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

/// Deterministic compact key for a previewable code block.
#[cfg(test)]
pub(crate) fn preview_key(source: &str) -> String {
    format!("preview:{:016x}", crate::fnv1a_64(source.as_bytes()))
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
    /// Its longest line in cells of the mono face; a CJK character takes two.
    cells: usize,
    /// In a list item: it starts under the item's words.
    inset: bool,
    /// Every line fits without scrolling, so there is nothing to wrap.
    fits: bool,
    /// The reply the block is in. Its fold and copy keys then name the reply and the block's
    /// place in it, not its text, which grows while the reply streams.
    scope: Option<String>,
    copied: bool,
    sunken: bool,
    wrap: bool,
    collapsible: bool,
    collapsed: bool,
    streaming: bool,
}

impl CodeBlock {
    /// Keyed `code-{id}`, its copy key `code-copy-{id}`.
    pub(crate) fn new(id: impl Into<String>, source: impl Into<Arc<str>>) -> Self {
        let source = source.into();
        Self {
            id: id.into(),
            language: String::new(),
            hash: crate::fnv1a_64(source.as_bytes()),
            lines: source.lines().count(),
            cells: source
                .lines()
                .map(|line| {
                    line.chars()
                        .map(|c| match c {
                            '\t' => 4,
                            c if c < '\u{2e80}' => 1,
                            _ => 2,
                        })
                        .sum()
                })
                .max()
                .unwrap_or(0),
            inset: false,
            fits: false,
            source,
            scope: None,
            copied: false,
            sunken: false,
            wrap: false,
            collapsible: false,
            collapsed: false,
            streaming: false,
        }
    }
    pub(super) fn inset(mut self, inset: bool) -> Self {
        self.inset = inset;
        self
    }
    pub(super) fn source(&self) -> &str {
        &self.source
    }

    pub(super) fn copy_key(&self) -> String {
        match &self.scope {
            Some(scope) => format!("code:{scope}:{}", self.id),
            None => format!("code:{:016x}:{}", self.hash, self.source.len()),
        }
    }

    fn fold_key(&self) -> String {
        match &self.scope {
            Some(scope) => format!("fold:{scope}:{}", self.id),
            None => format!("fold:{:016x}", self.hash),
        }
    }

    /// `message_key` names the reply the block is in, so a fold or copy holds as it streams.
    pub(super) fn markdown(
        &self,
        s: &State,
        k: &Kit,
        message_key: Option<&str>,
        streaming: bool,
        room: f32,
    ) -> El {
        // A list's step at a reply's size.
        let step = if self.inset { 21.0 } else { 0.0 };
        let fits = if room <= 0.0 {
            true
        } else {
            let cell = rune::text::measure("0", &[], mono(k), None).0;
            let available = (room - step - 20.0).max(0.0);
            self.cells as f32 * cell <= available
        };
        let block = Self {
            scope: message_key.map(str::to_owned),
            fits,
            streaming,
            ..self.clone()
        };
        let held = self.source.clone();
        let fold_id = block.fold_key();
        let open_key = format!("{fold_id}:open");
        let closed_key = format!("{fold_id}:closed");
        let collapsible = self.lines > COLLAPSE_THRESHOLD;
        let collapsed = if !collapsible {
            false
        } else if s.collapsed_code.contains(&closed_key) {
            true
        } else if s.collapsed_code.contains(&open_key) {
            false
        } else if s.collapsed_code.contains(&fold_id) {
            s.developer
        } else {
            !streaming && !s.developer
        };
        let copied = s.copied(&block.copy_key());
        let next_collapsed = !collapsed;
        let on_fold: StateAction<State> = Rc::new(move |s: &mut State| {
            let settled_default = !s.developer;
            if !streaming && next_collapsed == settled_default {
                s.collapsed_code.remove(&open_key);
                s.collapsed_code.remove(&closed_key);
                s.collapsed_code.remove(&fold_id);
            } else {
                s.set_collapsed_code_override(&fold_id, next_collapsed);
            }
        });
        block
            .copied(copied)
            .wrap(s.code_wrap)
            .collapsible(collapsible, collapsed)
            .sunken()
            .build_with_fold(k, on_fold)
            .ml(step)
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
    #[cfg(test)]
    pub(crate) fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        if collapsed {
            self.collapsible = true;
        }
        self
    }
    #[cfg(test)]
    pub(crate) fn build(self, k: &Kit) -> El {
        let fold_id = self.fold_key();
        self.build_with_fold(
            k,
            Rc::new(move |s: &mut State| {
                s.toggle_collapsed_code(fold_id.clone());
            }),
        )
    }
    fn build_with_fold(self, k: &Kit, on_fold: StateAction<State>) -> El {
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
            Some(on_fold),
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
        } else if self.sunken {
            crate::theme::inset_fill(k)
        } else {
            k.c.text_base.alpha(0.05)
        };
        let mono = mono(k);
        let ink = k.c.text_weak;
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

        let wrap_button = on_wrap.filter(|_| !self.fits || self.wrap).map(|toggle| {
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

        let displayed: Cow<'_, str> = if is_collapsed {
            Cow::Owned(collapsed_preview(&self.source))
        } else {
            Cow::Borrowed(&self.source)
        };
        let spans = highlight_color_spans(&self.language, &displayed, k, self.streaming);

        let bar = row()
            .min_h(24.0)
            .py(2.0)
            .pl(10.0)
            .pr(2.0)
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .fill(well)
            .child(
                text(self.language)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_weak)
                    .min_w(0.0)
                    .max_lines(1)
                    .truncate()
                    .grow(1.0),
            )
            .children(preview_button)
            .children(fold_button)
            .children(wrap_button)
            .child(
                super::icon_key::keeps_typing(row(), super::quota::PHONE)
                    .key(format!("code-copy-{}", self.id))
                    .role("button")
                    .label(tr(if done { "已复制" } else { "复制代码" }))
                    .focusable(true)
                    .focus_halo(k, crate::theme::radius::PILL)
                    .min_h(24.0)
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
                        .color(k.c.icon_base),
                    )
                    .child(
                        text(tr(if done { "已复制" } else { "复制" }))
                            .font(font(k, 12.0, if clay { 700.0 } else { 600.0 }))
                            .color(ink)
                            .wrap_anywhere()
                            .shrink(),
                    )
                    .on_press(move |s: &mut S, tx: &mut rune::Tx| on_copy(s, &copied, tx)),
            );

        let mut code = text(displayed)
            .font(mono)
            .color(k.c.text_base)
            .selectable(true);
        if !spans.is_empty() {
            code = code.color_spans_shared(spans);
        }
        let body = if self.wrap {
            row()
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .child(code.min_w(0.0).grow(1.0).wrap_anywhere())
        } else {
            row().min_w(0.0).scroll_x().px(10.0).py(8.0).child(code)
        };

        let footer = on_fold.filter(|_| is_collapsed).map(|toggle| {
            let label = genmubot_client_core::i18n::t("展开全部 {0} 行", &[&lines_text]);
            col()
                .w_full()
                .child(el().h(1.0).w_full().fill(crate::theme::separator(k)))
                .child(
                    super::icon_key::keeps_typing(row(), super::quota::PHONE)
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
    super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key(key)
        .role("button")
        .label(&label)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .min_h(24.0)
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
                .color(text_color)
                .wrap_anywhere()
                .shrink(),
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
    fn only_code_wider_than_its_reply_offers_to_wrap() {
        let offers = |source: &str| {
            let mut state = State::default();
            state.widgets.reply_room.set(400.0);
            state.composer.text = source.to_owned();
            let mut rt = Runtime::new(
                state,
                |s, _| {
                    let k = crate::theme::kit(false);
                    CodeBlock::new("0", s.composer.text.clone()).markdown(
                        s,
                        &k,
                        None,
                        false,
                        s.widgets.reply_room.get(),
                    )
                },
                (480.0, 260.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            rt.find("code-wrap-0").is_some()
        };
        assert!(!offers("npm run build"));
        assert!(offers(&"x".repeat(80)));
        assert!(!offers(&"字".repeat(20)) && offers(&"字".repeat(40)));
    }

    #[test]
    fn long_code_block_collapses_expands_and_copies_full_source() {
        let expected_source = sample_lines(25);
        let key = format!("fold:{:016x}", crate::fnv1a_64(expected_source.as_bytes()));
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
            crate::fnv1a_64(expected_source.as_bytes()),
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
    fn a_streaming_code_block_keeps_its_fold_and_copy_state_as_it_grows() {
        use serde_json::json;
        // The fence stays open while the reply streams and closes when it is done. 30 lines
        // are over COLLAPSE_THRESHOLD at any width and with any font.
        let reply_at = |lines: usize, done: bool| {
            let close = if done { "\n```" } else { "" };
            json!({
                "text": format!("Example:\n\n```rust\n{}{close}", sample_lines(lines)),
                "streaming": !done,
            })
        };
        for developer in [false, true] {
            for toggled in [false, true] {
                let mut rt = Runtime::new(
                    State {
                        developer,
                        messages: vec![reply_at(30, false)],
                        ..State::default()
                    },
                    |s, _| {
                        let m = &s.messages[0];
                        crate::view::markdown::reply(
                            s,
                            m["text"].as_str().unwrap_or_default(),
                            m["streaming"] == true,
                            &crate::theme::kit(false),
                            None,
                            false,
                            Some("message-42"),
                        )
                    },
                    (560.0, 1200.0),
                    Env::new(false, 1.0),
                );
                rt.frame(0.0);
                let folded = |rt: &Runtime<State>| {
                    let folded = rt.find("code-expand-1").is_some();
                    assert_ne!(folded, rt.find("code-fold-1").is_some());
                    folded
                };
                // Streaming blocks stay expanded by default in both normal and developer modes.
                assert!(!folded(&rt));
                if toggled {
                    click(&mut rt, "code-fold-1");
                }
                assert_eq!(folded(&rt), toggled);
                click(&mut rt, "code-copy-1");
                let choices = rt.state.collapsed_code.clone();
                assert_eq!(choices.len(), usize::from(toggled));

                for (lines, done) in [(31, false), (36, false), (36, true)] {
                    rt.update(|s, _| s.messages = vec![reply_at(lines, done)]);
                    rt.frame(0.0);
                    rt.settle_all();
                    rt.frame(0.0);
                    let at = format!(
                        "developer {developer}, toggled {toggled}, {lines} lines, done {done}"
                    );
                    let expected_folded = if toggled { true } else { done && !developer };
                    assert_eq!(folded(&rt), expected_folded, "{at}");
                    let newest = format!("line_{lines} ");
                    let shown = rt
                        .elements()
                        .iter()
                        .filter_map(|e| e.text.as_deref())
                        .any(|t| t.contains(&newest));
                    assert_eq!(shown, !expected_folded, "{at}");
                    assert_eq!(rt.state.collapsed_code, choices, "{at}");
                    let copy = rt
                        .elements()
                        .into_iter()
                        .find(|e| e.key.as_deref() == Some("code-copy-1"))
                        .and_then(|e| e.label);
                    assert_eq!(copy, Some(tr("已复制")), "{at}");
                }
            }
        }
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

    #[test]
    fn lexical_syntax_highlighter_colors_supported_languages_and_falls_back_cleanly() {
        let dark = crate::theme::kit(true);
        let light = crate::theme::kit(false);

        let samples = [
            (
                "rust",
                "// comment with UTF-8 😀\npub fn parse<'a>(s: &'a str) -> Option<u32> {\n    let ch = 'x';\n    let raw = r#\"hello\"#;\n    Some(42)\n}",
            ),
            (
                "tsx",
                "// tsx sample\nexport async function run(n: number): Promise<string> {\n  return `val-${n}`;\n}",
            ),
            (
                "json",
                "{\n  \"delta_only\": true,\n  \"cursor\": 42,\n  \"msg\": \"ok\"\n}",
            ),
            (
                "python",
                "# note\n@cache\ndef compute(x: int) -> str:\n    return f\"item-{x}\"\n",
            ),
            (
                "sql",
                "-- query\nSELECT id, name FROM users WHERE active = TRUE LIMIT 10;",
            ),
            (
                "html",
                "<!-- banner -->\n<div class=\"card\" data-id=\"7\">Hi</div>",
            ),
            ("toml", "[package]\nname = \"demo\"\nversion = \"1.0.0\"\n"),
            ("yaml", "services:\n  - name: api\n    port: 8080\n"),
            (
                "zsh",
                "# run\nexport PORT=8080\nif [ -n \"$PORT\" ]; then echo 1; fi",
            ),
            (
                "css",
                "@media (min-width: 600px) { .card { color: #ff8800; } }",
            ),
            ("go", "package main\nfunc main() { var count int = 7 }"),
            ("swift", "struct Item { let id: Int = 1 }"),
            ("cpp", "/* block */ int main() { return 0; }"),
            ("ruby", "def greet(name)\n  \"hi #{name}\"\nend"),
            ("kotlin", "data class User(val id: Int, val name: String)"),
            ("dockerfile", "FROM rust:1.85\nRUN cargo build --release"),
            ("zig", "pub fn add(a: i32, b: i32) i32 { return a + b; }"),
            ("lua", "local function double(x) return x * 2 end"),
            ("haskell", "fib :: Int -> Int\nfib 0 = 0\nfib n = n"),
        ];

        for (lang, src) in samples {
            let dark_spans = highlight_color_spans(lang, src, &dark, false);
            let light_spans = highlight_color_spans(lang, src, &light, false);
            assert!(!dark_spans.is_empty(), "expected spans for {lang}");
            assert_eq!(dark_spans.len(), light_spans.len(), "parity for {lang}");
            for span in dark_spans.iter().chain(light_spans.iter()) {
                let start = span.start as usize;
                let end = span.end as usize;
                assert!(start < end, "{lang}: empty span");
                assert!(end <= src.len(), "{lang}: out of bounds");
                assert!(src.is_char_boundary(start), "{lang}: start boundary");
                assert!(src.is_char_boundary(end), "{lang}: end boundary");
            }
        }

        // Settled highlights reuse cached Rc<[ColorSpan]> on repeat lookups.
        let cached_src = "pub fn cached_demo(x: usize) -> usize { x + 1 }";
        let first = highlight_color_spans("rust", cached_src, &dark, false);
        let second = highlight_color_spans("rust", cached_src, &dark, false);
        assert!(!first.is_empty());
        assert!(Rc::ptr_eq(&first, &second));

        // JSON keys and JSON string values use distinct theme colors.
        let json_src = "{\"key\": \"value\"}";
        let json_spans = highlight_color_spans("json", json_src, &dark, false);
        let key_start = json_src.find("\"key\"").unwrap() as u32;
        let val_start = json_src.find("\"value\"").unwrap() as u32;
        let key_color = json_spans
            .iter()
            .find(|sp| sp.start <= key_start && sp.end > key_start)
            .map(|sp| sp.color);
        let val_color = json_spans
            .iter()
            .find(|sp| sp.start <= val_start && sp.end > val_start)
            .map(|sp| sp.color);
        assert!(key_color.is_some() && val_color.is_some());
        assert_ne!(key_color, val_color);

        // Unknown or empty languages fall back cleanly with zero spans.
        assert!(highlight_color_spans("plaintext", "hello world 123", &dark, false).is_empty());
        assert!(highlight_color_spans("", "fn main() {}", &dark, false).is_empty());
        // A label that names no language holds prose, even where it reads like code.
        for label in ["prompt", "email", "tree", "文本", "text"] {
            for streaming in [false, true] {
                let prose = "Hi, don't stop: if you return it for a week, 3 of them match.";
                assert!(highlight_color_spans(label, prose, &dark, streaming).is_empty());
            }
        }
        // Past the limit code stays plain, whatever its language.
        for (lang, line) in [("rust", "let a = 1;\n"), ("diff", "+added\n")] {
            let long = line.repeat(MAX_HIGHLIGHT_BYTES / line.len() + 1);
            assert!(!highlight_color_spans(lang, line, &dark, false).is_empty());
            assert!(highlight_color_spans(lang, &long, &dark, false).is_empty());
        }
        let patch = highlight_color_spans("diff", "+added\n", &dark, false);
        clear_cache();
        let again = highlight_color_spans("diff", "+added\n", &dark, false);
        assert!(!Rc::ptr_eq(&patch, &again));
    }

    #[test]
    fn tabs_unmeasured_room_global_unwrap_and_diff_hunk_dashes_behave_accurately() {
        assert_eq!(CodeBlock::new("t", "\t\tab").cells, 10);

        // Unmeasured room (<= 0.0) treats the block as fitting so short blocks show no wrap pill
        // until global code_wrap is enabled, where unwrap remains accessible.
        let mut rt = Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                CodeBlock::new("0", "let x = 1;").markdown(s, &k, None, false, 0.0)
            },
            (320.0, 160.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("code-wrap-0").is_none());

        rt.update(|s, _| s.code_wrap = true);
        rt.frame(0.0);
        assert!(
            rt.find("code-wrap-0").is_some(),
            "unwrap pill must remain accessible on fitting blocks when global code_wrap is on"
        );
        click(&mut rt, "code-wrap-0");
        assert!(!rt.state.code_wrap);
        assert!(rt.find("code-wrap-0").is_none());

        // Inside a diff hunk, `--- comment` is a red deletion and `+++ value` is a green addition,
        // while file headers before `@@ ` (and after `diff --git ` / `Index: `) stay muted.
        let k = crate::theme::kit(false);
        let patch = concat!(
            "diff --git a/a.sql b/a.sql\n",
            "index 1111111..2222222 100644\n",
            "--- a/a.sql\n",
            "+++ b/a.sql\n",
            "@@ -1,3 +1,3 @@\n",
            "--- removed sql comment\n",
            "+++ added triple plus\n",
            " SELECT 1;\n",
            "Index: b.sql\n",
            "--- a/b.sql\n",
            "+++ b/b.sql\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
        );
        let spans = highlight_color_spans("diff", patch, &k, false);
        let spans_again = highlight_color_spans("diff", patch, &k, false);
        assert!(Rc::ptr_eq(&spans, &spans_again));
        let color_of = |needle: &str| {
            let start = patch.find(needle).unwrap() as u32;
            spans.iter().find(|sp| sp.start == start).map(|sp| sp.color)
        };
        assert_eq!(color_of("--- a/a.sql"), Some(k.c.text_muted));
        assert_eq!(color_of("+++ b/a.sql"), Some(k.c.text_muted));
        assert_eq!(
            color_of("--- removed sql comment"),
            Some(crate::theme::danger(&k))
        );
        assert_eq!(color_of("+++ added triple plus"), Some(k.c.success.fg));
        assert_eq!(color_of("--- a/b.sql"), Some(k.c.text_muted));
        assert_eq!(color_of("+++ b/b.sql"), Some(k.c.text_muted));
    }
}
