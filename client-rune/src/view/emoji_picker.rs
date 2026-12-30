//! Rune view of the same offline Unicode 17 catalogue used by the workbench.
use super::*;
use crate::composition::Scope;
use rune::{Key, TextEdit, Tx};
use rune_kit::TextInput;
use std::sync::OnceLock;

const CATEGORIES: [(i8, &str, &str); 10] = [
    (-1, "全部", "⌘"),
    (0, "表情与情感", "😀"),
    (1, "人物与身体", "👋"),
    (3, "动物与自然", "🐻"),
    (4, "食物与饮料", "🍎"),
    (5, "旅行与地点", "🚀"),
    (6, "活动", "⚽"),
    (7, "物品", "💡"),
    (8, "符号", "❤️"),
    (9, "旗帜", "🏁"),
];
const ROW_HEIGHT: f32 = 47.0;
/// Emoji are pictures, not lines of text: one in the grid, the chosen one beside the search
/// field, a category's tab.
const GLYPH: f32 = 27.0;
/// The corner mark on an emoji that has skin tones.
const VARIANT_MARK: f32 = 12.0;
const CHOSEN_GLYPH: f32 = 24.0;
const CATEGORY_GLYPH: f32 = 21.0;
const QUERY: &str = "emoji-query";

struct Emoji {
    emoji: String,
    label: String,
    search: String,
}

struct Base {
    value: Emoji,
    group: i8,
    variants: Vec<Emoji>,
}

fn emoji_tuple(a: &[Value]) -> Option<Emoji> {
    let (emoji, label) = (a.first()?.as_str()?, a.get(1)?.as_str()?);
    let extra = a.get(2).and_then(Value::as_str).unwrap_or("");
    Some(Emoji {
        search: format!("{} {extra} {emoji}", label.to_lowercase()),
        emoji: emoji.to_owned(),
        label: label.to_owned(),
    })
}

fn parse_catalog(raw: &str) -> Vec<Base> {
    serde_json::from_str::<Vec<Vec<Value>>>(raw)
        .expect("checked-in Unicode emoji catalogue")
        .into_iter()
        .filter_map(|a| {
            Some(Base {
                value: emoji_tuple(&a)?,
                group: a.get(3)?.as_i64()? as i8,
                variants: a
                    .get(4)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|v| emoji_tuple(v.as_array()?))
                    .collect(),
            })
        })
        .collect()
}

fn catalog() -> &'static [Base] {
    static CATALOG: OnceLock<Vec<Base>> = OnceLock::new();
    CATALOG.get_or_init(|| parse_catalog(&genmubot_client_core::packed!("catalog.json")))
}

#[derive(Clone, Copy)]
struct Item {
    value: &'static Emoji,
    variants: &'static [Emoji],
}

fn results(group: i8, query: &str, variant: Option<&'static Base>) -> Vec<Item> {
    if let Some(base) = variant {
        return std::iter::once(&base.value)
            .chain(&base.variants)
            .map(|value| Item {
                value,
                variants: &[],
            })
            .collect();
    }
    let query = query.to_lowercase();
    let terms: Vec<&str> = query.split_whitespace().collect();
    let mut found = Vec::new();
    for base in catalog() {
        if terms.is_empty() {
            if group == -1 || group == base.group {
                found.push(Item {
                    value: &base.value,
                    variants: &base.variants,
                });
            }
            continue;
        }
        if terms.iter().all(|term| base.value.search.contains(term)) {
            found.push(Item {
                value: &base.value,
                variants: &base.variants,
            });
        }
        found.extend(
            base.variants
                .iter()
                .filter(|value| terms.iter().all(|term| value.search.contains(term)))
                .map(|value| Item {
                    value,
                    variants: &[],
                }),
        );
    }
    found
}

#[derive(Clone)]
pub(crate) enum Target {
    Owner,
    Widget(String),
    Reaction { scope: Scope, entry: i64 },
}

/// The forms that hold an emoji picker inline.
fn same(a: &Target, b: &Target) -> bool {
    match (a, b) {
        (Target::Owner, Target::Owner) => true,
        (Target::Widget(x), Target::Widget(y)) => x == y,
        _ => false,
    }
}

pub(crate) struct Picker {
    target: Target,
    from: Option<String>,
    selected: String,
    group: i8,
    variant: Option<&'static Base>,
    items: Vec<Item>,
    inline: bool,
}

pub(in crate::view) fn open(s: &mut State, target: Target, selected: String) {
    if s.busy || s.emoji_picker.as_ref().is_some_and(|picker| !picker.inline) {
        return;
    }
    let group = 0;
    s.edits.insert(QUERY.into(), TextEdit::new(""));
    s.emoji_picker = Some(Picker {
        target,
        from: s.panel.take(),
        selected,
        group,
        variant: None,
        items: results(group, "", None),
        inline: false,
    });
    s.panel = Some("emoji-picker".into());
}

fn inline<'a>(s: &'a State, target: &Target) -> Option<&'a Picker> {
    s.emoji_picker
        .as_ref()
        .filter(|picker| picker.inline && same(&picker.target, target))
}

/// An inline picker keeps its search and category only once someone touches it.
fn ensure(s: &mut State, target: &Target) {
    if inline(s, target).is_some() || s.panel.as_deref() == Some("emoji-picker") {
        return;
    }
    s.edits.insert(QUERY.into(), TextEdit::new(""));
    s.emoji_picker = Some(Picker {
        target: target.clone(),
        from: None,
        selected: String::new(),
        group: 0,
        variant: None,
        items: results(0, "", None),
        inline: true,
    });
}

pub(crate) fn close(s: &mut State) {
    s.edits.remove(QUERY);
    if let Some(picker) = s.emoji_picker.take()
        && s.panel.as_deref() == Some("emoji-picker")
    {
        s.panel = picker.from;
    }
}

fn refresh(s: &mut State, tx: &mut Tx) {
    if let Some(picker) = &mut s.emoji_picker {
        let query = s.edits.get(QUERY).map_or("", |edit| edit.text.as_str());
        picker.items = results(picker.group, query, picker.variant);
        tx.scroll_to_instant("emoji-grid-scroll", 0.0, 0.0);
    }
}

fn back(s: &mut State, tx: &mut Tx) -> bool {
    let Some(picker) = &mut s.emoji_picker else {
        return false;
    };
    if picker.variant.take().is_none() {
        return false;
    }
    refresh(s, tx);
    true
}

fn apply(s: &mut State, target: Target, emoji: &str) {
    match target {
        Target::Owner if s.edits.contains_key("general-avatar-open") => {
            s.edits
                .insert("general-avatar".into(), TextEdit::new(emoji));
        }
        Target::Widget(id) => super::island_dock::choose_icon(s, &id, emoji),
        Target::Reaction { scope, entry }
            if s.composition_scope().as_ref() == Some(&scope) && s.ready && !s.busy =>
        {
            super::timeline::react(s, entry, emoji);
            super::panels::close(s);
        }
        _ => {}
    }
}

fn choose(s: &mut State, item: Item, host: Option<&Target>, tx: &mut Tx) {
    if let Some(target) = host {
        ensure(s, target);
    }
    let Some(picker) = &mut s.emoji_picker else {
        return;
    };
    if !item.variants.is_empty() {
        picker.variant = catalog()
            .iter()
            .find(|base| base.value.emoji == item.value.emoji);
        refresh(s, tx);
        return;
    }
    let emoji = item.value.emoji.as_str();
    if picker.inline {
        let target = picker.target.clone();
        if picker.variant.take().is_some() {
            refresh(s, tx);
        }
        apply(s, target, emoji);
        return;
    }
    let Some(picker) = s.emoji_picker.take() else {
        return;
    };
    s.edits.remove(QUERY);
    if s.panel.as_deref() != Some("emoji-picker") {
        return;
    }
    s.panel = picker.from;
    apply(s, picker.target, emoji);
}

/// The default view before an inline picker is touched: the first category.
fn first_category() -> &'static [Item] {
    static ITEMS: OnceLock<Vec<Item>> = OnceLock::new();
    ITEMS.get_or_init(|| results(0, "", None))
}

fn items<'a>(s: &'a State, host: Option<&Target>) -> &'a [Item] {
    match host {
        None => s.emoji_picker.as_ref().map_or(&[], |picker| &picker.items),
        Some(target) => inline(s, target).map_or(first_category(), |picker| &picker.items),
    }
}

fn glyph(selected: &str, k: &Kit, item: Item, host: Option<Target>) -> El {
    let chosen = selected == item.value.emoji;
    let variant = !item.variants.is_empty();
    let name = genmubot_client_core::i18n::t(
        if variant {
            "{0}，选择肤色"
        } else {
            "选择 {0}"
        },
        &[&item.value.label],
    );
    let mut button = el()
        .key(format!("emoji-{}", item.value.emoji))
        .role("button")
        .label(name.clone())
        .help(name)
        .focusable(true)
        .checked(chosen)
        .grow(1.0)
        .min_w(0.0)
        .h(44.0)
        .center()
        .radius(crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .focus_halo(k, crate::theme::radius::MD);
    if chosen {
        button = crate::theme::raised_on(k, button, crate::theme::raised_fill(k));
    }
    button = button
        .child(
            text(&item.value.emoji)
                .font(font(k, GLYPH, 400.0))
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State, tx: &mut rune::Tx| choose(s, item, host.as_ref(), tx));
    if variant {
        button = button.child(
            rune::icon(&icons::CHEVRON_DOWN, VARIANT_MARK)
                .color(k.c.icon_base)
                .absolute(34.0, 26.0)
                .a11y_hidden(),
        );
    }
    button
}

/// The modal picker (a reaction's "more"): the same body with a close key.
pub(super) fn panel(s: &State, k: &Kit, physical: f32) -> El {
    let Some(picker) = &s.emoji_picker else {
        return el();
    };
    let width = (physical / crate::theme::zoom(s) - 24.0).clamp(120.0, 480.0) - 24.0;
    col()
        .key("emoji-dialog")
        .h_full()
        .min_h(0.0)
        .padding(12.0)
        .on_key(|s: &mut State, key, tx| key.key == Key::Escape && back(s, tx))
        .child(body(s, k, None, &picker.selected.clone(), width, false))
}

/// EmojiPicker inside a form (AvatarEmojiPicker): new Bot, a Bot's face, your face, a widget icon.
pub(in crate::view) fn embedded(
    s: &State,
    k: &Kit,
    target: Target,
    selected: &str,
    width: f32,
    disabled: bool,
) -> El {
    let body = body(s, k, Some(target), selected, width, disabled);
    if disabled {
        body.disabled(true).opacity(0.45)
    } else {
        body
    }
}

fn body(
    s: &State,
    k: &Kit,
    host: Option<Target>,
    selected: &str,
    width: f32,
    disabled: bool,
) -> El {
    let state = match &host {
        None => s.emoji_picker.as_ref(),
        Some(target) => inline(s, target),
    };
    let group = state.map_or(0, |picker| picker.group);
    let variant = state.and_then(|picker| picker.variant);
    let columns = (((width + 3.0) / 47.0).floor() as usize).clamp(1, 10);
    let query = if state.is_some() {
        s.edit(QUERY)
    } else {
        TextEdit::new("")
    };
    let edit_host = host.clone();
    let change_host = host.clone();
    let search = crate::theme::search(
        k,
        TextInput::new(&query)
            .label(tr("搜索 Emoji"))
            .placeholder(tr("搜索表情、人物、动物…"))
            .disabled(disabled)
            .on_edit(move |s: &mut State| {
                if let Some(target) = &edit_host {
                    ensure(s, target);
                }
                s.edit_mut(QUERY)
            })
            .on_change(move |s: &mut State, tx| {
                if let Some(target) = &change_host {
                    ensure(s, target);
                }
                if let Some(picker) = &mut s.emoji_picker {
                    picker.variant = None;
                    refresh(s, tx);
                }
            }),
        query.focused,
    )
    .key("emoji-search")
    .grow(1.0)
    .min_w(0.0);
    let mut search_row = row().w_full().gap(12.0).center_y().child(search);
    if !selected.is_empty() {
        search_row = search_row.child(
            row()
                .min_w(32.0)
                .center()
                .a11y_hidden()
                .child(text(selected).font(font(k, CHOSEN_GLYPH, 400.0))),
        );
    }
    if host.is_none() {
        search_row = search_row.child(icon_button(
            "emoji-close",
            tr("关闭面板"),
            &icons::X,
            28.0,
            k,
            close,
        ));
    }
    let mut categories = row()
        .w_full()
        .gap(3.0)
        .pt(10.0)
        .pb(6.0)
        .focus_group()
        .role("toolbar")
        .label(tr("Emoji 分类"));
    for (id, label, icon) in CATEGORIES {
        let chosen = group == id;
        let host = host.clone();
        let cat_label = tr(label);
        let tile = el()
            .key(format!("emoji-category-{id}"))
            .role("button")
            .label(cat_label.clone())
            .help(cat_label)
            .focusable(true)
            .checked(chosen)
            .grow(1.0)
            .min_w(0.0)
            .h(44.0)
            .radius(crate::theme::radius::MD)
            .center()
            .focus_halo(k, crate::theme::radius::MD);
        let tile = if chosen {
            crate::theme::chosen(k, tile)
        } else {
            tile.hover(crate::theme::hover_fill(k))
        };
        categories = categories.child(
            tile.child(
                text(icon)
                    .font(font(k, CATEGORY_GLYPH, 400.0))
                    .color(k.c.text_base)
                    .a11y_hidden(),
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if let Some(target) = &host {
                    ensure(s, target);
                }
                if let Some(picker) = &mut s.emoji_picker {
                    picker.group = id;
                    picker.variant = None;
                    s.edit_mut(QUERY).replace_text("");
                    refresh(s, tx);
                }
            }),
        );
    }
    let heading = if let Some(variant) = variant {
        genmubot_client_core::i18n::t("{0}，选择肤色", &[&variant.value.label])
    } else if query.text.trim().is_empty() {
        tr(CATEGORIES
            .iter()
            .find(|(id, _, _)| *id == group)
            .map_or("全部", |(_, label, _)| label))
    } else {
        tr("搜索结果")
    };
    let mut caption = row().w_full().min_h(24.0).center_y().gap(8.0).child(
        text(heading)
            .font(font(k, 12.0, 500.0).lh(crate::theme::line(k, 16.8)))
            .color(k.c.text_muted)
            .grow(1.0),
    );
    if variant.is_some() {
        caption = caption.child(
            crate::theme::Button::new(tr("返回"))
                .compact()
                .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                    back(s, tx);
                })
                .build(k)
                .key("emoji-variants-back"),
        );
    }
    let found = items(s, host.as_ref()).len();
    let row_kit = k.clone();
    let row_host = host.clone();
    let key_host = host.clone();
    let chosen = selected.to_owned();
    let rows = super::virtual_column()
        .key("emoji-grid")
        .w_full()
        .focus_group()
        .role("grid")
        .virtual_rows(
            found.div_ceil(columns),
            ROW_HEIGHT,
            move |s: &State, i| {
                Cow::Owned(items(s, key_host.as_ref()).get(i * columns).map_or_else(
                    || format!("emoji-row-{i}"),
                    |row| format!("emoji-row-{}", row.value.emoji),
                ))
            },
            move |s: &State, i| {
                let all = items(s, row_host.as_ref());
                let first = i * columns;
                let last = (first + columns).min(all.len());
                let Some(items) = all.get(first..last) else {
                    return el();
                };
                let mut cells = row().gap(3.0).h(44.0);
                for &item in items {
                    cells = cells.child(glyph(&chosen, &row_kit, item, row_host.clone()));
                }
                for _ in last..(first + columns) {
                    cells = cells.child(el().grow(1.0).min_w(0.0));
                }
                el().h(ROW_HEIGHT).w_full().child(cells.w_full())
            },
        )
        .virtual_rows_version((
            group,
            query.text.clone(),
            variant.map(|item| item.value.emoji.as_str()),
            columns,
            selected.to_owned(),
        ));
    let grid = col()
        .key("emoji-grid-scroll")
        .w_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(if found == 0 {
            super::empty_note(k, "没有找到")
        } else {
            rows
        });
    let grid = super::parts::scrollbar(
        k,
        if host.is_some() {
            grid.h(236.0)
        } else {
            grid.grow(1.0)
        },
    );
    let picker = col().key("emoji-picker").w_full();
    // search 32 + categories 10/44/6 + heading 26 + the 236pt window.
    let picker = if host.is_some() {
        picker.h(354.0)
    } else {
        picker.min_h(0.0).grow(1.0)
    };
    picker
        .child(search_row)
        .child(categories)
        .child(caption)
        .child(grid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_catalogue_has_all_sequences_including_searchable_skin_variants() {
        let bases = results(-1, "", None);
        assert_eq!(bases.len(), 1914);
        assert_eq!(
            bases
                .iter()
                .map(|item| 1 + item.variants.len())
                .sum::<usize>(),
            3944
        );
        assert!(
            results(9, "apple", None)
                .iter()
                .any(|item| item.value.emoji == "🍎")
        );
        assert!(
            results(0, "👍🏿", None)
                .iter()
                .any(|item| item.value.emoji == "👍🏿")
        );
        let thumb = catalog()
            .iter()
            .find(|item| item.value.emoji == "👍")
            .unwrap();
        let variants = results(0, "", Some(thumb));
        assert_eq!(variants.first().unwrap().value.emoji, "👍");
        assert!(variants.iter().any(|item| item.value.emoji == "👍🏿"));

        let compact = parse_catalog(
            r#"[["😀","嘿嘿","grinning face",0],["👋","挥手","wave",1,[["👋🏿","挥手: 较深肤色","dark skin"]]]]"#,
        );
        assert_eq!(compact.len(), 2);
        assert!(compact[0].value.search.contains("grinning"));
        assert!(compact[1].variants[0].search.contains("👋🏿"));
    }

    #[test]
    fn emoji_hints() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |_, _| {
                let k = crate::theme::kit(false);
                let mut line = row();
                for item in results(-1, "👍", None) {
                    line = line.child(glyph("", &k, item, None));
                }
                line
            },
            (400., 60.),
            rune::Env::default(),
        );
        rt.frame(0.);
        let all = rt.elements();
        for key in ["emoji-👍", "emoji-👍🏿"] {
            let tile = all.iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
            assert!(tile.label.is_some());
            assert_eq!(tile.help, tile.label);
        }
    }

    #[test]
    fn only_the_picker_over_the_window_stops_the_windows_keys() {
        let mut s = State::default();
        // Drawn inside a settings page, and still held after that page is gone.
        ensure(&mut s, &Target::Owner);
        assert!(!crate::view::has_blocking_overlay(&s));
        open(&mut s, Target::Owner, String::new());
        assert!(crate::view::has_blocking_overlay(&s));
        close(&mut s);
        assert!(!crate::view::has_blocking_overlay(&s));
    }
}
